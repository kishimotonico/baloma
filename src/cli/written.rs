//! 書き込みのコマンドの結果の出力と、書き込んだあとの失敗(`already_written`)

use serde::Serialize;

use crate::error::{BalomaError, ErrorKind};
use crate::output::{Meta, Output, json};
use crate::service::{IssueKey, NotAppliedKind, ProjectKey, WriteFailure, WriteProblems};

/// コメント投稿後の添付漏れのヒントに付ける注記
const AFTER_COMMENT_NOTE: &str = "(コメントには後から添付できないため、課題への添付になります)";

/// 書き込んだもの
#[derive(Debug, Clone, Copy)]
pub(super) enum Written<'a> {
    IssueCreated {
        project: &'a ProjectKey,
        issue_key: Option<&'a IssueKey>,
    },
    IssueUpdated(&'a IssueKey),
    CommentAdded(&'a IssueKey),
    CommentEdited {
        issue_key: &'a IssueKey,
        comment_id: u64,
    },
    Attached(&'a IssueKey),
}

impl<'a> Written<'a> {
    fn done(self) -> String {
        match self {
            Self::IssueCreated {
                issue_key: Some(key),
                ..
            } => format!("{key} を作成しました"),
            Self::IssueCreated {
                issue_key: None, ..
            } => "課題を作成しました".to_string(),
            Self::IssueUpdated(key) => format!("{key} を更新しました"),
            Self::CommentAdded(key) => format!("{key} にコメントを投稿しました"),
            Self::CommentEdited {
                issue_key,
                comment_id,
            } => format!("{issue_key} のコメント {comment_id} を更新しました"),
            Self::Attached(key) => format!("{key} に添付しました"),
        }
    }

    fn issue_key(self) -> Option<&'a IssueKey> {
        match self {
            Self::IssueCreated { issue_key, .. } => issue_key,
            Self::IssueUpdated(key) | Self::CommentAdded(key) | Self::Attached(key) => Some(key),
            Self::CommentEdited { issue_key, .. } => Some(issue_key),
        }
    }

    /// 結果を確かめるコマンド
    fn check(self) -> String {
        match self {
            Self::IssueCreated { project, .. } => {
                format!("作成された課題を baloma issue list --project {project} で確かめてください")
            }
            Self::IssueUpdated(key) => format!("結果を baloma issue view {key} で確かめてください"),
            Self::CommentAdded(key) | Self::CommentEdited { issue_key: key, .. } => {
                format!("結果を baloma issue comment list {key} で確かめてください")
            }
            Self::Attached(key) => {
                format!("結果を baloma issue attach list {key} で確かめてください")
            }
        }
    }

    /// 応答を読めなかったときの `details` の項目
    fn keys(self) -> Vec<&'static str> {
        let mut keys = Vec::new();
        match self {
            Self::IssueCreated { .. } => keys.extend(json::ISSUE_SUMMARY_KEYS),
            Self::IssueUpdated(_) => {
                keys.extend(json::ISSUE_SUMMARY_KEYS);
                keys.extend(["changes", "comment"]);
            }
            Self::CommentAdded(_) | Self::CommentEdited { .. } => keys.extend(["id", "permalink"]),
            Self::Attached(_) => {}
        }
        keys.push("attachments");
        keys
    }
}

/// 問題がなければ `data` を出し、あれば `already_written` のエラーにする
pub(super) fn finish(
    output: &Output,
    meta: Meta,
    data: impl Serialize,
    problems: &WriteProblems,
    written: Written<'_>,
) -> Result<(), BalomaError> {
    if problems.is_empty() {
        return output.write_json(meta, data);
    }
    let details = json::written_details(&data, problems)?;
    Err(already_written(written, problems).with_details(details))
}

/// 書き込みの応答を読めなかったエラーに、書き込んだものと確かめ方を足す。ほかのエラーはそのまま
pub(super) fn unparsed(err: BalomaError, written: Written<'_>) -> BalomaError {
    if err.kind != ErrorKind::AlreadyWritten {
        return err;
    }
    let message = format!("{}が、{}", written.done(), err.message);
    let hint = format!("{RETRY_NOTE}。{}", written.check());
    let details = match written {
        Written::Attached(_) => serde_json::json!({"attachments": null, "notRegistered": []}),
        _ => json::unknown_written_details(&written.keys()),
    };
    err.with_message_and_hint(message, Some(hint))
        .with_details(details)
}

const RETRY_NOTE: &str = "同じコマンドは再実行しないでください";

fn already_written(written: Written<'_>, problems: &WriteProblems) -> BalomaError {
    let mut phrases = Vec::new();
    let mut hints = vec![RETRY_NOTE.to_string()];
    let key = written
        .issue_key()
        .map_or_else(|| "<課題キー>".to_string(), ToString::to_string);

    if !problems.not_applied.is_empty() {
        let fields: Vec<&str> = problems
            .not_applied
            .iter()
            .map(|item| item.field.as_str())
            .collect();
        phrases.push(format!(
            "指定した項目が反映されていません: {}",
            fields.join(", ")
        ));
        let has_comment = problems
            .not_applied
            .iter()
            .any(|item| item.kind == NotAppliedKind::CommentText);
        let has_issue = problems
            .not_applied
            .iter()
            .any(|item| item.kind != NotAppliedKind::CommentText);
        if has_issue {
            hints.push(format!(
                "反映されなかった項目は、スペースのプランで使えない項目でなければ baloma issue update {key} で指定し直してください"
            ));
        }
        if has_comment {
            hints.push("コメントの本文は baloma issue comment edit で直してください".to_string());
        }
    }

    if !problems.not_registered.is_empty() {
        phrases.push(format!(
            "添付ファイル {} 件が登録されませんでした: {}",
            problems.not_registered.len(),
            problems.not_registered.join(", ")
        ));
        let mut hint = format!(
            "未登録のファイルだけを `baloma issue attach add {key} <ファイル>` で添付し直してください"
        );
        if matches!(written, Written::CommentAdded(_)) {
            hint.push_str(AFTER_COMMENT_NOTE);
        }
        hints.push(hint);
    }

    for failure in &problems.failures {
        match failure {
            WriteFailure::ParentKey(err) => {
                phrases.push(format!(
                    "親課題のキーを取得できませんでした: {}",
                    err.message
                ));
                hints.push(format!(
                    "親課題は baloma issue view {key} で確かめてください"
                ));
            }
            WriteFailure::ChangeComment(err) => {
                phrases.push(format!(
                    "この更新の変更履歴を取得できませんでした: {}",
                    err.message
                ));
                hints.push(change_log_hint(&key));
            }
            WriteFailure::ChangeCommentNotFound => {
                phrases.push(
                    "この更新の変更履歴を持つコメントを特定できませんでした(更新時刻が一致するコメントがありません)"
                        .to_string(),
                );
                hints.push(change_log_hint(&key));
            }
            WriteFailure::Notify(err) => {
                phrases.push(format!("お知らせの追加に失敗しました: {}", err.message));
                let retry = match written {
                    Written::CommentEdited { comment_id, .. } => format!(
                        "--notify だけを指定して baloma issue comment edit {key} {comment_id} を実行し直してください"
                    ),
                    _ => "--notify だけを指定して comment edit を実行し直してください".to_string(),
                };
                if err.kind == ErrorKind::Forbidden {
                    hints.push(format!("お知らせを追加する権限がありません。{retry}"));
                } else {
                    hints.push(retry);
                }
            }
        }
    }
    hints.dedup();

    BalomaError::new(
        ErrorKind::AlreadyWritten,
        format!("{}が、{}", written.done(), phrases.join("。")),
        Some(hints.join("。")),
    )
}

fn change_log_hint(key: &str) -> String {
    format!("変わった項目は baloma issue comment list {key} --full で確かめてください")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::service::NotApplied;

    #[test]
    fn custom_field_named_content_gets_the_issue_hint() {
        let key = key();
        let problems = WriteProblems {
            not_applied: vec![NotApplied {
                kind: NotAppliedKind::CustomField,
                field: "content".to_string(),
                requested: json!("a"),
                actual: json!(null),
            }],
            ..WriteProblems::default()
        };
        let hint = already_written(Written::IssueUpdated(&key), &problems)
            .hint
            .unwrap();
        assert!(hint.contains("baloma issue update PROJ-1"));
        assert!(!hint.contains("comment edit"));
    }

    fn key() -> IssueKey {
        "PROJ-1".parse().unwrap()
    }

    #[test]
    fn problems_become_one_message_and_hint() {
        let key = key();
        let problems = WriteProblems {
            not_applied: vec![NotApplied {
                kind: NotAppliedKind::Issue,
                field: "startDate".to_string(),
                requested: json!("2026-08-01T00:00:00Z"),
                actual: json!(null),
            }],
            not_registered: vec!["a.png".to_string()],
            failures: vec![WriteFailure::ChangeCommentNotFound],
        };
        let err = already_written(Written::IssueUpdated(&key), &problems);
        assert_eq!(err.code(), "already_written");
        assert_eq!(
            err.message,
            "PROJ-1 を更新しましたが、指定した項目が反映されていません: startDate。添付ファイル 1 件が登録されませんでした: a.png。この更新の変更履歴を持つコメントを特定できませんでした(更新時刻が一致するコメントがありません)"
        );
        let hint = err.hint.unwrap();
        assert!(hint.starts_with("同じコマンドは再実行しないでください。"));
        assert!(hint.contains("baloma issue update PROJ-1"));
        assert!(hint.contains("`baloma issue attach add PROJ-1 <ファイル>`"));
        assert!(hint.contains("baloma issue comment list PROJ-1 --full"));
    }

    #[test]
    fn comment_attachment_hint_notes_the_issue_attachment() {
        let key = key();
        let problems = WriteProblems {
            not_registered: vec!["a.png".to_string()],
            ..WriteProblems::default()
        };
        let hint = already_written(Written::CommentAdded(&key), &problems)
            .hint
            .unwrap();
        assert!(hint.ends_with(AFTER_COMMENT_NOTE));
    }

    #[test]
    fn notify_failure_names_the_retry_command() {
        let key = key();
        let problems = WriteProblems {
            failures: vec![WriteFailure::Notify(BalomaError::new(
                ErrorKind::Forbidden,
                "権限がありません",
                None,
            ))],
            ..WriteProblems::default()
        };
        let err = already_written(
            Written::CommentEdited {
                issue_key: &key,
                comment_id: 45,
            },
            &problems,
        );
        assert!(
            err.message
                .starts_with("PROJ-1 のコメント 45 を更新しましたが、お知らせの追加に失敗しました")
        );
        assert!(err.hint.unwrap().ends_with(
            "お知らせを追加する権限がありません。--notify だけを指定して baloma issue comment edit PROJ-1 45 を実行し直してください"
        ));
    }

    #[test]
    fn unparsed_create_says_issue_was_created_with_null_details() {
        let project: ProjectKey = "PROJ".parse().unwrap();
        let err = BalomaError::new(
            ErrorKind::AlreadyWritten,
            "レスポンスの解析に失敗しました",
            None,
        );
        let err = unparsed(
            err,
            Written::IssueCreated {
                project: &project,
                issue_key: None,
            },
        );
        assert_eq!(
            err.message,
            "課題を作成しましたが、レスポンスの解析に失敗しました"
        );
        assert!(
            err.hint
                .unwrap()
                .ends_with("baloma issue list --project PROJ で確かめてください")
        );
        let details = err.details.unwrap();
        assert_eq!(details["issueKey"], json!(null));
        assert_eq!(details["attachments"], json!(null));
        assert_eq!(details["notApplied"], json!([]));
    }

    #[test]
    fn unparsed_leaves_other_errors() {
        let key = key();
        let err = BalomaError::network_error("切れました");
        let err = unparsed(err, Written::IssueUpdated(&key));
        assert_eq!(err.code(), "network_error");
        assert!(err.details.is_none());
    }
}
