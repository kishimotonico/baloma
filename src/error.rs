use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ApiSubError {
    pub code: String,
    pub message: String,
}

/// エラー種別。コード文字列と終了コードの対応は `spec` だけで定義する。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    InternalError,
    /// Backlog API の内部エラー(code 1)。コード文字列は InternalError と同じだが終了コードは 7。
    BacklogInternalError,
    ConfigMissing,
    ConfigInvalid,
    NetworkError,
    ProjectRequired,
    /// 複数のスペースで対象のプロジェクトが見つかり、対象スペースを決められない。
    SpaceAmbiguous,
    /// 使えるスペースが複数あり、対象スペースを決める手がかりがない。
    SpaceRequired,
    /// 指定されたスペースが使えるスペースにない。
    SpaceNotFound,
    NotFound,
    InvalidRequest,
    LicenceError,
    LicenceExpired,
    AccessDenied,
    Forbidden,
    /// 権限制御(config.md 参照)による拒否。Backlog API の 403(Forbidden)とは別の概念。
    PermissionDenied,
    SpaceOverCapacity,
    ResourceOverflow,
    TooLargeFile,
    AuthenticationError,
    MfaRequired,
    RateLimited,
    ApiError,
    /// 引数のパースに失敗したとき(未知のフラグ、必須引数の欠落など)。
    UsageError,
    FilterError,
    /// 端末からの人間の操作が必須のコマンドを、端末でない環境で実行したとき。
    TerminalRequired,
    /// 対話での編集を利用者が取りやめたとき(Esc、保存確認での No)。
    Cancelled,
    /// 対話が Ctrl-C で中断されたとき。
    Interrupted,
    /// パイプの読み手が先に閉じたとき。メッセージを出さず終了コード 0 で静かに終わる。
    BrokenPipe,
    /// 何かを書き込んだあとで失敗したとき。同じコマンドを再実行させない。
    AlreadyWritten,
}

impl ErrorKind {
    /// コード文字列と終了コード
    fn spec(self) -> (&'static str, i32) {
        match self {
            Self::InternalError => ("internal_error", 1),
            Self::BacklogInternalError => ("internal_error", 7),
            Self::ConfigMissing => ("config_missing", 3),
            Self::ConfigInvalid => ("config_invalid", 2),
            Self::NetworkError => ("network_error", 7),
            Self::ProjectRequired => ("project_required", 2),
            Self::SpaceAmbiguous => ("space_ambiguous", 2),
            Self::SpaceRequired => ("space_required", 2),
            Self::SpaceNotFound => ("space_not_found", 2),
            Self::NotFound => ("not_found", 4),
            Self::InvalidRequest => ("invalid_request", 2),
            Self::LicenceError => ("licence_error", 5),
            Self::LicenceExpired => ("licence_expired", 5),
            Self::AccessDenied => ("access_denied", 5),
            Self::Forbidden => ("forbidden", 5),
            Self::PermissionDenied => ("permission_denied", 5),
            Self::SpaceOverCapacity => ("space_over_capacity", 7),
            Self::ResourceOverflow => ("resource_overflow", 7),
            Self::TooLargeFile => ("too_large_file", 7),
            Self::AuthenticationError => ("authentication_error", 3),
            Self::MfaRequired => ("mfa_required", 3),
            Self::RateLimited => ("rate_limited", 6),
            Self::ApiError => ("api_error", 7),
            Self::UsageError => ("usage_error", 2),
            Self::FilterError => ("filter_error", 2),
            Self::TerminalRequired => ("terminal_required", 5),
            Self::Cancelled => ("cancelled", 1),
            Self::Interrupted => ("interrupted", 130),
            Self::BrokenPipe => ("broken_pipe", 0),
            Self::AlreadyWritten => ("already_written", 8),
        }
    }

    pub fn code(self) -> &'static str {
        self.spec().0
    }

    pub fn exit_code(self) -> i32 {
        self.spec().1
    }
}

/// 上位層(CLI など)が自分の語彙で案内を付け直すための、機械可読な理由。
/// `--json` には出さない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    IssueNotFound,
    AttachmentIdNotFound,
    /// 添付を含む書き込みに Backlog が内部エラーを返した
    AttachmentWriteFailed {
        host: String,
    },
    /// 保存先に同名のファイルがある
    FileAlreadyExists,
    /// 対応していない型のカスタム属性
    UnsupportedCustomField,
    /// 課題の更新で変更する属性がない
    NoIssueChanges,
    /// コメントの編集で本文も通知先もない
    NoCommentEdit,
    /// git 管理外でローカル設定を選んだ
    LocalLayerUnavailable,
    /// 権限を編集するスペースが1つもない
    NoEditableSpace,
    /// 複数のスペースで対象のプロジェクトが見つかった
    SpaceAmbiguous {
        hosts: Vec<String>,
    },
    /// 使えるスペースが複数あり、対象を決める手がかりがない
    SpaceRequired,
    /// 登録したスペースはあるが、すべて `usable_in` の外にある
    NoUsableSpaceHere,
    /// 指定されたスペースが使えるスペースにない
    SpaceNotFound,
    /// スペースの探索で、プロジェクト一覧を取得できなかった
    SpaceListFailed,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct BalomaError {
    pub kind: ErrorKind,
    pub message: String,
    pub hint: Option<String>,
    pub errors: Option<Vec<ApiSubError>>,
    /// エラー固有の構造化情報。`--json` の `error.details` にそのまま出す。
    /// テキスト出力には出さないので、人間が読む必要のある内容は message にも含める。
    /// Box で包むのは BalomaError を Result のエラー型として持ち回るときのサイズを抑えるため。
    pub details: Option<Box<serde_json::Value>>,
    pub reason: Option<Box<Reason>>,
}

impl BalomaError {
    pub fn new(kind: ErrorKind, message: impl Into<String>, hint: Option<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hint,
            errors: None,
            details: None,
            reason: None,
        }
    }

    pub fn code(&self) -> &'static str {
        self.kind.code()
    }

    pub fn exit_code(&self) -> i32 {
        self.kind.exit_code()
    }

    pub fn is_broken_pipe(&self) -> bool {
        self.kind == ErrorKind::BrokenPipe
    }

    pub fn reason(&self) -> Option<&Reason> {
        self.reason.as_deref()
    }

    pub fn with_message_and_hint(
        mut self,
        message: impl Into<String>,
        hint: Option<String>,
    ) -> Self {
        self.message = message.into();
        self.hint = hint;
        self
    }

    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(Box::new(details));
        self
    }

    pub fn with_reason(mut self, reason: Reason) -> Self {
        self.reason = Some(Box::new(reason));
        self
    }

    /// パイプの読み手が先に閉じたとき。出力・ログなしで終了コード 0。
    pub fn broken_pipe() -> Self {
        Self::new(ErrorKind::BrokenPipe, "", None)
    }

    pub fn config_invalid(message: impl Into<String>) -> Self {
        Self::config_invalid_with_hint(message, "設定ファイルと環境変数の値を確認してください")
    }

    pub fn config_invalid_with_hint(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new(ErrorKind::ConfigInvalid, message, Some(hint.into()))
    }

    pub fn network_error(message: impl Into<String>) -> Self {
        Self::new(
            ErrorKind::NetworkError,
            message,
            Some("ネットワーク接続とスペース URL を確認してください".to_string()),
        )
    }

    pub fn internal_error(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InternalError, message, None)
    }

    pub fn invalid_request(message: impl Into<String>, hint: Option<String>) -> Self {
        Self::new(ErrorKind::InvalidRequest, message, hint)
    }

    /// 引数のパース失敗(clap のエラー)を JSON エラーとして返すためのコンストラクタ。
    pub fn usage_error(message: impl Into<String>, hint: Option<String>) -> Self {
        Self::new(ErrorKind::UsageError, message, hint)
    }

    /// `--jq` の式の実行失敗。
    pub fn filter_error(message: impl Into<String>, hint: Option<String>) -> Self {
        Self::new(ErrorKind::FilterError, message, hint)
    }

    pub fn cancelled() -> Self {
        Self::new(
            ErrorKind::Cancelled,
            "キャンセルしました。何も変更していません",
            None,
        )
    }

    pub fn interrupted() -> Self {
        Self::new(
            ErrorKind::Interrupted,
            "中断しました。何も変更していません",
            None,
        )
    }

    pub fn file_read_error(path: &std::path::Path, cause: &std::io::Error) -> Self {
        Self::invalid_request(
            format!("ファイルを読み込めません: {} ({cause})", path.display()),
            Some("パスが正しいか、読み取り権限があるかを確認してください".to_string()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_have_codes_and_exit_codes() {
        let cases = [
            (ErrorKind::InternalError, "internal_error", 1),
            (ErrorKind::BacklogInternalError, "internal_error", 7),
            (ErrorKind::SpaceAmbiguous, "space_ambiguous", 2),
            (ErrorKind::SpaceRequired, "space_required", 2),
            (ErrorKind::SpaceNotFound, "space_not_found", 2),
            (ErrorKind::Cancelled, "cancelled", 1),
            (ErrorKind::Interrupted, "interrupted", 130),
            (ErrorKind::TerminalRequired, "terminal_required", 5),
            (ErrorKind::BrokenPipe, "broken_pipe", 0),
            (ErrorKind::AlreadyWritten, "already_written", 8),
        ];
        for (kind, code, exit_code) in cases {
            assert_eq!(kind.code(), code, "{kind:?}");
            assert_eq!(kind.exit_code(), exit_code, "{kind:?}");
        }
    }

    #[test]
    fn cancelled_says_nothing_changed() {
        assert_eq!(
            BalomaError::cancelled().message,
            "キャンセルしました。何も変更していません"
        );
    }
}
