//! 下位層のエラーに、CLI のオプション名やコマンド行を使った案内を付け直す。

use crate::error::{BalomaError, ErrorKind, Reason};
use crate::service::AFTER_COMMENT_NOTE;

pub(super) fn with_cli_hint(err: BalomaError) -> BalomaError {
    let hint = match err.reason() {
        Some(reason) => Some(reason_hint(reason, &err)),
        None => kind_hint(err.kind),
    };
    match hint {
        Some(hint) => BalomaError {
            hint: Some(hint),
            ..err
        },
        None => err,
    }
}

fn kind_hint(kind: ErrorKind) -> Option<String> {
    match kind {
        ErrorKind::ConfigMissing => Some(
            "baloma auth login でスペースを登録してください。環境変数 BALOMA_SPACE_URL と BALOMA_API_KEY を設定している間は、そのスペースだけを使います"
                .to_string(),
        ),
        ErrorKind::ProjectRequired => Some(
            "--project を指定するか、設定の default_project を設定してください".to_string(),
        ),
        ErrorKind::AuthenticationError => Some(
            "API キーが正しいか確認してください。baloma auth login で再設定できます".to_string(),
        ),
        _ => None,
    }
}

/// 一覧を取得できなかった元のエラーの案内に、`--space` でスペースを指定する手を添える。
fn space_list_failed_hint(err: &BalomaError) -> String {
    let cause = kind_hint(err.kind).or_else(|| err.hint.clone());
    let note = "--space <ホスト> でスペースを指定すると、プロジェクト一覧を取得せずに実行できます";
    match cause {
        Some(cause) => format!("{cause}。{note}"),
        None => note.to_string(),
    }
}

fn reason_hint(reason: &Reason, err: &BalomaError) -> String {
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
            if err.kind == ErrorKind::Forbidden {
                format!("お知らせを追加する権限がありません。{retry}")
            } else {
                retry.to_string()
            }
        }
        Reason::ParentKeyUnresolved { issue_key } => format!(
            "更新は再実行せず、baloma issue view {issue_key} で結果を確認してください"
        ),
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
        Reason::NoEditableSpace => {
            "baloma auth login でスペースを登録するか、--space でスペースを指定してください"
                .to_string()
        }
        Reason::SpaceAmbiguous { hosts } => {
            let options: Vec<String> = hosts.iter().map(|host| format!("--space {host}")).collect();
            format!(
                "{} を付けて対象のスペースを指定してください",
                options.join(" か ")
            )
        }
        Reason::SpaceRequired => {
            "--space <ホスト> を付けて対象のスペースを指定してください".to_string()
        }
        Reason::NoUsableSpaceHere => {
            "baloma auth status で使える場所を確認してください".to_string()
        }
        Reason::SpaceNotFound => {
            "--space には使えるスペースのホストを指定してください。baloma auth status で確認できます"
                .to_string()
        }
        Reason::SpaceListFailed => space_list_failed_hint(err),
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
    fn space_errors_point_to_the_space_option() {
        let err = BalomaError::new(ErrorKind::SpaceRequired, "msg", Some("neutral".to_string()))
            .with_reason(Reason::SpaceRequired);
        assert_eq!(
            hint_of(err),
            "--space <ホスト> を付けて対象のスペースを指定してください"
        );
        let err = BalomaError::new(ErrorKind::SpaceAmbiguous, "msg", None).with_reason(
            Reason::SpaceAmbiguous {
                hosts: vec![
                    "acme.backlog.jp".to_string(),
                    "myco.backlog.com".to_string(),
                ],
            },
        );
        assert_eq!(
            hint_of(err),
            "--space acme.backlog.jp か --space myco.backlog.com を付けて対象のスペースを指定してください"
        );
        let err = BalomaError::new(ErrorKind::SpaceNotFound, "msg", None)
            .with_reason(Reason::SpaceNotFound);
        assert!(hint_of(err).starts_with("--space には使えるスペースのホストを指定してください"));
    }

    #[test]
    fn space_list_failure_keeps_the_cause_hint_and_adds_the_space_option() {
        let failed = |kind, hint: Option<&str>| {
            BalomaError::new(kind, "msg", hint.map(str::to_string))
                .with_reason(Reason::SpaceListFailed)
        };
        assert_eq!(
            hint_of(failed(
                ErrorKind::NetworkError,
                Some("通信を確認してください")
            )),
            "通信を確認してください。--space <ホスト> でスペースを指定すると、プロジェクト一覧を取得せずに実行できます"
        );
        assert!(
            hint_of(failed(ErrorKind::AuthenticationError, None)).starts_with(
                "API キーが正しいか確認してください。baloma auth login で再設定できます。--space"
            )
        );
        assert!(hint_of(failed(ErrorKind::ApiError, None)).starts_with("--space <ホスト>"));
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
