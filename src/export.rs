use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use futures::future::try_join_all;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;

use crate::error::{BalomaError, ErrorKind};
use crate::issue_key::IssueKey;
use crate::models::{ChangeLogEntry, Comment, Issue, issue_url};
use crate::service::Service;

#[derive(Debug, Clone)]
pub struct ExportInput {
    pub issue_keys: Vec<IssueKey>,
    pub output_dir: PathBuf,
    pub no_attachments: bool,
    pub full: bool,
}

#[derive(Debug, Clone)]
pub struct ExportedIssue {
    pub key: String,
    pub dir: PathBuf,
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ExportResult {
    pub exports: Vec<ExportedIssue>,
}

pub async fn export_issues(
    service: &Service,
    input: ExportInput,
) -> Result<ExportResult, BalomaError> {
    // 同じ課題キーが重複指定されると、置換時に2回目の rename が失敗して
    // 「全件成功時のみ置換」の保証が崩れるため、先に取り除く
    let keys = dedupe_keys(&input.issue_keys);

    // 出力先を作るより前に検査する
    service.check_export_permissions(&keys, !input.no_attachments)?;

    let output_dir = input.output_dir.clone();
    tokio::fs::create_dir_all(&output_dir).await.map_err(|e| {
        BalomaError::internal_error(format!(
            "出力先ディレクトリを作成できません: {} ({e})",
            output_dir.display()
        ))
    })?;

    // rename で置換するため、出力先と同じファイルシステムに一時ディレクトリを作る
    let temp_dir = tempfile::tempdir_in(&output_dir).map_err(|e| {
        BalomaError::internal_error(format!(
            "一時ディレクトリを作成できません: {} ({e})",
            output_dir.display()
        ))
    })?;
    let temp_path = temp_dir.path().to_path_buf();

    let space_url = service.space_url().to_string();

    let export_results = match try_join_all(keys.iter().map(|issue_key| {
        let issue_key = issue_key.clone();
        let temp_path = temp_path.clone();
        let space_url = space_url.clone();
        let no_attachments = input.no_attachments;
        let full = input.full;
        async move {
            export_one_issue(
                service,
                &issue_key,
                &temp_path,
                &space_url,
                no_attachments,
                full,
            )
            .await
        }
    }))
    .await
    {
        Ok(results) => results,
        Err(err) => {
            if keys.len() > 1 {
                let key_strings: Vec<String> = keys.iter().map(ToString::to_string).collect();
                return Err(fetch_failed(&key_strings, err));
            }
            return Err(err);
        }
    };

    let backup_dir = tempfile::tempdir_in(&output_dir).map_err(|e| {
        BalomaError::internal_error(format!(
            "退避用ディレクトリを作成できません: {} ({e})",
            output_dir.display()
        ))
    })?;
    if let Err(error) =
        replace_exports(&output_dir, &temp_path, backup_dir.path(), &export_results).await
    {
        return Err(preserve_recovery_backup(error, backup_dir));
    }

    let exports = export_results
        .into_iter()
        .map(|mut exported| {
            exported.dir = output_dir.join(&exported.key);
            if let Ok(abs) = exported.dir.canonicalize() {
                exported.dir = abs;
            }
            exported
        })
        .collect();

    Ok(ExportResult { exports })
}

fn preserve_recovery_backup(mut error: BalomaError, backup_dir: tempfile::TempDir) -> BalomaError {
    // 退避が空(退避前の失敗や復元成功後)なら、残しても意味がないので通常どおり削除する
    let has_backup = std::fs::read_dir(backup_dir.path())
        .ok()
        .and_then(|mut entries| entries.next())
        .is_some();
    if !has_backup {
        return error;
    }

    let recovery_path = backup_dir.keep();
    error.message = format!(
        "{}。旧スナップショットは {} に退避されています",
        error.message,
        recovery_path.display()
    );
    error
}

async fn replace_exports(
    output_dir: &Path,
    temp_path: &Path,
    backup_path: &Path,
    export_results: &[ExportedIssue],
) -> Result<(), BalomaError> {
    let all_keys: Vec<String> = export_results.iter().map(|e| e.key.clone()).collect();
    let mut replaced_keys: Vec<String> = Vec::new();

    for (index, exported) in export_results.iter().enumerate() {
        let dest = output_dir.join(&exported.key);
        // 既存のスナップショットを先に退避することで、配置に失敗しても
        // 前回の成果物を復元できるようにする。
        let backup = backup_path.join(format!("backup-{index}"));
        let has_dest = match tokio::fs::symlink_metadata(&dest).await {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => {
                return Err(replace_error(
                    format!("既存の出力を確認できません: {} ({e})", dest.display()),
                    &replaced_keys,
                    &all_keys,
                ));
            }
        };

        if has_dest && let Err(e) = tokio::fs::rename(&dest, &backup).await {
            return Err(replace_error(
                format!("既存の出力を退避できません: {} ({e})", dest.display()),
                &replaced_keys,
                &all_keys,
            ));
        }

        let src = temp_path.join(&exported.key);
        if let Err(e) = tokio::fs::rename(&src, &dest).await {
            if has_dest {
                let _ = tokio::fs::rename(&backup, &dest).await;
            }
            let message = format!(
                "出力の配置に失敗しました: {} → {} ({e})",
                src.display(),
                dest.display()
            );
            return Err(replace_error(message, &replaced_keys, &all_keys));
        }
        replaced_keys.push(exported.key.clone());
    }
    Ok(())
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
fn fetch_failed(issue_keys: &[String], cause: BalomaError) -> BalomaError {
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

/// 課題キーの重複を取り除く(順序は維持)。プロジェクトキーは `IssueKey` が
/// 大文字に正規化済みなので、大文字小文字は意識しなくてよい。
fn dedupe_keys(keys: &[IssueKey]) -> Vec<IssueKey> {
    let mut seen = HashSet::new();
    keys.iter()
        .filter(|key| seen.insert((*key).clone()))
        .cloned()
        .collect()
}

async fn export_one_issue(
    service: &Service,
    issue_key: &IssueKey,
    temp_root: &Path,
    space_url: &str,
    no_attachments: bool,
    full: bool,
) -> Result<ExportedIssue, BalomaError> {
    let key = issue_key.to_string();
    let issue_dir = temp_root.join(&key);
    let attachments_dir = issue_dir.join("attachments");
    let snapshot = service
        .fetch_for_export(
            issue_key,
            (!no_attachments).then_some(attachments_dir.as_path()),
        )
        .await?;

    tokio::fs::create_dir_all(&issue_dir).await.map_err(|e| {
        BalomaError::internal_error(format!(
            "ディレクトリを作成できません: {} ({e})",
            issue_dir.display()
        ))
    })?;

    let mut id_to_rel_path: HashMap<u64, String> = HashMap::new();
    let mut files = vec!["issue.md".to_string()];
    for file in snapshot.attachments {
        let rel_path = format!("attachments/{}", file.name);
        id_to_rel_path.insert(file.id, rel_path.clone());
        files.push(rel_path);
    }
    files.sort();

    let issue_md = render_issue_md(
        &snapshot.issue,
        &snapshot.comments,
        space_url,
        &id_to_rel_path,
        no_attachments,
        full,
        TimeZone::system(),
    )?;

    let issue_md_path = issue_dir.join("issue.md");
    tokio::fs::write(&issue_md_path, issue_md)
        .await
        .map_err(|e| {
            BalomaError::internal_error(format!(
                "issue.md の書き込みに失敗しました: {} ({e})",
                issue_md_path.display()
            ))
        })?;

    Ok(ExportedIssue {
        key,
        dir: issue_dir,
        files,
    })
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
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    attachments: Option<Vec<String>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    attachments_excluded: bool,
}

/// 取得済みデータから issue.md の全文を組み立てる。
pub fn render_issue_md(
    issue: &Issue,
    comments: &[Comment],
    space_url: &str,
    id_to_rel_path: &HashMap<u64, String>,
    no_attachments: bool,
    full: bool,
    tz: TimeZone,
) -> Result<String, BalomaError> {
    let front_matter = build_front_matter(issue, space_url, id_to_rel_path, no_attachments)?;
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
        key: &issue.issue_key,
        summary: &issue.summary,
        issue_type: &issue.issue_type.name,
        status: &issue.status.name,
        assignee,
        due,
        url: issue_url(space_url, &issue.issue_key),
        attachments,
        attachments_excluded: no_attachments,
    };

    let yaml = serde_yaml_ng::to_string(&front).map_err(|e| {
        BalomaError::internal_error(format!("front matter の生成に失敗しました: {e}"))
    })?;

    Ok(format!("---\n{yaml}---"))
}

pub fn format_due_date(api_datetime: &str) -> String {
    api_datetime
        .split('T')
        .next()
        .unwrap_or(api_datetime)
        .to_string()
}

pub fn format_comment_created(api_datetime: &str, tz: TimeZone) -> Result<String, BalomaError> {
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

pub fn should_include_comment(comment: &Comment, full: bool) -> bool {
    if full {
        return true;
    }
    comment
        .content
        .as_ref()
        .is_some_and(|content| !content.is_empty())
}

pub fn comment_body(comment: &Comment, full: bool) -> String {
    if let Some(content) = &comment.content
        && !content.is_empty()
    {
        return content.clone();
    }

    if full {
        format_change_log(comment.change_log.as_deref().unwrap_or(&[]))
    } else {
        String::new()
    }
}

pub fn format_change_log(entries: &[ChangeLogEntry]) -> String {
    entries
        .iter()
        .map(|entry| {
            format!(
                "{}: {} → {}",
                entry.field,
                format_change_value(entry.original_value.as_ref()),
                format_change_value(entry.new_value.as_ref()),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_change_value(value: Option<&serde_json::Value>) -> String {
    match value {
        None | Some(serde_json::Value::Null) => "-".to_string(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

pub fn comment_attachment_paths(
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
            project_id: 1,
            issue_key: "PROJ-123".to_string(),
            summary: "件名: \"引用\"と改行\n含む".to_string(),
            description: "本文".to_string(),
            issue_type: IssueType {
                id: 1,
                name: "バグ".to_string(),
            },
            status: Status {
                id: 1,
                project_id: 1,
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
                mail_address: None,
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
            attachments: vec![],
        }
    }

    fn tokyo() -> TimeZone {
        TimeZone::get("Asia/Tokyo").unwrap()
    }

    #[test]
    fn dedupe_keys_ignores_case_and_keeps_order() {
        let keys: Vec<IssueKey> = vec!["PROJ-1", "proj-1", "PROJ-2"]
            .into_iter()
            .map(|s| s.parse().unwrap())
            .collect();
        let deduped: Vec<String> = dedupe_keys(&keys).iter().map(ToString::to_string).collect();
        assert_eq!(deduped, vec!["PROJ-1", "PROJ-2"]);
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
            "https://example.backlog.com",
            &HashMap::new(),
            false,
        )
        .unwrap();
        assert!(!yaml.contains("assignee:"));
        assert!(!yaml.contains("due:"));
    }

    #[test]
    fn front_matter_shows_attachments_excluded() {
        let issue = sample_issue();
        let yaml = build_front_matter(&issue, "https://example.backlog.com", &HashMap::new(), true)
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
            mail_address: None,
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

    #[test]
    fn full_mode_formats_change_log_for_empty_content() {
        let entries = vec![ChangeLogEntry {
            field: "status".to_string(),
            new_value: Some(serde_json::Value::String("処理中".to_string())),
            original_value: Some(serde_json::Value::String("未対応".to_string())),
            attachment_info: None,
        }];
        assert_eq!(format_change_log(&entries), "status: 未対応 → 処理中");
        assert_eq!(format_change_value(None), "-");
        assert_eq!(format_change_value(Some(&serde_json::Value::Null)), "-");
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
                mail_address: None,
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
