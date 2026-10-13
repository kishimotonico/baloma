//! 下位層のエラーに、CLI のオプション名やコマンド行を使った案内を付け直す。

use crate::error::{BalomaError, ErrorKind, Reason};
use crate::service::AFTER_COMMENT_NOTE;

pub(super) fn with_cli_hint(err: BalomaError) -> BalomaError {
    let hint = match (err.reason(), err.kind) {
        (Some(reason), _) => Some(reason_hint(reason, err.kind)),
        (None, ErrorKind::ConfigMissing) => Some(
            "baloma auth login を実行するか、環境変数 BALOMA_SPACE_URL と BALOMA_API_KEY を設定してください"
                .to_string(),
        ),
        (None, ErrorKind::ProjectRequired) => Some(
            "--project を指定するか、設定の default_project を設定してください".to_string(),
        ),
        (None, ErrorKind::AuthenticationError) => Some(
            "API キーが正しいか確認してください。baloma auth login で再設定できます".to_string(),
        ),
        (None, _) => None,
    };
    match hint {
        Some(hint) => BalomaError {
            hint: Some(hint),
            ..err
        },
        None => err,
    }
}

fn reason_hint(reason: &Reason, kind: ErrorKind) -> String {
    match reason {
        Reason::IssueNotFound => {
            "課題キーを確認するか、baloma issue list で一覧を確認してください".to_string()
        }
        Reason::AttachmentIdNotFound => {
            "baloma issue attach list で添付ファイルの ID を確認してください".to_string()
        }
        Reason::FileAlreadyExists => {
            "-o で別のディレクトリを指定するか、既存のファイルを移動・削除してください".to_string()
        }
        Reason::UnsupportedCustomField => {
            "この属性の更新は baloma api コマンドを使ってください".to_string()
        }
        Reason::NoIssueChanges => {
            "--summary、--status、--field など、更新したい属性を1つ以上指定してください".to_string()
        }
        Reason::NoCommentEdit => {
            "--body、--body-file、--notify のいずれかを指定してください".to_string()
        }
        Reason::CommentNotifyFailed => {
            let retry = "--notify だけを指定して comment edit を再実行してください";
            if kind == ErrorKind::Forbidden {
                format!("お知らせを追加する権限がありません。{retry}")
            } else {
                retry.to_string()
            }
        }
        Reason::AttachmentNotRegistered {
            issue_key,
            after_comment,
        } => {
            let mut hint = format!(
                "元のコマンドは再実行せず、未登録のファイルだけを `baloma issue attach add {issue_key} <ファイル>` で添付し直してください"
            );
            if *after_comment {
                hint.push_str(AFTER_COMMENT_NOTE);
            }
            hint
        }
        Reason::LocalLayerUnavailable => {
            "git リポジトリの中で実行するか、--global でグローバル設定を編集してください"
                .to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint_of(err: BalomaError) -> String {
        with_cli_hint(err).hint.unwrap()
    }

    #[test]
    fn kind_specific_hints_name_cli_commands() {
        assert!(hint_of(crate::config::credentials_missing()).starts_with("baloma auth login"));
        let project_required =
            BalomaError::new(ErrorKind::ProjectRequired, "", Some("x".to_string()));
        assert!(hint_of(project_required).starts_with("--project を指定するか"));
        let auth = BalomaError::new(ErrorKind::AuthenticationError, "", None);
        assert!(hint_of(auth).ends_with("baloma auth login で再設定できます"));
    }

    #[test]
    fn keeps_message_kind_and_details() {
        let err = BalomaError::invalid_request("msg", Some("neutral".to_string()))
            .with_details(serde_json::json!({"a": 1}))
            .with_reason(Reason::NoIssueChanges);
        let err = with_cli_hint(err);
        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert_eq!(err.message, "msg");
        assert!(err.details.is_some());
        assert_eq!(
            err.hint.as_deref(),
            Some("--summary、--status、--field など、更新したい属性を1つ以上指定してください")
        );
    }

    #[test]
    fn leaves_other_errors_untouched() {
        let err = BalomaError::invalid_request("msg", Some("neutral".to_string()));
        assert_eq!(hint_of(err), "neutral");
    }

    #[test]
    fn attachment_not_registered_names_attach_add_command() {
        let err = BalomaError::invalid_request("msg", None).with_reason(
            Reason::AttachmentNotRegistered {
                issue_key: "PROJ-1".to_string(),
                after_comment: true,
            },
        );
        let hint = hint_of(err);
        assert!(hint.contains("再実行せず"));
        assert!(hint.contains("`baloma issue attach add PROJ-1 <ファイル>`"));
        assert!(hint.ends_with("(コメントには後から添付できないため、課題への添付になります)"));
    }

    #[test]
    fn comment_notify_failure_keeps_permission_note() {
        let err = BalomaError::new(ErrorKind::Forbidden, "msg", None)
            .with_reason(Reason::CommentNotifyFailed);
        assert_eq!(
            hint_of(err),
            "お知らせを追加する権限がありません。--notify だけを指定して comment edit を再実行してください"
        );
    }
}
