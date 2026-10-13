use std::sync::Arc;

use anstyle::{AnsiColor, Color, Style};
use serde::Serialize;
use unicode_width::UnicodeWidthStr;

use crate::client::RateLimitNotice;
use crate::error::{ApiSubError, BalomaError};
use crate::models::{Attachment, Comment, Issue, sanitize_single_line};
use crate::permission::{
    LayerSource, Permission, PermissionBreakdown, PermissionTarget, Resource, all_permissions,
};
use crate::service::{ApiResponse, AttachedFile, DownloadedAttachment};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
}

impl OutputFormat {
    pub fn from_json_flag(json: bool) -> Self {
        if json { Self::Json } else { Self::Text }
    }
}

#[derive(Serialize)]
struct SuccessEnvelope<T: Serialize> {
    data: T,
    meta: serde_json::Value,
}

#[derive(Serialize)]
struct ErrorEnvelope<'a> {
    error: ErrorBody<'a>,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    errors: Option<&'a [ApiSubError]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<&'a serde_json::Value>,
}

/// stdout へ1行書き出す。`baloma issue list | head` のように読み手が先に閉じた場合、
/// `println!` はパニックするため、SIGPIPE 相当として静かに終了する。
fn write_stdout_line(line: &str) -> Result<(), BalomaError> {
    use std::io::Write;

    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    map_stdout_result(writeln!(handle, "{line}"))
}

/// ANSI の装飾付きの行を stdout へ書き出す。端末でないときや `NO_COLOR` のときの
/// 装飾の除去は anstream に任せる。
fn write_styled_stdout_line(line: &str) -> Result<(), BalomaError> {
    use std::io::Write;

    let stdout = anstream::stdout();
    let mut handle = stdout.lock();
    map_stdout_result(writeln!(handle, "{line}"))
}

fn map_stdout_result(result: std::io::Result<()>) -> Result<(), BalomaError> {
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Err(BalomaError::broken_pipe()),
        Err(e) => Err(BalomaError::internal_error(format!(
            "標準出力への書き込みに失敗しました: {e}"
        ))),
    }
}

/// stdout へバイト列を書き出す。BrokenPipe は静かに終了する。
fn write_stdout_bytes(bytes: &[u8]) -> Result<(), BalomaError> {
    use std::io::Write;

    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    match handle.write_all(bytes) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Err(BalomaError::broken_pipe()),
        Err(e) => Err(BalomaError::internal_error(format!(
            "標準出力への書き込みに失敗しました: {e}"
        ))),
    }
}

#[derive(Clone)]
pub struct Output {
    format: OutputFormat,
}

impl Output {
    pub fn new(format: OutputFormat) -> Self {
        Self { format }
    }

    pub fn write_json_data<T: Serialize>(&self, data: &T) -> Result<(), BalomaError> {
        self.write_json_data_with_meta(data, &serde_json::json!({}))
    }

    pub fn write_json_data_with_meta<T: Serialize>(
        &self,
        data: &T,
        meta: &serde_json::Value,
    ) -> Result<(), BalomaError> {
        let envelope = SuccessEnvelope {
            data,
            meta: meta.clone(),
        };
        let json = serde_json::to_string_pretty(&envelope)
            .map_err(|e| BalomaError::internal_error(format!("JSON の生成に失敗しました: {e}")))?;
        write_stdout_line(&json)
    }

    pub fn write_text_lines(&self, lines: &[impl AsRef<str>]) -> Result<(), BalomaError> {
        for line in lines {
            write_stdout_line(line.as_ref())?;
        }
        Ok(())
    }

    pub fn write_styled_lines(&self, lines: &[impl AsRef<str>]) -> Result<(), BalomaError> {
        for line in lines {
            write_styled_stdout_line(line.as_ref())?;
        }
        Ok(())
    }

    pub fn write_error(&self, error: &BalomaError) -> Result<(), BalomaError> {
        match self.format {
            OutputFormat::Text => {
                match &error.hint {
                    Some(hint) => eprintln!("エラー: {}({hint})", error.message),
                    None => eprintln!("エラー: {}", error.message),
                }
                if let Some(errors) = &error.errors {
                    for sub in errors {
                        eprintln!("API からの詳細: {}", sub.message);
                    }
                }
                Ok(())
            }
            OutputFormat::Json => {
                let envelope = ErrorEnvelope {
                    error: ErrorBody {
                        code: error.code(),
                        message: &error.message,
                        hint: error.hint.as_deref(),
                        errors: error.errors.as_deref(),
                        details: error.details.as_deref(),
                    },
                };
                let json = serde_json::to_string(&envelope).map_err(|e| {
                    BalomaError::internal_error(format!("JSON の生成に失敗しました: {e}"))
                })?;
                eprintln!("{json}");
                Ok(())
            }
        }
    }

    pub fn note(&self, message: impl AsRef<str>) {
        eprintln!("{}", message.as_ref());
    }

    /// client がレート制限で待機するときに、待機秒数を note として知らせる。
    pub fn rate_limit_notice(&self) -> RateLimitNotice {
        let output = self.clone();
        Arc::new(move |wait_secs| {
            output.note(format!(
                "レート制限に達しました。{wait_secs} 秒待機して再試行します…"
            ));
        })
    }

    /// ANSI の装飾付きの行を stderr へ書き出す。装飾の除去は anstream に任せる。
    pub fn note_styled_lines(&self, lines: &[impl AsRef<str>]) {
        use std::io::Write;

        let mut stderr = anstream::stderr().lock();
        for line in lines {
            let _ = writeln!(stderr, "{}", line.as_ref());
        }
    }

    pub fn format(&self) -> OutputFormat {
        self.format
    }

    pub fn write_issue_list_text(&self, issues: &[Issue]) -> Result<(), BalomaError> {
        self.write_text_lines(&format_issue_list_lines(issues))
    }

    pub fn write_issue_view_text(&self, issue: &Issue, space_url: &str) -> Result<(), BalomaError> {
        self.write_text_lines(&format_issue_view_lines(issue, space_url))
    }

    pub fn write_comment_list_text(&self, comments: &[Comment]) -> Result<(), BalomaError> {
        self.write_text_lines(&format_comment_list_lines(comments))
    }

    pub fn write_attachment_list_text(
        &self,
        attachments: &[Attachment],
    ) -> Result<(), BalomaError> {
        self.write_text_lines(&format_attachment_list_lines(attachments))
    }

    pub fn write_attachment_download_text(
        &self,
        files: &[DownloadedAttachment],
    ) -> Result<(), BalomaError> {
        let lines: Vec<String> = files.iter().map(|f| f.path.display().to_string()).collect();
        self.write_text_lines(&lines)
    }

    pub fn write_issue_key_text(&self, issue_key: &str) -> Result<(), BalomaError> {
        write_stdout_line(issue_key)
    }

    pub fn write_comment_added_text(&self, permalink: &str) -> Result<(), BalomaError> {
        write_stdout_line(permalink)
    }

    pub fn write_attach_added_text(&self, files: &[AttachedFile]) -> Result<(), BalomaError> {
        self.write_text_lines(&format_attach_added_lines(files))
    }

    pub fn write_stats_text(&self, stats: &crate::stats::StatsResult) -> Result<(), BalomaError> {
        self.write_text_lines(&format_stats_lines(stats))
    }

    /// api コマンドのレスポンス出力。JSON なら整形して、それ以外は生バイトのまま stdout へ。
    pub fn write_api_response(&self, response: &ApiResponse) -> Result<(), BalomaError> {
        use std::io::IsTerminal;

        if response.body.is_empty() {
            return Ok(());
        }

        if response.is_json
            && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&response.body)
        {
            let json = serde_json::to_string_pretty(&value).map_err(|e| {
                BalomaError::internal_error(format!("JSON の生成に失敗しました: {e}"))
            })?;
            return write_stdout_line(&json);
        }

        if std::io::stdout().is_terminal() {
            return Err(BalomaError::invalid_request(
                "JSON ではないレスポンスを端末に出力しようとしました",
                Some(
                    "ファイルへリダイレクトしてください(例: baloma api /users/1/icon > icon.png)"
                        .to_string(),
                ),
            ));
        }

        write_stdout_bytes(&response.body)
    }
}

/// 一覧のテキスト表示。1行1課題のタブ区切り。
pub fn format_issue_list_lines(issues: &[Issue]) -> Vec<String> {
    issues
        .iter()
        .map(|issue| {
            let assignee = issue
                .assignee
                .as_ref()
                .map(|u| u.name.as_str())
                .unwrap_or("-");
            format!(
                "{}\t{}\t{}\t{}",
                issue.issue_key,
                issue.status.name,
                assignee,
                sanitize_single_line(&issue.summary),
            )
        })
        .collect()
}

/// 詳細のテキスト表示。値が無い属性は行ごと省く。
pub fn format_issue_view_lines(issue: &Issue, space_url: &str) -> Vec<String> {
    let mut lines = vec![
        format!("key: {}", issue.issue_key),
        format!("summary: {}", issue.summary),
        format!("type: {}", issue.issue_type.name),
        format!("status: {}", issue.status.name),
        format!("priority: {}", issue.priority.name),
    ];

    if let Some(assignee) = &issue.assignee {
        lines.push(format!("assignee: {}", assignee.name));
    }
    lines.push(format!("created: {}", issue.created));
    lines.push(format!("updated: {}", issue.updated));
    if let Some(due) = &issue.due_date {
        lines.push(format!("due: {due}"));
    }
    lines.push(format!(
        "url: {}",
        crate::models::issue_url(space_url, &issue.issue_key)
    ));

    if !issue.attachments.is_empty() {
        let names: Vec<&str> = issue.attachments.iter().map(|a| a.name.as_str()).collect();
        lines.push(format!("attachments: {}", names.join(", ")));
    }

    if !issue.description.is_empty() {
        lines.push(String::new());
        lines.push(issue.description.clone());
    }

    lines
}

/// 添付ファイル一覧のテキスト表示。1行1件のタブ区切り。
pub fn format_attachment_list_lines(attachments: &[Attachment]) -> Vec<String> {
    attachments
        .iter()
        .map(|attachment| {
            let created = attachment.created.as_deref().unwrap_or("-");
            format!(
                "{}\t{}\t{}\t{}",
                attachment.id,
                attachment.size,
                created,
                sanitize_single_line(&attachment.name),
            )
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentDownloadJson {
    pub files: Vec<AttachmentDownloadFileJson>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentDownloadFileJson {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub size: u64,
}

pub fn attachment_download_json(files: &[DownloadedAttachment]) -> AttachmentDownloadJson {
    AttachmentDownloadJson {
        files: files
            .iter()
            .map(|file| AttachmentDownloadFileJson {
                id: file.id,
                name: file.name.clone(),
                path: file.path.display().to_string(),
                size: file.size,
            })
            .collect(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportJson {
    pub exports: Vec<ExportItemJson>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportItemJson {
    pub key: String,
    pub dir: String,
    pub files: Vec<String>,
}

pub fn export_json(exports: &[crate::export::ExportedIssue]) -> ExportJson {
    ExportJson {
        exports: exports
            .iter()
            .map(|exported| ExportItemJson {
                key: exported.key.clone(),
                dir: exported.dir.display().to_string(),
                files: exported.files.clone(),
            })
            .collect(),
    }
}

/// 課題への添付追加のテキスト表示。1行1件のタブ区切り。
pub fn format_attach_added_lines(files: &[AttachedFile]) -> Vec<String> {
    files
        .iter()
        .map(|file| format!("{}\t{}", file.id, sanitize_single_line(&file.name)))
        .collect()
}

pub fn attach_added_json(files: &[AttachedFile]) -> Vec<crate::models::AttachedFileItem> {
    files
        .iter()
        .map(|file| crate::models::AttachedFileItem {
            id: file.id,
            name: file.name.clone(),
        })
        .collect()
}

/// stats コマンドのテキスト表示。
pub fn format_stats_lines(stats: &crate::stats::StatsResult) -> Vec<String> {
    if stats.total_requests == 0 {
        return vec!["集計対象のリクエストログがありません".to_string()];
    }

    let mut lines = vec![format!("総リクエスト数: {}", stats.total_requests)];

    lines.push("コマンド別:".to_string());
    for (command, count) in &stats.by_command {
        lines.push(format!("  {command}: {count}"));
    }

    lines.push("HTTPステータス別:".to_string());
    for (status, count) in &stats.by_status {
        let label = if status == "429" {
            "429 (レートリミット)".to_string()
        } else {
            status.clone()
        };
        lines.push(format!("  {label}: {count}"));
    }

    lines
}

/// コメント一覧のテキスト表示。ヘッダ行 + 本文 + 区切りの空行。
pub fn format_comment_list_lines(comments: &[Comment]) -> Vec<String> {
    let mut lines = Vec::new();
    for (index, comment) in comments.iter().enumerate() {
        lines.push(format!(
            "#{}\t{}\t{}\t{}",
            index + 1,
            comment.id,
            comment.created_user.name,
            comment.created,
        ));

        if let Some(content) = &comment.content
            && !content.is_empty()
        {
            lines.push(content.clone());
        }
        lines.push(String::new());
    }
    lines
}

const STYLE_ALLOWED: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Green)));
const STYLE_DENIED: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Red)));
const STYLE_DIM: Style = Style::new().dimmed();

const TABLE_INDENT: &str = "  ";
const TABLE_COLUMN_GAP: &str = "  ";

/// 権限の表の1セル。`Unrestricted` はその層が制限しないことを表す。
#[derive(Clone, Copy)]
enum Mark {
    Allowed,
    Denied,
    Unrestricted,
}

impl Mark {
    fn from_allowed(allowed: bool) -> Self {
        if allowed { Self::Allowed } else { Self::Denied }
    }

    fn symbol(self) -> &'static str {
        match self {
            Self::Allowed => "✓",
            Self::Denied => "✗",
            Self::Unrestricted => "·",
        }
    }

    fn render(self, colored: bool) -> String {
        let symbol = self.symbol();
        let style = match self {
            Self::Allowed if colored => STYLE_ALLOWED,
            Self::Denied if colored => STYLE_DENIED,
            Self::Unrestricted => STYLE_DIM,
            _ => return symbol.to_string(),
        };
        format!("{style}{symbol}{style:#}")
    }
}

/// 権限の表(列見出し・権限ごとの行・必要なら注記)を行に組み立てる。
/// 有効の列だけ色を付けた ANSI 付きの文字列を返すので、端末への出力は anstream 経由で行う。
/// 列幅は表示幅(全角は 2)で揃え、見出しの下に記号を中央寄せで置く。
pub fn format_permission_table_lines(
    target: &PermissionTarget,
    breakdown: &PermissionBreakdown,
) -> Vec<String> {
    let rows: Vec<Permission> = all_permissions()
        .into_iter()
        .filter(|permission| {
            matches!(target, PermissionTarget::Default) || permission.resource() != Resource::Api
        })
        .collect();
    let name_width = rows
        .iter()
        .map(|permission| permission.to_string().width())
        .max()
        .unwrap_or(0);

    let from_default = |source: LayerSource| {
        matches!(target, PermissionTarget::Project(_)) && source != LayerSource::Project
    };
    let default_layers: Vec<&str> = [
        Some(("グローバル", breakdown.global.source)),
        breakdown
            .local
            .as_ref()
            .map(|local| ("ローカル", local.source)),
    ]
    .into_iter()
    .flatten()
    .filter(|(_, source)| from_default(*source))
    .map(|(name, _)| name)
    .collect();
    let headers = ["グローバル", "ローカル", "有効"];

    let mut lines = Vec::with_capacity(rows.len() + 2);
    let mut header = format!("{TABLE_INDENT}{}", " ".repeat(name_width));
    for text in &headers {
        header.push_str(TABLE_COLUMN_GAP);
        header.push_str(text);
    }
    lines.push(header);

    for permission in rows {
        let name = permission.to_string();
        let marks = [
            Mark::from_allowed(breakdown.global.permissions.contains(&permission)),
            match &breakdown.local {
                Some(local) => Mark::from_allowed(local.permissions.contains(&permission)),
                None => Mark::Unrestricted,
            },
            Mark::from_allowed(breakdown.effective.contains(&permission)),
        ];
        let mut line = format!(
            "{TABLE_INDENT}{name}{}",
            " ".repeat(name_width - name.width())
        );
        for (index, (mark, header)) in marks.iter().zip(&headers).enumerate() {
            let left = (header.width() - 1) / 2;
            line.push_str(TABLE_COLUMN_GAP);
            line.push_str(&" ".repeat(left));
            line.push_str(&mark.render(index == 2));
            if index < 2 {
                line.push_str(&" ".repeat(header.width() - 1 - left));
            }
        }
        lines.push(line);
    }

    if !default_layers.is_empty() {
        lines.push(format!(
            "{TABLE_INDENT}{STYLE_DIM}{}は default を使用{STYLE_DIM:#}",
            default_layers.join("・")
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Attachment, Issue, IssueType, Priority, Status, User};

    fn sample_issue() -> Issue {
        Issue {
            id: 1,
            project_id: 1,
            issue_key: "PROJ-123".to_string(),
            summary: "ログイン画面のエラー".to_string(),
            description: "本文".to_string(),
            issue_type: IssueType {
                id: 1,
                name: "バグ".to_string(),
            },
            status: Status {
                id: 1,
                project_id: 1,
                name: "未対応".to_string(),
            },
            priority: Priority {
                id: 1,
                name: "高".to_string(),
            },
            assignee: Some(User {
                id: 2,
                user_id: Some("yamada".to_string()),
                name: "山田太郎".to_string(),
                mail_address: None,
                nulab_account: None,
            }),
            category: vec![],
            versions: vec![],
            milestone: vec![],
            start_date: None,
            due_date: Some("2026-09-30".to_string()),
            estimated_hours: None,
            actual_hours: None,
            parent_issue_id: None,
            resolution: None,
            created_user: User {
                id: 1,
                user_id: Some("admin".to_string()),
                name: "admin".to_string(),
                mail_address: None,
                nulab_account: None,
            },
            created: "2026-07-23T06:10:15Z".to_string(),
            updated_user: User {
                id: 1,
                user_id: Some("admin".to_string()),
                name: "admin".to_string(),
                mail_address: None,
                nulab_account: None,
            },
            updated: "2026-07-30T08:09:49Z".to_string(),
            custom_fields: vec![],
            attachments: vec![
                Attachment {
                    id: 1,
                    name: "画面設計.png".to_string(),
                    size: 100,
                    created: None,
                },
                Attachment {
                    id: 2,
                    name: "修正案.png".to_string(),
                    size: 200,
                    created: None,
                },
            ],
        }
    }

    #[test]
    fn sanitize_single_line_replaces_tab_and_newline() {
        assert_eq!(sanitize_single_line("a\tb\nc"), "a b c");
        assert_eq!(
            sanitize_single_line("タブ\t改行\r\n件名"),
            "タブ 改行  件名"
        );
    }

    #[test]
    fn sanitize_single_line_keeps_other_characters_as_is() {
        // 連続する空白や全角スペースは原文のまま残す(件名を書き換えないため)
        assert_eq!(sanitize_single_line("設計　書  案"), "設計　書  案");
    }

    #[test]
    fn issue_list_line_is_tab_separated() {
        let lines = format_issue_list_lines(&[sample_issue()]);
        assert_eq!(
            lines,
            vec!["PROJ-123\t未対応\t山田太郎\tログイン画面のエラー"]
        );
    }

    #[test]
    fn issue_list_line_shows_hyphen_for_missing_assignee() {
        let mut issue = sample_issue();
        issue.assignee = None;
        issue.summary = "改行\nを含む件名".to_string();

        let lines = format_issue_list_lines(&[issue]);
        assert_eq!(lines, vec!["PROJ-123\t未対応\t-\t改行 を含む件名"]);
        assert_eq!(lines[0].matches('\t').count(), 3, "列がずれている");
    }

    #[test]
    fn issue_view_text_omits_absent_attributes() {
        let mut issue = sample_issue();
        issue.assignee = None;
        issue.due_date = None;
        issue.description = String::new();
        issue.attachments.clear();

        let lines = format_issue_view_lines(&issue, "https://example.backlog.com");

        assert!(!lines.iter().any(|l| l.starts_with("assignee:")));
        assert!(!lines.iter().any(|l| l.starts_with("due:")));
        assert!(!lines.iter().any(|l| l.starts_with("attachments:")));
        // 本文が空なら末尾の空行と本文行を出さない
        assert_eq!(
            lines.last().unwrap(),
            "url: https://example.backlog.com/view/PROJ-123"
        );
    }

    #[test]
    fn issue_view_text_includes_attributes_and_body() {
        let lines = format_issue_view_lines(&sample_issue(), "https://example.backlog.com");

        assert_eq!(lines[0], "key: PROJ-123");
        assert!(lines.contains(&"assignee: 山田太郎".to_string()));
        assert!(lines.contains(&"due: 2026-09-30".to_string()));
        assert!(lines.contains(&"attachments: 画面設計.png, 修正案.png".to_string()));
        // 属性の直後に空行を挟んで本文が続く
        assert_eq!(lines[lines.len() - 2], "");
        assert_eq!(lines[lines.len() - 1], "本文");
    }

    #[test]
    fn comment_list_text_numbers_and_keeps_empty_content() {
        use crate::models::Comment;

        let user = User {
            id: 2,
            user_id: Some("sato".to_string()),
            name: "佐藤花子".to_string(),
            mail_address: None,
            nulab_account: None,
        };
        let comments = vec![
            Comment {
                id: 67889,
                content: Some("ログを確認しました。".to_string()),
                change_log: None,
                created_user: user.clone(),
                created: "2026-07-29T10:15:06Z".to_string(),
                updated: "2026-07-29T10:15:06Z".to_string(),
                notifications: vec![],
            },
            // 本文のない操作履歴コメントもヘッダ行だけ残して省略しない
            Comment {
                id: 67890,
                content: None,
                change_log: None,
                created_user: user,
                created: "2026-07-30T14:02:31Z".to_string(),
                updated: "2026-07-30T14:02:31Z".to_string(),
                notifications: vec![],
            },
        ];

        let lines = format_comment_list_lines(&comments);
        assert_eq!(
            lines,
            vec![
                "#1\t67889\t佐藤花子\t2026-07-29T10:15:06Z".to_string(),
                "ログを確認しました。".to_string(),
                String::new(),
                "#2\t67890\t佐藤花子\t2026-07-30T14:02:31Z".to_string(),
                String::new(),
            ]
        );
    }

    fn permission_layers(
        global: &[(&str, &[&str])],
        local: Option<&[(&str, &[&str])]>,
    ) -> crate::permission::PermissionLayers {
        use crate::permission::{Layer, PermissionConfig, PermissionLayers};
        let layer = |entries: &[(&str, &[&str])]| {
            let raw = entries
                .iter()
                .map(|(k, v)| (k.to_string(), v.iter().map(|s| s.to_string()).collect()))
                .collect();
            Layer {
                path: "config.toml".into(),
                permissions: Some(PermissionConfig::parse(&raw).unwrap()),
            }
        };
        PermissionLayers {
            global: Some(layer(global)),
            local: local.map(layer),
        }
    }

    fn plain_table(
        layers: &crate::permission::PermissionLayers,
        target: &PermissionTarget,
    ) -> Vec<String> {
        format_permission_table_lines(target, &layers.breakdown(target))
            .iter()
            .map(|line| anstream::adapter::strip_str(line).to_string())
            .collect()
    }

    /// `needle` が始まる表示桁(全角を 2 として数える)。
    fn display_column(line: &str, needle: &str) -> usize {
        line[..line.find(needle).unwrap()].width()
    }

    #[test]
    fn permission_table_exact_layout_for_default_target() {
        let layers = permission_layers(
            &[("default", &["issue:read", "api:read"])],
            Some(&[("default", &["issue:read", "issue:write"])]),
        );
        let lines = plain_table(&layers, &PermissionTarget::Default);

        assert_eq!(lines.len(), 1 + 8);
        assert_eq!(
            lines[0],
            format!("  {}  グローバル  ローカル  有効", " ".repeat(16))
        );
        assert_eq!(
            lines[1],
            format!(
                "  issue:read{}  {}✓{}  {}✓{}  {}✓",
                " ".repeat(6),
                " ".repeat(4),
                " ".repeat(5),
                " ".repeat(3),
                " ".repeat(4),
                " "
            )
        );
        assert_eq!(
            lines[2],
            format!(
                "  issue:write{}  {}✗{}  {}✓{}  {}✗",
                " ".repeat(5),
                " ".repeat(4),
                " ".repeat(5),
                " ".repeat(3),
                " ".repeat(4),
                " "
            )
        );
        assert!(lines[7].starts_with("  api:read"));
        assert!(lines[8].starts_with("  api:write"));
        assert!(lines.iter().all(|line| !line.contains('·')));
    }

    #[test]
    fn permission_table_columns_align_by_display_width() {
        let layers = permission_layers(
            &[("default", &["issue:read"]), ("MYAPP", &["issue:read"])],
            Some(&[("MYAPP", &["issue:read", "comment:read"])]),
        );
        for target in layers.targets() {
            let lines = plain_table(&layers, &target);
            let header = &lines[0];
            let cols = ["グローバル", "ローカル", "有効"].map(|h| {
                let start = display_column(header, h);
                (start, start + (h.width() - 1) / 2)
            });
            // 記号はすべて見出しの中央の桁にある(全角見出しでもずれない)
            for line in &lines[1..] {
                for (_, center) in cols {
                    let symbol_columns: Vec<usize> = line
                        .char_indices()
                        .filter(|(_, c)| ['✓', '✗', '·'].contains(c))
                        .map(|(i, _)| line[..i].width())
                        .collect();
                    if line.contains(':') {
                        assert!(
                            symbol_columns.contains(&center),
                            "桁 {center} に記号がありません: {line:?} / {header:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn permission_table_notes_default_origin() {
        let layers = permission_layers(
            &[("default", &["issue:read"]), ("MYAPP", &["issue:read"])],
            Some(&[("default", &["issue:read"]), ("INFRA", &["issue:read"])]),
        );
        let project = |key: &str| PermissionTarget::Project(key.parse().unwrap());

        // MYAPP: グローバルは個別設定、ローカルは default から
        let myapp = plain_table(&layers, &project("MYAPP"));
        assert_eq!(myapp[0], "                    グローバル  ローカル  有効");
        assert_eq!(myapp.last().unwrap(), "  ローカルは default を使用");
        // INFRA: グローバルは default から、ローカルは個別設定
        let infra = plain_table(&layers, &project("INFRA"));
        assert_eq!(infra.last().unwrap(), "  グローバルは default を使用");
        // 両層とも default から
        let other = plain_table(&layers, &project("OTHER"));
        assert_eq!(
            other.last().unwrap(),
            "  グローバル・ローカルは default を使用"
        );
        // default 対象には付けない
        let default = plain_table(&layers, &PermissionTarget::Default);
        assert!(default.iter().all(|line| !line.contains("default を使用")));
    }

    #[test]
    fn permission_table_marks_builtin_global_as_default_and_unrestricted_local() {
        let layers = crate::permission::PermissionLayers::default();
        let target = PermissionTarget::Project("MYAPP".parse().unwrap());
        let lines = plain_table(&layers, &target);

        // api は個別設定の表に出ない(見出し + 6 行 + 注記)
        assert_eq!(lines.len(), 1 + 6 + 1);
        assert!(lines.iter().all(|line| !line.contains("api:")));
        assert!(lines[1..7].iter().all(|line| line.contains('·')));
        assert_eq!(lines[7], "  グローバルは default を使用");

        // ローカル層が制限する対象には · を付けない
        let restricted = permission_layers(&[], Some(&[("default", &["issue:read"])]));
        let lines = plain_table(&restricted, &target);
        assert!(lines.iter().all(|line| !line.contains('·')));
    }

    #[test]
    fn permission_table_colors_only_effective_column() {
        let layers = permission_layers(&[("default", &["issue:read"])], None);
        let target = PermissionTarget::Default;
        let lines = format_permission_table_lines(&target, &layers.breakdown(&target));

        let green = "\u{1b}[32m✓\u{1b}[0m";
        let red = "\u{1b}[31m✗\u{1b}[0m";
        // issue:read: グローバルは ✓(色なし)、有効は ✓(緑)
        assert!(lines[1].contains(green));
        assert_eq!(lines[1].matches("✓").count(), 2);
        assert_eq!(lines[1].matches('\u{1b}').count(), 2 * 2);
        // issue:write: グローバル ✗(色なし)、有効 ✗(赤)
        assert!(lines[2].contains(red));
        // · は dim
        assert!(lines[1].contains("\u{1b}[2m·\u{1b}[0m"));
    }

    #[test]
    fn attach_added_json_keeps_id_and_japanese_name() {
        let files = vec![AttachedFile {
            id: 501,
            name: "設計書.png".to_string(),
        }];

        let value = serde_json::to_value(attach_added_json(&files)).unwrap();
        assert_eq!(
            value,
            serde_json::json!([{"id": 501, "name": "設計書.png"}])
        );
    }
}
