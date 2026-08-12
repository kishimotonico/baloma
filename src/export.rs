use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::str::FromStr;

use directories::ProjectDirs;
use futures::future::try_join_all;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;

use crate::error::BalomaError;
use crate::models::{ChangeLogEntry, Comment, Issue, issue_url};
use crate::service::{AttachmentNaming, Service};

#[derive(Debug, Clone)]
pub struct ExportInput {
    pub issue_keys: Vec<String>,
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
    pub count: usize,
}

/// 既定のエクスポート出力先 (`~/.cache/baloma/export/`)
pub fn default_export_dir() -> PathBuf {
    ProjectDirs::from("", "", "baloma")
        .map(|dirs| dirs.cache_dir().join("export"))
        .unwrap_or_else(|| PathBuf::from("export"))
}

pub async fn export_issues(
    service: &Service,
    input: ExportInput,
) -> Result<ExportResult, BalomaError> {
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
    // 同じ課題キーが重複指定されると、置換時に2回目の rename が失敗して
    // 「全件成功時のみ置換」の保証が崩れるため、先に取り除く
    let keys = dedupe_keys(&input.issue_keys);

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
                return Err(BalomaError::export_fetch_failed(&keys, err));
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
    if let Err(error) = replace_exports(
        &output_dir,
        &temp_path,
        backup_dir.path(),
        &export_results,
        rename_fs,
    )
    .await
    {
        return Err(preserve_recovery_backup(error, backup_dir));
    }

    let count = export_results.len();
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

    Ok(ExportResult { exports, count })
}

fn preserve_recovery_backup(mut error: BalomaError, backup_dir: tempfile::TempDir) -> BalomaError {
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
    if let Some(details) = error.details.as_mut()
        && let Some(object) = details.as_object_mut()
    {
        object.insert(
            "recoveryPath".to_string(),
            serde_json::Value::String(recovery_path.display().to_string()),
        );
    }
    error
}

type RenameFuture = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;
type RenameOperation = fn(PathBuf, PathBuf) -> RenameFuture;

fn rename_fs(src: PathBuf, dest: PathBuf) -> RenameFuture {
    Box::pin(tokio::fs::rename(src, dest))
}

async fn replace_exports(
    output_dir: &Path,
    temp_path: &Path,
    backup_path: &Path,
    export_results: &[ExportedIssue],
    rename: RenameOperation,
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

        if has_dest && let Err(e) = rename(dest.clone(), backup.clone()).await {
            return Err(replace_error(
                format!("既存の出力を退避できません: {} ({e})", dest.display()),
                &replaced_keys,
                &all_keys,
            ));
        }

        let src = temp_path.join(&exported.key);
        if let Err(e) = rename(src.clone(), dest.clone()).await {
            let restore_error = if has_dest {
                rename(backup, dest.clone()).await.err()
            } else {
                None
            };
            let message = match restore_error {
                Some(restore_error) => format!(
                    "出力の配置に失敗しました: {} → {} ({e})。既存の出力の復元にも失敗しました ({restore_error})",
                    src.display(),
                    dest.display()
                ),
                None => format!(
                    "出力の配置に失敗しました: {} → {} ({e})",
                    src.display(),
                    dest.display()
                ),
            };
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
    BalomaError::export_replace_failed(message, replaced_keys, &pending_keys)
}

/// 大文字小文字を無視して課題キーの重複を取り除く(順序は維持)。
fn dedupe_keys(keys: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    keys.iter()
        .filter(|key| seen.insert(key.to_uppercase()))
        .cloned()
        .collect()
}

async fn export_one_issue(
    service: &Service,
    issue_key: &str,
    temp_root: &Path,
    space_url: &str,
    no_attachments: bool,
    full: bool,
) -> Result<ExportedIssue, BalomaError> {
    let issue = service.get_issue(issue_key).await?;
    let comments = service.fetch_all_comments(issue_key).await?;

    let issue_dir = temp_root.join(&issue.issue_key);
    let attachments_dir = issue_dir.join("attachments");
    tokio::fs::create_dir_all(&issue_dir).await.map_err(|e| {
        BalomaError::internal_error(format!(
            "ディレクトリを作成できません: {} ({e})",
            issue_dir.display()
        ))
    })?;

    let mut id_to_rel_path: HashMap<u64, String> = HashMap::new();
    let mut files = vec!["issue.md".to_string()];

    if !no_attachments {
        let attachments = service.fetch_issue_attachments(issue_key).await?;

        // 添付が無いときに空の attachments/ を残さない
        if !attachments.is_empty() {
            let downloaded = service
                .download_issue_attachments(
                    issue_key,
                    &attachments_dir,
                    &attachments,
                    AttachmentNaming::PrefixedWithId,
                )
                .await?;

            for file in downloaded {
                let rel_path = format!("attachments/{}", file.name);
                id_to_rel_path.insert(file.id, rel_path.clone());
                files.push(rel_path);
            }
            files.sort();
        }
    }

    let issue_md = render_issue_md(
        &issue,
        &comments,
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
        key: issue.issue_key,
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RENAME_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FAIL_RENAME_CALL: AtomicUsize = AtomicUsize::new(0);
    static FAIL_SECOND_RENAME_CALL: AtomicUsize = AtomicUsize::new(0);

    fn rename_with_failure(src: PathBuf, dest: PathBuf) -> RenameFuture {
        let call = RENAME_CALLS.fetch_add(1, Ordering::SeqCst) + 1;
        let fail_at = FAIL_RENAME_CALL.load(Ordering::SeqCst);
        let second_fail_at = FAIL_SECOND_RENAME_CALL.load(Ordering::SeqCst);
        Box::pin(async move {
            if call == fail_at || call == second_fail_at {
                return Err(io::Error::other("注入した rename 失敗"));
            }
            tokio::fs::rename(src, dest).await
        })
    }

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

    #[tokio::test]
    async fn replacement_failure_restores_backup_and_reports_keys() {
        let first = tempfile::tempdir().unwrap();
        let output_dir = first.path().join("export");
        let temp_path = first.path().join("temp");
        let backup_path = first.path().join("backup");
        tokio::fs::create_dir_all(output_dir.join("PROJ-1"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(temp_path.join("PROJ-1"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(&backup_path).await.unwrap();
        tokio::fs::write(output_dir.join("PROJ-1/issue.md"), "previous")
            .await
            .unwrap();
        tokio::fs::write(temp_path.join("PROJ-1/issue.md"), "current")
            .await
            .unwrap();

        let exports = vec![ExportedIssue {
            key: "PROJ-1".to_string(),
            dir: temp_path.join("PROJ-1"),
            files: vec!["issue.md".to_string()],
        }];
        RENAME_CALLS.store(0, Ordering::SeqCst);
        FAIL_RENAME_CALL.store(2, Ordering::SeqCst);
        FAIL_SECOND_RENAME_CALL.store(0, Ordering::SeqCst);

        let error = replace_exports(
            &output_dir,
            &temp_path,
            &backup_path,
            &exports,
            rename_with_failure,
        )
        .await
        .unwrap_err();

        let details = error.details.unwrap();
        assert_eq!(details["replacedIssueKeys"], serde_json::json!([]));
        assert_eq!(details["pendingIssueKeys"], serde_json::json!(["PROJ-1"]));
        assert_eq!(
            tokio::fs::read_to_string(output_dir.join("PROJ-1/issue.md"))
                .await
                .unwrap(),
            "previous"
        );

        let second = tempfile::tempdir().unwrap();
        let output_dir = second.path().join("export");
        let temp_path = second.path().join("temp");
        let backup_path = second.path().join("backup");
        tokio::fs::create_dir_all(&backup_path).await.unwrap();
        for key in ["PROJ-1", "PROJ-2"] {
            tokio::fs::create_dir_all(output_dir.join(key))
                .await
                .unwrap();
            tokio::fs::create_dir_all(temp_path.join(key))
                .await
                .unwrap();
            tokio::fs::write(output_dir.join(key).join("issue.md"), "previous")
                .await
                .unwrap();
            tokio::fs::write(temp_path.join(key).join("issue.md"), key)
                .await
                .unwrap();
        }
        let exports = ["PROJ-1", "PROJ-2"]
            .into_iter()
            .map(|key| ExportedIssue {
                key: key.to_string(),
                dir: temp_path.join(key),
                files: vec!["issue.md".to_string()],
            })
            .collect::<Vec<_>>();
        RENAME_CALLS.store(0, Ordering::SeqCst);
        // PROJ-1: 退避・配置、PROJ-2: 退避後の配置で失敗。
        FAIL_RENAME_CALL.store(4, Ordering::SeqCst);
        FAIL_SECOND_RENAME_CALL.store(0, Ordering::SeqCst);

        let error = replace_exports(
            &output_dir,
            &temp_path,
            &backup_path,
            &exports,
            rename_with_failure,
        )
        .await
        .unwrap_err();
        let details = error.details.unwrap();
        assert_eq!(details["replacedIssueKeys"], serde_json::json!(["PROJ-1"]));
        assert_eq!(details["pendingIssueKeys"], serde_json::json!(["PROJ-2"]));
        assert_eq!(
            tokio::fs::read_to_string(output_dir.join("PROJ-2/issue.md"))
                .await
                .unwrap(),
            "previous"
        );
        assert_eq!(
            tokio::fs::read_to_string(output_dir.join("PROJ-1/issue.md"))
                .await
                .unwrap(),
            "PROJ-1"
        );

        let third = tempfile::tempdir().unwrap();
        let output_dir = third.path().join("export");
        let temp_path = third.path().join("temp");
        tokio::fs::create_dir_all(output_dir.join("PROJ-1"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(temp_path.join("PROJ-1"))
            .await
            .unwrap();
        tokio::fs::write(output_dir.join("PROJ-1/issue.md"), "previous")
            .await
            .unwrap();
        tokio::fs::write(temp_path.join("PROJ-1/issue.md"), "current")
            .await
            .unwrap();
        let backup_dir = tempfile::tempdir_in(third.path()).unwrap();
        let exports = vec![ExportedIssue {
            key: "PROJ-1".to_string(),
            dir: temp_path.join("PROJ-1"),
            files: vec!["issue.md".to_string()],
        }];
        RENAME_CALLS.store(0, Ordering::SeqCst);
        FAIL_RENAME_CALL.store(2, Ordering::SeqCst);
        FAIL_SECOND_RENAME_CALL.store(3, Ordering::SeqCst);

        let error = replace_exports(
            &output_dir,
            &temp_path,
            backup_dir.path(),
            &exports,
            rename_with_failure,
        )
        .await
        .unwrap_err();
        let error = preserve_recovery_backup(error, backup_dir);
        let recovery_path = PathBuf::from(
            error.details.as_ref().unwrap()["recoveryPath"]
                .as_str()
                .unwrap(),
        );
        assert!(error.message.contains("旧スナップショット"));
        assert_eq!(
            tokio::fs::read_to_string(recovery_path.join("backup-0/issue.md"))
                .await
                .unwrap(),
            "previous"
        );
        std::fs::remove_dir_all(recovery_path).unwrap();
    }

    #[test]
    fn dedupe_keys_ignores_case_and_keeps_order() {
        let keys = vec![
            "PROJ-1".to_string(),
            "proj-1".to_string(),
            "PROJ-2".to_string(),
        ];
        assert_eq!(dedupe_keys(&keys), vec!["PROJ-1", "PROJ-2"]);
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
        };
        assert!(!should_include_comment(&comment, false));
        assert!(should_include_comment(&comment, true));
    }
}
