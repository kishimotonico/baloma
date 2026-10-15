//! エクスポートの出力。issue.md の整形と、出力先への配置(一時ディレクトリへの書き出し、
//! 全件成功したときだけの置換)を受け持つ。課題の取得は service が行う。

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;

use crate::error::{BalomaError, ErrorKind};
use crate::issue_key::IssueKey;
use crate::models::{ChangeLogEntry, Comment, Issue, IssueWithParent};

/// 出力先と同じファイルシステムに作る一時ディレクトリ。課題ごとの出力をここに集め、
/// 全件そろったら [`Staging::replace`] で出力先へ置き換える。
pub(crate) struct Staging {
    output_dir: PathBuf,
    temp_dir: tempfile::TempDir,
}

impl Staging {
    pub(crate) async fn create(output_dir: &Path) -> Result<Self, BalomaError> {
        tokio::fs::create_dir_all(output_dir).await.map_err(|e| {
            BalomaError::internal_error(format!(
                "出力先ディレクトリを作成できません: {} ({e})",
                output_dir.display()
            ))
        })?;
        let temp_dir = tempfile::tempdir_in(output_dir).map_err(|e| {
            BalomaError::internal_error(format!(
                "一時ディレクトリを作成できません: {} ({e})",
                output_dir.display()
            ))
        })?;
        Ok(Self {
            output_dir: output_dir.to_path_buf(),
            temp_dir,
        })
    }

    /// 課題1件分の一時ディレクトリ(まだ存在しないことがある)
    pub(crate) fn issue_dir(&self, key: &str) -> PathBuf {
        self.temp_dir.path().join(key)
    }

    pub(crate) async fn write_issue_md(&self, key: &str, content: &str) -> Result<(), BalomaError> {
        let issue_dir = self.issue_dir(key);
        tokio::fs::create_dir_all(&issue_dir).await.map_err(|e| {
            BalomaError::internal_error(format!(
                "ディレクトリを作成できません: {} ({e})",
                issue_dir.display()
            ))
        })?;
        let path = issue_dir.join("issue.md");
        tokio::fs::write(&path, content).await.map_err(|e| {
            BalomaError::internal_error(format!(
                "issue.md の書き込みに失敗しました: {} ({e})",
                path.display()
            ))
        })
    }

    /// 課題ごとに旧スナップショットを退避してから新しいものを置く。
    /// 配置に失敗したら旧スナップショットを戻す。戻せなかったときだけ退避先を残す。
    async fn replace(
        self,
        keys: &[String],
        progress: &mut ReplaceProgress,
    ) -> Result<(), BalomaError> {
        let backup_dir = tempfile::tempdir_in(&self.output_dir).map_err(|e| {
            progress.error(format!(
                "退避用ディレクトリを作成できません: {} ({e})",
                self.output_dir.display()
            ))
        })?;

        for (index, key) in keys.iter().enumerate() {
            let dest = self.output_dir.join(key);
            // 既存のスナップショットを先に退避することで、配置に失敗しても
            // 前回の成果物を復元できるようにする。
            let backup = backup_dir.path().join(format!("backup-{index}"));
            let has_dest = match tokio::fs::symlink_metadata(&dest).await {
                Ok(_) => true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => {
                    return Err(progress.error(format!(
                        "既存の出力を確認できません: {} ({e})",
                        dest.display()
                    )));
                }
            };

            if has_dest && let Err(e) = tokio::fs::rename(&dest, &backup).await {
                return Err(progress.error(format!(
                    "既存の出力を退避できません: {} ({e})",
                    dest.display()
                )));
            }

            let src = self.issue_dir(key);
            if let Err(e) = tokio::fs::rename(&src, &dest).await {
                let mut message = format!(
                    "出力の配置に失敗しました: {} → {} ({e})",
                    src.display(),
                    dest.display()
                );
                if has_dest && let Err(restore) = tokio::fs::rename(&backup, &dest).await {
                    let kept = backup_dir.keep();
                    message.push_str(&format!(
                        "。旧スナップショットの復元にも失敗しました({restore})。{} に退避されています",
                        kept.join(format!("backup-{index}")).display()
                    ));
                }
                return Err(progress.error(message));
            }
            progress.replaced.push(key.clone());
        }
        Ok(())
    }
}

/// 1つの出力先への置換の内容。`keys` は出力先の下に置く課題キー
pub(crate) struct Replacement {
    pub staging: Staging,
    pub keys: Vec<String>,
}

/// 複数の出力先をまとめて置き換える。失敗したときのエラーは、全出力先を通した置換済みと未置換を示す。
pub(crate) async fn replace_all(replacements: Vec<Replacement>) -> Result<(), BalomaError> {
    let mut progress = ReplaceProgress {
        all: replacements
            .iter()
            .flat_map(|replacement| replacement.keys.iter().cloned())
            .collect(),
        replaced: Vec::new(),
    };
    for replacement in replacements {
        replacement
            .staging
            .replace(&replacement.keys, &mut progress)
            .await?;
    }
    Ok(())
}

struct ReplaceProgress {
    all: Vec<String>,
    replaced: Vec<String>,
}

impl ReplaceProgress {
    fn error(&self, message: String) -> BalomaError {
        replace_error(message, &self.replaced, &self.all)
    }
}

fn replace_error(message: String, replaced_keys: &[String], all_keys: &[String]) -> BalomaError {
    let pending_keys: Vec<String> = all_keys
        .iter()
        .filter(|key| !replaced_keys.contains(key))
        .cloned()
        .collect();
    let message = format!(
        "{message}(置換済み: {}、未置換: {})",
        format_key_list(replaced_keys),
        format_key_list(&pending_keys),
    );
    BalomaError::new(
        ErrorKind::InternalError,
        message,
        Some(
            "未置換の課題を再エクスポートし、置換済みの課題が意図どおりか確認してください"
                .to_string(),
        ),
    )
    .with_details(progress_details(replaced_keys, &pending_keys))
}

/// 出力先へ置換する前に失敗したときのエラー。原因のエラーに「置換済みは無い」ことを補う。
pub(crate) fn not_replaced(issue_keys: &[String], cause: BalomaError) -> BalomaError {
    let message = format!(
        "エクスポートに失敗しました(出力先はまだ置き換えていません): {}",
        cause.message
    );
    let hint = cause.hint.clone();
    cause
        .with_message_and_hint(message, hint)
        .with_details(progress_details(&[], issue_keys))
}

/// 置換済みと未置換の課題キー。`--json` の `error.details` に出す
fn progress_details(replaced_keys: &[String], pending_keys: &[String]) -> serde_json::Value {
    serde_json::json!({
        "replacedIssueKeys": replaced_keys,
        "pendingIssueKeys": pending_keys,
    })
}

fn format_key_list(keys: &[String]) -> String {
    if keys.is_empty() {
        "なし".to_string()
    } else {
        keys.join(", ")
    }
}

#[derive(Serialize)]
struct IssueFrontMatter<'a> {
    key: &'a str,
    summary: &'a str,
    #[serde(rename = "type")]
    issue_type: &'a str,
    status: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    assignee: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    due: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    attachments: Option<Vec<String>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    attachments_excluded: bool,
}

/// 取得済みデータから issue.md の全文を組み立てる。
pub(crate) fn render_issue_md(
    issue: &IssueWithParent,
    comments: &[Comment],
    space_url: &str,
    id_to_rel_path: &HashMap<u64, String>,
    no_attachments: bool,
    full: bool,
    tz: TimeZone,
) -> Result<String, BalomaError> {
    let front_matter = build_front_matter(
        &issue.issue,
        issue.parent.as_ref(),
        space_url,
        id_to_rel_path,
        no_attachments,
    )?;
    let issue = &issue.issue;
    let included = included_comments(comments, full);
    let total = included.len();

    let mut body = String::new();
    body.push_str(&front_matter);
    body.push_str("\n\n<!-- baloma:description -->\n\n");
    body.push_str(&issue.description);

    for (index, comment) in included.into_iter().enumerate() {
        let marker = build_comment_marker(comment, index + 1, total, id_to_rel_path, &tz)?;
        body.push('\n');
        body.push('\n');
        body.push_str(&marker);
        body.push('\n');
        body.push('\n');
        body.push_str(&comment_body(comment, full));
    }

    if !body.ends_with('\n') {
        body.push('\n');
    }

    Ok(body)
}

fn build_front_matter(
    issue: &Issue,
    parent: Option<&IssueKey>,
    space_url: &str,
    id_to_rel_path: &HashMap<u64, String>,
    no_attachments: bool,
) -> Result<String, BalomaError> {
    let assignee = issue.assignee.as_ref().map(|u| u.name.as_str());
    let due = issue.due_date.as_deref().map(format_due_date);

    let attachments = if no_attachments {
        None
    } else {
        let mut paths: Vec<String> = id_to_rel_path.values().cloned().collect();
        paths.sort();
        if paths.is_empty() { None } else { Some(paths) }
    };

    let front = IssueFrontMatter {
        key: &issue.issue_key.to_string(),
        summary: &issue.summary,
        issue_type: &issue.issue_type.name,
        status: &issue.status.name,
        assignee,
        due,
        parent: parent.map(ToString::to_string),
        url: issue.issue_key.url(space_url),
        attachments,
        attachments_excluded: no_attachments,
    };

    let yaml = serde_yaml_ng::to_string(&front).map_err(|e| {
        BalomaError::internal_error(format!("front matter の生成に失敗しました: {e}"))
    })?;

    Ok(format!("---\n{yaml}---"))
}

fn format_due_date(api_datetime: &str) -> String {
    api_datetime
        .split('T')
        .next()
        .unwrap_or(api_datetime)
        .to_string()
}

fn format_comment_created(api_datetime: &str, tz: TimeZone) -> Result<String, BalomaError> {
    let timestamp = Timestamp::from_str(api_datetime).map_err(|e| {
        BalomaError::internal_error(format!("日時の解析に失敗しました: {api_datetime} ({e})"))
    })?;
    let zoned = timestamp.to_zoned(tz);
    Ok(zoned.strftime("%Y-%m-%dT%H:%M").to_string())
}

fn included_comments(comments: &[Comment], full: bool) -> Vec<&Comment> {
    comments
        .iter()
        .filter(|comment| should_include_comment(comment, full))
        .collect()
}

fn should_include_comment(comment: &Comment, full: bool) -> bool {
    full || comment.has_body()
}

const CHANGES_MARKER: &str = "<!-- baloma:changes -->";

fn comment_body(comment: &Comment, full: bool) -> String {
    let content = comment.content.as_deref().filter(|c| !c.is_empty());
    let changes = if full {
        format_change_log(comment.change_log.as_deref().unwrap_or(&[]))
    } else {
        String::new()
    };

    match (content, changes.is_empty()) {
        (Some(content), true) => content.to_string(),
        (Some(content), false) => format!("{content}\n\n{CHANGES_MARKER}\n\n{changes}"),
        (None, true) => String::new(),
        (None, false) => format!("{CHANGES_MARKER}\n\n{changes}"),
    }
}

/// ブロックは次のマーカーまで続くので、1行の変更を先にすべて並べ、ブロックはその後ろに置く。
/// それぞれ API の順を保つ。
fn format_change_log(entries: &[ChangeLogEntry]) -> String {
    let mut lines = Vec::new();
    let mut blocks = Vec::new();
    for entry in entries {
        let before = ChangeLogEntry::raw_text(entry.original_value.as_ref());
        let after = ChangeLogEntry::raw_text(entry.new_value.as_ref());
        if entry.is_description() || before.contains('\n') || after.contains('\n') {
            blocks.push(format!(
                "{}\n\n{}",
                change_block(entry.name(), "before", &before),
                change_block(entry.name(), "after", &after)
            ));
        } else {
            lines.push(entry.line());
        }
    }

    let mut parts = Vec::new();
    if !lines.is_empty() {
        parts.push(lines.join("\n"));
    }
    parts.extend(blocks);
    parts.join("\n\n")
}

/// 値が空のときは中身を置かず、マーカーの `empty` 属性で示す。
fn change_block(field: &str, side: &str, value: &str) -> String {
    if value.is_empty() {
        format!("<!-- baloma:change field={field} {side} empty -->")
    } else {
        format!("<!-- baloma:change field={field} {side} -->\n\n{value}")
    }
}

fn comment_attachment_paths(
    comment: &Comment,
    id_to_rel_path: &HashMap<u64, String>,
) -> Vec<String> {
    let Some(entries) = &comment.change_log else {
        return Vec::new();
    };

    let mut paths = Vec::new();
    for entry in entries {
        if entry.field == "attachment"
            && let Some(info) = &entry.attachment_info
            && let Some(path) = id_to_rel_path.get(&info.id)
        {
            paths.push(path.clone());
        }
    }
    paths
}

fn build_comment_marker(
    comment: &Comment,
    index: usize,
    total: usize,
    id_to_rel_path: &HashMap<u64, String>,
    tz: &TimeZone,
) -> Result<String, BalomaError> {
    let created = format_comment_created(&comment.created, tz.clone())?;
    let mut marker = format!(
        "<!-- baloma:comment {index}/{total} id={} author={} created={created} -->",
        comment.id, comment.created_user.name,
    );

    let attachment_paths = comment_attachment_paths(comment, id_to_rel_path);
    if !attachment_paths.is_empty() {
        marker = format!(
            "<!-- baloma:comment {index}/{total} id={} author={} created={created} attachments={} -->",
            comment.id,
            comment.created_user.name,
            attachment_paths.join(","),
        );
    }

    Ok(marker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{IssueType, Priority, Status, User};

    fn sample_issue() -> Issue {
        Issue {
            id: 1,
            issue_key: "PROJ-123".parse().unwrap(),
            summary: "件名: \"引用\"と改行\n含む".to_string(),
            description: "本文".to_string(),
            issue_type: IssueType {
                id: 1,
                name: "バグ".to_string(),
            },
            status: Status {
                id: 1,
                name: "処理中".to_string(),
            },
            priority: Priority {
                id: 1,
                name: "高".to_string(),
            },
            assignee: Some(User {
                id: 2,
                user_id: Some("yamada".to_string()),
                name: "山田太郎".to_string(),
                nulab_account: None,
            }),
            category: vec![],
            versions: vec![],
            milestone: vec![],
            start_date: None,
            due_date: Some("2026-09-30T00:00:00Z".to_string()),
            estimated_hours: None,
            actual_hours: None,
            parent_issue_id: None,
            resolution: None,
            created_user: User {
                id: 1,
                user_id: Some("admin".to_string()),
                name: "admin".to_string(),
                nulab_account: None,
            },
            created: "2026-07-23T06:10:15Z".to_string(),
            updated_user: User {
                id: 1,
                user_id: Some("admin".to_string()),
                name: "admin".to_string(),
                nulab_account: None,
            },
            updated: "2026-07-30T08:09:49Z".to_string(),
            custom_fields: vec![],
            attachments: vec![],
        }
    }

    fn tokyo() -> TimeZone {
        TimeZone::get("Asia/Tokyo").unwrap()
    }

    #[test]
    fn format_due_date_extracts_date_part() {
        assert_eq!(format_due_date("2026-09-30T00:00:00Z"), "2026-09-30");
        assert_eq!(format_due_date("2026-09-30"), "2026-09-30");
    }

    #[test]
    fn format_comment_created_converts_to_local_minute_precision() {
        let formatted = format_comment_created("2026-07-29T10:15:06Z", tokyo()).unwrap();
        assert_eq!(formatted, "2026-07-29T19:15");
    }

    #[test]
    fn front_matter_escapes_special_characters_in_summary() {
        let issue = sample_issue();
        let yaml = build_front_matter(
            &issue,
            None,
            "https://example.backlog.com",
            &HashMap::new(),
            false,
        )
        .unwrap();
        assert!(yaml.contains("summary:"));
        assert!(yaml.contains("件名"));
        assert!(yaml.contains("due: 2026-09-30"));
        assert!(yaml.contains("assignee: 山田太郎"));
        assert!(!yaml.contains("attachments_excluded"));
    }

    #[test]
    fn front_matter_omits_assignee_and_due_when_absent() {
        let mut issue = sample_issue();
        issue.assignee = None;
        issue.due_date = None;

        let yaml = build_front_matter(
            &issue,
            None,
            "https://example.backlog.com",
            &HashMap::new(),
            false,
        )
        .unwrap();
        assert!(!yaml.contains("assignee:"));
        assert!(!yaml.contains("due:"));
        assert!(!yaml.contains("parent:"));
    }

    #[test]
    fn front_matter_has_parent_key() {
        let parent: IssueKey = "PROJ-100".parse().unwrap();
        let yaml = build_front_matter(
            &sample_issue(),
            Some(&parent),
            "https://example.backlog.com",
            &HashMap::new(),
            false,
        )
        .unwrap();
        assert!(yaml.contains("parent: PROJ-100"));
    }

    #[test]
    fn front_matter_shows_attachments_excluded() {
        let issue = sample_issue();
        let yaml = build_front_matter(
            &issue,
            None,
            "https://example.backlog.com",
            &HashMap::new(),
            true,
        )
        .unwrap();
        assert!(yaml.contains("attachments_excluded: true"));
        assert!(!yaml.contains("attachments:"));
    }

    #[test]
    fn comment_marker_includes_index_and_attachments() {
        let user = User {
            id: 2,
            user_id: Some("sato".to_string()),
            name: "佐藤花子".to_string(),
            nulab_account: None,
        };
        let comment = Comment {
            id: 67890,
            content: Some("本文".to_string()),
            change_log: Some(vec![ChangeLogEntry {
                field: "attachment".to_string(),
                new_value: Some(serde_json::Value::String("design.txt".to_string())),
                original_value: None,
                attachment_info: Some(crate::models::AttachmentInfo {
                    id: 12347,
                    name: "design.txt".to_string(),
                }),
            }]),
            created_user: user,
            created: "2026-07-30T14:02:31Z".to_string(),
            updated: "2026-07-30T14:02:31Z".to_string(),
            notifications: vec![],
        };

        let mut paths = HashMap::new();
        paths.insert(12347, "attachments/12347_修正案.png".to_string());

        let marker = build_comment_marker(&comment, 2, 2, &paths, &tokyo()).unwrap();
        assert_eq!(
            marker,
            "<!-- baloma:comment 2/2 id=67890 author=佐藤花子 created=2026-07-30T23:02 attachments=attachments/12347_修正案.png -->"
        );
    }

    fn entry(field: &str, from: Option<&str>, to: Option<&str>) -> ChangeLogEntry {
        ChangeLogEntry {
            field: field.to_string(),
            original_value: from.map(|s| serde_json::json!(s)),
            new_value: to.map(|s| serde_json::json!(s)),
            attachment_info: None,
        }
    }

    fn comment_with(content: Option<&str>, change_log: Vec<ChangeLogEntry>) -> Comment {
        Comment {
            id: 67891,
            content: content.map(str::to_string),
            change_log: Some(change_log),
            created_user: User {
                id: 2,
                user_id: Some("sato".to_string()),
                name: "佐藤花子".to_string(),
                nulab_account: None,
            },
            created: "2026-07-30T14:02:31Z".to_string(),
            updated: "2026-07-30T14:02:31Z".to_string(),
            notifications: vec![],
        }
    }

    #[test]
    fn change_log_inline_entries_are_one_line_each() {
        let entries = vec![
            entry("status", Some("未対応"), Some("処理中")),
            entry("assignee", None, Some("山田太郎")),
        ];
        assert_eq!(
            format_change_log(&entries),
            "status: 未対応 → 処理中\nassignee: - → 山田太郎"
        );
    }

    #[test]
    fn change_log_uses_converted_names_in_lines_and_blocks() {
        let entries = vec![
            entry("assigner", Some("山田太郎"), Some("佐藤花子")),
            entry("limitDate", None, Some("2026-10-31")),
            entry("component", Some("画面\n設計"), Some("基盤")),
        ];
        assert_eq!(
            format_change_log(&entries),
            "assignee: 山田太郎 → 佐藤花子\ndueDate: - → 2026-10-31\n\n\
             <!-- baloma:change field=category before -->\n\n画面\n設計\n\n\
             <!-- baloma:change field=category after -->\n\n基盤"
        );
    }

    #[test]
    fn change_log_places_inline_entries_before_blocks() {
        let entries = vec![
            entry("description", Some("旧説明"), Some("新しい説明\n二行目")),
            entry("status", Some("未対応"), Some("処理中")),
        ];
        assert_eq!(
            format_change_log(&entries),
            "status: 未対応 → 処理中\n\n\
             <!-- baloma:change field=description before -->\n\n旧説明\n\n\
             <!-- baloma:change field=description after -->\n\n新しい説明\n二行目"
        );
    }

    #[test]
    fn change_log_places_inline_entries_before_multiline_custom_field() {
        let entries = vec![
            entry("備考", Some("一行目\n二行目"), Some("三行目\n四行目")),
            entry("priority", Some("中"), Some("高")),
        ];
        assert_eq!(
            format_change_log(&entries),
            "priority: 中 → 高\n\n\
             <!-- baloma:change field=備考 before -->\n\n一行目\n二行目\n\n\
             <!-- baloma:change field=備考 after -->\n\n三行目\n四行目"
        );
    }

    #[test]
    fn change_log_keeps_order_of_multiple_blocks() {
        let entries = vec![
            entry("description", Some("旧"), Some("新\n説明")),
            entry("status", Some("未対応"), Some("処理中")),
            entry("備考", Some("前\n後"), Some("")),
            entry("assignee", None, Some("山田太郎")),
        ];
        assert_eq!(
            format_change_log(&entries),
            "status: 未対応 → 処理中\nassignee: - → 山田太郎\n\n\
             <!-- baloma:change field=description before -->\n\n旧\n\n\
             <!-- baloma:change field=description after -->\n\n新\n説明\n\n\
             <!-- baloma:change field=備考 before -->\n\n前\n後\n\n\
             <!-- baloma:change field=備考 after empty -->"
        );
    }

    #[test]
    fn comment_body_default_is_content_only() {
        let comment = comment_with(
            Some("対応しました。"),
            vec![entry("status", Some("未対応"), Some("処理中"))],
        );
        assert_eq!(comment_body(&comment, false), "対応しました。");
    }

    #[test]
    fn comment_body_full_appends_changes_after_content() {
        let comment = comment_with(
            Some("説明を整理しました。\n詳細は下記。"),
            vec![
                entry("status", Some("処理中"), Some("処理済み")),
                entry(
                    "description",
                    Some("本番で 500 エラー"),
                    Some("本番で 500 エラー\n再現率 100%"),
                ),
            ],
        );
        assert_eq!(
            comment_body(&comment, true),
            "説明を整理しました。\n詳細は下記。\n\n\
             <!-- baloma:changes -->\n\n\
             status: 処理中 → 処理済み\n\n\
             <!-- baloma:change field=description before -->\n\n\
             本番で 500 エラー\n\n\
             <!-- baloma:change field=description after -->\n\n\
             本番で 500 エラー\n再現率 100%"
        );
    }

    #[test]
    fn comment_body_full_starts_with_marker_without_content() {
        let comment = comment_with(None, vec![entry("status", Some("未対応"), Some("処理中"))]);
        assert_eq!(
            comment_body(&comment, true),
            "<!-- baloma:changes -->\n\nstatus: 未対応 → 処理中"
        );
        assert_eq!(comment_body(&comment, false), "");
    }

    #[test]
    fn comment_body_full_marks_empty_description_values() {
        let comment = comment_with(
            None,
            vec![
                entry("description", None, Some("新しい説明")),
                entry("description", Some("旧説明"), Some("")),
                entry("summary", Some("旧件名"), Some("新\n件名")),
            ],
        );
        assert_eq!(
            comment_body(&comment, true),
            "<!-- baloma:changes -->\n\n\
             <!-- baloma:change field=description before empty -->\n\n\
             <!-- baloma:change field=description after -->\n\n\
             新しい説明\n\n\
             <!-- baloma:change field=description before -->\n\n\
             旧説明\n\n\
             <!-- baloma:change field=description after empty -->\n\n\
             <!-- baloma:change field=summary before -->\n\n\
             旧件名\n\n\
             <!-- baloma:change field=summary after -->\n\n\
             新\n件名"
        );
    }

    #[test]
    fn render_issue_md_full_adds_changes_to_commented_body_only_in_full() {
        let issue = IssueWithParent {
            issue: sample_issue(),
            parent: None,
        };
        let comments = vec![comment_with(
            Some("ステータスを変えました。"),
            vec![entry("status", Some("処理中"), Some("処理済み"))],
        )];
        let render = |full| {
            render_issue_md(
                &issue,
                &comments,
                "https://example.backlog.com",
                &HashMap::new(),
                false,
                full,
                tokyo(),
            )
            .unwrap()
        };

        let default = render(false);
        assert!(default.ends_with("-->\n\nステータスを変えました。\n"));
        assert!(!default.contains("baloma:changes"));

        let full = render(true);
        assert!(full.ends_with(
            "ステータスを変えました。\n\n<!-- baloma:changes -->\n\nstatus: 処理中 → 処理済み\n"
        ));
    }

    #[test]
    fn should_include_comment_respects_full_flag() {
        let comment = Comment {
            id: 1,
            content: None,
            change_log: Some(vec![]),
            created_user: User {
                id: 1,
                user_id: Some("a".to_string()),
                name: "a".to_string(),
                nulab_account: None,
            },
            created: "2026-07-29T10:15:06Z".to_string(),
            updated: "2026-07-29T10:15:06Z".to_string(),
            notifications: vec![],
        };
        assert!(!should_include_comment(&comment, false));
        assert!(should_include_comment(&comment, true));
    }
}
