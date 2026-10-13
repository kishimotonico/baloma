use serde::Serialize;

use crate::permission::Permission;

#[derive(Debug, Clone, Serialize)]
pub struct ApiSubError {
    pub code: String,
    pub message: String,
}

/// エラー種別。コード文字列と終了コードの対応はここだけで定義する。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    InternalError,
    /// Backlog API の内部エラー(code 1)。コード文字列は InternalError と同じだが終了コードは 7。
    BacklogInternalError,
    ConfigMissing,
    ConfigInvalid,
    NetworkError,
    ProjectRequired,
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
    /// 端末からの人間の操作が必須のコマンドを、端末でない環境で実行したとき。
    TerminalRequired,
    /// 対話での編集を利用者が取りやめたとき(Esc、保存確認での No)。
    Cancelled,
    /// 対話が Ctrl-C で中断されたとき。
    Interrupted,
    /// パイプの読み手が先に閉じたとき。メッセージを出さず終了コード 0 で静かに終わる。
    BrokenPipe,
}

impl ErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::InternalError | Self::BacklogInternalError => "internal_error",
            Self::ConfigMissing => "config_missing",
            Self::ConfigInvalid => "config_invalid",
            Self::NetworkError => "network_error",
            Self::ProjectRequired => "project_required",
            Self::NotFound => "not_found",
            Self::InvalidRequest => "invalid_request",
            Self::LicenceError => "licence_error",
            Self::LicenceExpired => "licence_expired",
            Self::AccessDenied => "access_denied",
            Self::Forbidden => "forbidden",
            Self::PermissionDenied => "permission_denied",
            Self::SpaceOverCapacity => "space_over_capacity",
            Self::ResourceOverflow => "resource_overflow",
            Self::TooLargeFile => "too_large_file",
            Self::AuthenticationError => "authentication_error",
            Self::MfaRequired => "mfa_required",
            Self::RateLimited => "rate_limited",
            Self::ApiError => "api_error",
            Self::UsageError => "usage_error",
            Self::TerminalRequired => "terminal_required",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::BrokenPipe => "broken_pipe",
        }
    }

    pub fn exit_code(self) -> i32 {
        match self {
            Self::InternalError | Self::Cancelled => 1,
            Self::Interrupted => 130,
            Self::BacklogInternalError => 7,
            Self::ConfigMissing | Self::AuthenticationError | Self::MfaRequired => 3,
            Self::ConfigInvalid
            | Self::ProjectRequired
            | Self::InvalidRequest
            | Self::UsageError => 2,
            Self::NotFound => 4,
            Self::LicenceError
            | Self::LicenceExpired
            | Self::AccessDenied
            | Self::Forbidden
            | Self::PermissionDenied
            | Self::TerminalRequired => 5,
            Self::RateLimited => 6,
            Self::NetworkError
            | Self::SpaceOverCapacity
            | Self::ResourceOverflow
            | Self::TooLargeFile
            | Self::ApiError => 7,
            Self::BrokenPipe => 0,
        }
    }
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
}

const MAX_HINT_CANDIDATES: usize = 20;

/// 添付の登録確認に失敗した時点で、成功済みの操作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentOperation {
    IssueCreated,
    IssueUpdated,
    CommentAdded,
    AttachAdded,
}

impl BalomaError {
    pub fn new(kind: ErrorKind, message: impl Into<String>, hint: Option<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hint,
            errors: None,
            details: None,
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

    /// パイプの読み手が先に閉じたとき。出力・ログなしで終了コード 0。
    pub fn broken_pipe() -> Self {
        Self::new(ErrorKind::BrokenPipe, "", None)
    }

    /// 複数課題のエクスポートで、一部だけ出力先へ置換した状態で失敗したときのエラー。
    /// 置換済みと未置換の内訳は message にも含める(テキスト出力では details を出さないため)。
    pub fn export_replace_failed(
        message: impl Into<String>,
        replaced_keys: &[String],
        pending_keys: &[String],
    ) -> Self {
        let message = format!(
            "{}(置換済み: {}、未置換: {})",
            message.into(),
            format_key_list(replaced_keys),
            format_key_list(pending_keys),
        );
        Self::new(
            ErrorKind::InternalError,
            message,
            Some(
                "未置換の課題を再エクスポートし、置換済みの課題が意図どおりか確認してください"
                    .to_string(),
            ),
        )
        .with_details(serde_json::json!({
            "replacedIssueKeys": replaced_keys,
            "pendingIssueKeys": pending_keys,
        }))
    }

    /// 出力先へ置換する前に失敗したときのエラー。原因のエラーに「置換済みは無い」ことを補う。
    pub fn export_fetch_failed(issue_keys: &[String], mut cause: BalomaError) -> Self {
        cause.message = format!(
            "エクスポートに失敗しました(出力先はまだ置き換えていません): {}",
            cause.message
        );
        cause.details = Some(Box::new(serde_json::json!({
            "replacedIssueKeys": [],
            "pendingIssueKeys": issue_keys,
        })));
        cause
    }

    pub fn config_missing() -> Self {
        Self::new(
            ErrorKind::ConfigMissing,
            "スペース URL または API キーが未設定です",
            Some(
                "baloma auth login を実行するか、環境変数 BALOMA_SPACE_URL と BALOMA_API_KEY を設定してください"
                    .to_string(),
            ),
        )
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

    pub fn project_required() -> Self {
        Self::new(
            ErrorKind::ProjectRequired,
            "プロジェクトが指定されていません",
            Some("--project を指定するか、設定の default_project を設定してください".to_string()),
        )
    }

    /// 対象プロジェクトへの権限が足りないときのエラー。エージェントに設定ファイルの
    /// 書き換えを誘わないよう、hint に設定ファイルのパスは出さない(config.md 参照)。
    pub fn permission_denied_project(project_key: &str, missing: &[Permission]) -> Self {
        let list = format_permission_list(missing);
        Self::new(
            ErrorKind::PermissionDenied,
            format!("{project_key} では {list} が許可されていません"),
            Some("必要なら利用者に許可を依頼してください".to_string()),
        )
    }

    /// api の権限が足りないときのエラー。
    pub fn permission_denied_api(missing: &[Permission]) -> Self {
        let list = format_permission_list(missing);
        Self::new(
            ErrorKind::PermissionDenied,
            format!("{list} が許可されていません"),
            Some("必要なら利用者に許可を依頼してください".to_string()),
        )
    }

    /// `permission edit` を端末以外で実行したときのエラー。エージェントに設定ファイルの
    /// 書き換えを誘わないよう、hint に設定ファイルのパスや書き換え方は出さない。
    pub fn terminal_required() -> Self {
        Self::new(
            ErrorKind::TerminalRequired,
            "permission edit は端末から人間のユーザーが実行するコマンドです",
            Some("権限を変えたい場合は利用者に依頼してください".to_string()),
        )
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

    pub fn resolver_not_found(kind: ResolverKind, name: &str, candidates: &[String]) -> Self {
        let message = format!("{}が見つかりません: {name}", kind.label());
        Self::new(
            ErrorKind::NotFound,
            message,
            kind.not_found_hint(candidates),
        )
    }

    pub fn resolver_ambiguous(kind: ResolverKind, name: &str, candidates: &[String]) -> Self {
        let message = format!("{}が複数一致しました: {name}", kind.label());
        Self::new(
            ErrorKind::NotFound,
            message,
            kind.ambiguous_hint(candidates),
        )
    }

    pub fn attachment_not_found_by_name(name: &str, candidates: &[String]) -> Self {
        let message = format!("添付ファイルが見つかりません: {name}");
        let hint = if candidates.is_empty() {
            None
        } else {
            Some(format!(
                "この課題の添付ファイル: {}",
                format_candidates_list(candidates)
            ))
        };
        Self::new(ErrorKind::NotFound, message, hint)
    }

    pub fn attachment_ambiguous_by_name(name: &str, ids: &[u64]) -> Self {
        let message = format!("添付ファイルが複数一致しました: {name}");
        let hint = if ids.is_empty() {
            None
        } else {
            let list = ids
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!("該当する ID: {list}"))
        };
        Self::new(ErrorKind::NotFound, message, hint)
    }

    pub fn attachment_not_found_by_id(id: u64) -> Self {
        Self::new(
            ErrorKind::NotFound,
            format!("添付ファイルが見つかりません (ID: {id})"),
            Some("baloma issue attach list で添付ファイルの ID を確認してください".to_string()),
        )
    }

    pub fn file_already_exists(path: &std::path::Path) -> Self {
        Self::new(
            ErrorKind::InvalidRequest,
            format!("ファイルが既に存在します: {}", path.display()),
            Some(
                "-o で別のディレクトリを指定するか、既存のファイルを移動・削除してください"
                    .to_string(),
            ),
        )
    }

    pub fn invalid_request(message: impl Into<String>, hint: Option<String>) -> Self {
        Self::new(ErrorKind::InvalidRequest, message, hint)
    }

    /// 引数のパース失敗(clap のエラー)を JSON エラーとして返すためのコンストラクタ。
    pub fn usage_error(message: impl Into<String>, hint: Option<String>) -> Self {
        Self::new(ErrorKind::UsageError, message, hint)
    }

    pub fn body_file_read_error(path: &std::path::Path, cause: &std::io::Error) -> Self {
        Self::invalid_request(
            format!("ファイルを読み込めません: {} ({cause})", path.display()),
            Some("パスが正しいか、読み取り権限があるかを確認してください".to_string()),
        )
    }

    pub fn field_format_error() -> Self {
        Self::invalid_request(
            "カスタム属性の書式が不正です",
            Some(r#"--field "名前=値" の形式で指定してください"#.to_string()),
        )
    }

    pub fn custom_field_multiple_values(field_name: &str) -> Self {
        Self::invalid_request(
            format!("カスタム属性「{field_name}」は複数の値を持てません"),
            None,
        )
    }

    pub fn custom_field_invalid_numeric(field_name: &str, value: &str) -> Self {
        Self::invalid_request(
            format!("カスタム属性「{field_name}」の値が数値ではありません: {value}"),
            Some("整数または小数(例: 42、42.5)で指定してください".to_string()),
        )
    }

    pub fn custom_field_invalid_date(field_name: &str, value: &str) -> Self {
        Self::invalid_request(
            format!("カスタム属性「{field_name}」の日付の書式が不正です: {value}"),
            Some("yyyy-MM-dd 形式で指定してください(例: 2026-09-30)".to_string()),
        )
    }

    pub fn custom_field_unsupported_type(field_name: &str, type_id: u64) -> Self {
        Self::invalid_request(
            format!("カスタム属性「{field_name}」の型に対応していません (typeId: {type_id})"),
            Some("この属性の更新は baloma api コマンドを使ってください".to_string()),
        )
    }

    pub fn no_changes_specified() -> Self {
        Self::invalid_request(
            "変更する属性が指定されていません",
            Some(
                "--summary、--status、--field など、更新したい属性を1つ以上指定してください"
                    .to_string(),
            ),
        )
    }

    pub fn file_empty(path: &std::path::Path) -> Self {
        Self::invalid_request(
            format!("空のファイルは添付できません: {}", path.display()),
            None,
        )
    }

    pub fn file_too_large(path: &std::path::Path, size: u64) -> Self {
        Self::invalid_request(
            format!(
                "ファイルサイズが上限(50MiB)を超えています: {} ({} バイト)",
                path.display(),
                size
            ),
            Some("ファイルを分割するか圧縮してから再実行してください".to_string()),
        )
    }

    /// 添付の登録が確認できなかったとき、成功済みの操作と未登録のファイルを伝える
    pub fn attachment_not_registered(
        done: AttachmentOperation,
        issue_key: impl std::fmt::Display,
        missing: &[String],
    ) -> Self {
        let count = missing.len();
        let names = missing.join(", ");
        let message = match done {
            AttachmentOperation::IssueCreated => {
                format!(
                    "課題 {issue_key} は作成しましたが、添付ファイル {count} 件が登録されませんでした: {names}"
                )
            }
            AttachmentOperation::IssueUpdated => {
                format!(
                    "課題 {issue_key} は更新しましたが、添付ファイル {count} 件が登録されませんでした: {names}"
                )
            }
            AttachmentOperation::CommentAdded => {
                format!(
                    "課題 {issue_key} へのコメントは投稿しましたが、添付ファイル {count} 件が登録されませんでした: {names}"
                )
            }
            AttachmentOperation::AttachAdded => {
                format!("添付ファイル {count} 件が課題 {issue_key} に登録されませんでした: {names}")
            }
        };
        let mut hint = format!(
            "元のコマンドは再実行せず、未登録のファイルだけを `baloma issue attach add {issue_key} <ファイル>` で添付し直してください"
        );
        if done == AttachmentOperation::CommentAdded {
            hint.push_str("(コメントには後から添付できないため、課題への添付になります)");
        }
        Self::invalid_request(message, Some(hint))
    }

    pub fn from_api_response(status: u16, body: &str) -> Self {
        if let Ok(parsed) = serde_json::from_str::<BacklogErrorResponse>(body)
            && !parsed.errors.is_empty()
        {
            return map_backlog_errors(&parsed.errors);
        }

        map_http_status(status, body)
    }
}

fn format_key_list(keys: &[String]) -> String {
    if keys.is_empty() {
        "なし".to_string()
    } else {
        keys.join(", ")
    }
}

fn format_permission_list(permissions: &[Permission]) -> String {
    permissions
        .iter()
        .map(Permission::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_candidates_list(candidates: &[String]) -> String {
    if candidates.is_empty() {
        return String::new();
    }

    let (shown, rest) = if candidates.len() > MAX_HINT_CANDIDATES {
        (
            &candidates[..MAX_HINT_CANDIDATES],
            candidates.len() - MAX_HINT_CANDIDATES,
        )
    } else {
        (candidates, 0)
    };

    let mut text = shown.join(", ");
    if rest > 0 {
        text.push_str(&format!("、ほか {rest} 件"));
    }
    text
}

/// 名前解決の対象。ヒントの組み立てを文字列比較に頼ると、
/// 表記を書き間違えたときにヒントが黙って消えるため型で区別する。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolverKind {
    Project,
    Status,
    Assignee,
    NotifyTarget,
    IssueType,
    Priority,
    Resolution,
    CustomField,
    CustomFieldItem,
    Category,
    Milestone,
    Version,
}

impl ResolverKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Project => "プロジェクト",
            Self::Status => "状態",
            Self::Assignee => "担当者",
            Self::NotifyTarget => "通知先",
            Self::IssueType => "種別",
            Self::Priority => "優先度",
            Self::Resolution => "完了理由",
            Self::CustomField => "カスタム属性",
            Self::CustomFieldItem => "カスタム属性の項目",
            Self::Category => "カテゴリー",
            Self::Milestone => "マイルストーン",
            Self::Version => "発生バージョン",
        }
    }

    fn not_found_hint(self, candidates: &[String]) -> Option<String> {
        if candidates.is_empty() {
            return match self {
                Self::Project => Some(
                    "プロジェクトキーが正しいか、そのプロジェクトに参加しているかを確認してください"
                        .to_string(),
                ),
                _ => None,
            };
        }

        match self {
            Self::Project => Some(
                "プロジェクトキーが正しいか、そのプロジェクトに参加しているかを確認してください"
                    .to_string(),
            ),
            Self::Priority => Some(format!("優先度: {}", format_candidates_list(candidates))),
            Self::Resolution => Some(format!("完了理由: {}", format_candidates_list(candidates))),
            Self::CustomFieldItem => Some(format!(
                "この属性で指定できる値: {}",
                format_candidates_list(candidates)
            )),
            Self::IssueType
            | Self::Status
            | Self::Assignee
            | Self::NotifyTarget
            | Self::CustomField
            | Self::Category
            | Self::Milestone
            | Self::Version => Some(format!(
                "このプロジェクトの{}: {}",
                self.label(),
                format_candidates_list(candidates)
            )),
        }
    }

    fn ambiguous_hint(self, candidates: &[String]) -> Option<String> {
        if candidates.is_empty() {
            return None;
        }

        let list = format_candidates_list(candidates);
        match self {
            Self::Assignee | Self::NotifyTarget => {
                Some(format!("ログイン ID で指定すると一意に決まります: {list}"))
            }
            _ => Some(format!("候補: {list}")),
        }
    }
}

#[derive(Debug, serde::Deserialize)]
struct BacklogErrorResponse {
    #[serde(default)]
    errors: Vec<BacklogApiError>,
}

#[derive(Debug, serde::Deserialize)]
struct BacklogApiError {
    message: String,
    code: i32,
}

struct MappedBacklogError {
    kind: ErrorKind,
    message: &'static str,
    hint: Option<&'static str>,
}

fn map_backlog_code(code: i32) -> MappedBacklogError {
    match code {
        1 => MappedBacklogError {
            kind: ErrorKind::BacklogInternalError,
            message: "Backlog 側で内部エラーが発生しました",
            hint: Some(
                "時間をおいて再実行してください。繰り返す場合は Backlog のサポートに問い合わせてください",
            ),
        },
        2 => MappedBacklogError {
            kind: ErrorKind::LicenceError,
            message: "ご利用のプランでは実行できない操作です",
            hint: Some("プランのアップグレードが必要か、スペース管理者に確認してください"),
        },
        3 => MappedBacklogError {
            kind: ErrorKind::LicenceExpired,
            message: "ライセンスの有効期限が切れています",
            hint: Some("スペース管理者にライセンスの更新を依頼してください"),
        },
        4 => MappedBacklogError {
            kind: ErrorKind::AccessDenied,
            message: "アクセスが拒否されました",
            hint: Some("IP アドレス制限などのアクセス制限を確認してください"),
        },
        5 => MappedBacklogError {
            kind: ErrorKind::Forbidden,
            message: "この操作を実行する権限がありません",
            hint: Some("操作に必要な権限があるか確認してください"),
        },
        6 => MappedBacklogError {
            kind: ErrorKind::NotFound,
            message: "対象が見つかりません",
            hint: Some("指定したリソースが存在するか確認してください"),
        },
        7 => MappedBacklogError {
            kind: ErrorKind::InvalidRequest,
            message: "リクエストの内容が不正です",
            hint: Some("リクエストパラメータを確認してください"),
        },
        8 => MappedBacklogError {
            kind: ErrorKind::SpaceOverCapacity,
            message: "スペースの容量制限を超えています",
            hint: Some(
                "不要な添付ファイルを削除するか、スペース管理者に容量の拡張を依頼してください",
            ),
        },
        9 => MappedBacklogError {
            kind: ErrorKind::ResourceOverflow,
            message: "作成できる上限を超えています",
            hint: Some("不要なリソースを削除してから再実行してください"),
        },
        10 => MappedBacklogError {
            kind: ErrorKind::TooLargeFile,
            message: "ファイルサイズの上限を超えています",
            hint: Some("ファイルを分割するか圧縮してから再実行してください"),
        },
        11 => MappedBacklogError {
            kind: ErrorKind::AuthenticationError,
            message: "認証に失敗しました",
            hint: Some("API キーが正しいか確認してください。baloma auth login で再設定できます"),
        },
        12 => MappedBacklogError {
            kind: ErrorKind::MfaRequired,
            message: "2 段階認証が必要です",
            hint: Some("2 段階認証を有効にしてください"),
        },
        13 => MappedBacklogError {
            kind: ErrorKind::RateLimited,
            message: "レート制限に達しました",
            hint: Some("しばらく待ってから再実行してください"),
        },
        _ => MappedBacklogError {
            kind: ErrorKind::ApiError,
            message: "API エラーが発生しました",
            hint: None,
        },
    }
}

fn map_backlog_errors(errors: &[BacklogApiError]) -> BalomaError {
    let primary = &errors[0];
    let mapped = map_backlog_code(primary.code);

    let sub_errors: Vec<ApiSubError> = errors
        .iter()
        .map(|e| ApiSubError {
            code: map_backlog_code(e.code).kind.code().to_string(),
            message: e.message.clone(),
        })
        .collect();

    BalomaError {
        kind: mapped.kind,
        message: mapped.message.to_string(),
        hint: mapped.hint.map(str::to_string),
        errors: Some(sub_errors),
        details: None,
    }
}

const BODY_SUMMARY_MAX_CHARS: usize = 200;

fn summarize_body(body: &str) -> Option<String> {
    let flattened = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if flattened.is_empty() {
        return None;
    }
    if flattened.chars().count() <= BODY_SUMMARY_MAX_CHARS {
        return Some(flattened);
    }
    let truncated: String = flattened.chars().take(BODY_SUMMARY_MAX_CHARS).collect();
    Some(format!("{truncated}…"))
}

fn map_http_status(status: u16, body: &str) -> BalomaError {
    let (kind, message, hint): (ErrorKind, String, Option<&str>) = match status {
        401 => (
            ErrorKind::AuthenticationError,
            "認証に失敗しました".to_string(),
            Some("API キーが正しいか確認してください。baloma auth login で再設定できます"),
        ),
        403 => (
            ErrorKind::Forbidden,
            "この操作を実行する権限がありません".to_string(),
            Some("操作に必要な権限があるか確認してください"),
        ),
        404 => (
            ErrorKind::NotFound,
            "対象が見つかりません".to_string(),
            Some("指定したリソースが存在するか確認してください"),
        ),
        429 => (
            ErrorKind::RateLimited,
            "レート制限に達しました".to_string(),
            Some("しばらく待ってから再実行してください"),
        ),
        _ => (
            ErrorKind::ApiError,
            format!("API エラーが発生しました (HTTP {status})"),
            None,
        ),
    };

    let errors = summarize_body(body).map(|summary| {
        vec![ApiSubError {
            code: "raw_response".to_string(),
            message: summary,
        }]
    });

    BalomaError {
        kind,
        message,
        hint: hint.map(str::to_string),
        errors,
        details: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_backlog_error_codes_to_japanese_messages() {
        let cases = [
            (
                1,
                ErrorKind::BacklogInternalError,
                "internal_error",
                "Backlog 側で内部エラーが発生しました",
                7,
            ),
            (
                2,
                ErrorKind::LicenceError,
                "licence_error",
                "ご利用のプランでは実行できない操作です",
                5,
            ),
            (
                3,
                ErrorKind::LicenceExpired,
                "licence_expired",
                "ライセンスの有効期限が切れています",
                5,
            ),
            (
                4,
                ErrorKind::AccessDenied,
                "access_denied",
                "アクセスが拒否されました",
                5,
            ),
            (
                5,
                ErrorKind::Forbidden,
                "forbidden",
                "この操作を実行する権限がありません",
                5,
            ),
            (
                6,
                ErrorKind::NotFound,
                "not_found",
                "対象が見つかりません",
                4,
            ),
            (
                7,
                ErrorKind::InvalidRequest,
                "invalid_request",
                "リクエストの内容が不正です",
                2,
            ),
            (
                8,
                ErrorKind::SpaceOverCapacity,
                "space_over_capacity",
                "スペースの容量制限を超えています",
                7,
            ),
            (
                9,
                ErrorKind::ResourceOverflow,
                "resource_overflow",
                "作成できる上限を超えています",
                7,
            ),
            (
                10,
                ErrorKind::TooLargeFile,
                "too_large_file",
                "ファイルサイズの上限を超えています",
                7,
            ),
            (
                11,
                ErrorKind::AuthenticationError,
                "authentication_error",
                "認証に失敗しました",
                3,
            ),
            (
                12,
                ErrorKind::MfaRequired,
                "mfa_required",
                "2 段階認証が必要です",
                3,
            ),
            (
                13,
                ErrorKind::RateLimited,
                "rate_limited",
                "レート制限に達しました",
                6,
            ),
        ];

        for (api_code, expected_kind, expected_code, expected_message, expected_exit) in cases {
            let body = format!(
                r#"{{"errors":[{{"message":"No project.","code":{api_code},"moreInfo":""}}]}}"#
            );
            let err = BalomaError::from_api_response(400, &body);
            assert_eq!(err.kind, expected_kind, "api code {api_code}");
            assert_eq!(err.code(), expected_code, "api code {api_code}");
            assert_eq!(err.message, expected_message, "api code {api_code}");
            assert_eq!(err.exit_code(), expected_exit, "api code {api_code}");
            let errors = err.errors.expect("expected errors array");
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].message, "No project.");
        }
    }

    #[test]
    fn interactive_errors_have_codes_and_exit_codes() {
        let terminal = BalomaError::terminal_required();
        assert_eq!(terminal.code(), "terminal_required");
        assert_eq!(terminal.exit_code(), 5);
        assert!(!terminal.hint.as_deref().unwrap().contains("toml"));

        let cancelled = BalomaError::cancelled();
        assert_eq!(cancelled.code(), "cancelled");
        assert_eq!(cancelled.exit_code(), 1);
        assert_eq!(
            cancelled.message,
            "キャンセルしました。何も変更していません"
        );

        let interrupted = BalomaError::interrupted();
        assert_eq!(interrupted.code(), "interrupted");
        assert_eq!(interrupted.exit_code(), 130);
    }

    #[test]
    fn maps_unknown_backlog_code_to_generic_message() {
        let body = r#"{"errors":[{"message":"unknown","code":99,"moreInfo":""}]}"#;
        let err = BalomaError::from_api_response(400, body);
        assert_eq!(err.kind, ErrorKind::ApiError);
        assert_eq!(err.code(), "api_error");
        assert_eq!(err.message, "API エラーが発生しました");
    }

    #[test]
    fn maps_http_status_when_code_unknown() {
        let err = BalomaError::from_api_response(401, "");
        assert_eq!(err.kind, ErrorKind::AuthenticationError);
        assert_eq!(err.code(), "authentication_error");
        assert_eq!(err.message, "認証に失敗しました");
        assert_eq!(err.exit_code(), 3);
    }

    #[test]
    fn includes_multiple_errors_in_array() {
        let body = r#"{"errors":[
            {"message":"first","code":6,"moreInfo":""},
            {"message":"second","code":7,"moreInfo":""}
        ]}"#;
        let err = BalomaError::from_api_response(404, body);
        assert_eq!(err.kind, ErrorKind::NotFound);
        assert_eq!(err.code(), "not_found");
        assert_eq!(err.message, "対象が見つかりません");
        let errors = err.errors.expect("expected errors array");
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].code, "not_found");
        assert_eq!(errors[0].message, "first");
        assert_eq!(errors[1].code, "invalid_request");
        assert_eq!(errors[1].message, "second");
    }

    #[test]
    fn includes_errors_array_for_single_api_error() {
        let body = r#"{"errors":[{"message":"only","code":11,"moreInfo":""}]}"#;
        let err = BalomaError::from_api_response(401, body);
        let errors = err.errors.expect("expected errors array");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, "only");
    }

    #[test]
    fn resolver_not_found_puts_candidates_in_hint() {
        let err = BalomaError::resolver_not_found(
            ResolverKind::Status,
            "対応中",
            &["未対応".to_string(), "処理中".to_string()],
        );
        assert_eq!(err.message, "状態が見つかりません: 対応中");
        assert_eq!(
            err.hint.as_deref(),
            Some("このプロジェクトの状態: 未対応, 処理中")
        );
    }

    #[test]
    fn resolver_not_found_project_has_fixed_hint_without_candidates() {
        let err = BalomaError::resolver_not_found(ResolverKind::Project, "PROJ", &[]);
        assert_eq!(err.message, "プロジェクトが見つかりません: PROJ");
        assert_eq!(
            err.hint.as_deref(),
            Some("プロジェクトキーが正しいか、そのプロジェクトに参加しているかを確認してください")
        );
    }

    #[test]
    fn resolver_not_found_omits_candidate_section_when_empty() {
        let err = BalomaError::resolver_not_found(ResolverKind::Status, "対応中", &[]);
        assert_eq!(err.message, "状態が見つかりません: 対応中");
        assert!(err.hint.is_none());
    }

    #[test]
    fn resolver_hint_truncates_many_candidates() {
        let candidates: Vec<String> = (1..=25).map(|i| format!("候補{i}")).collect();
        let err = BalomaError::resolver_not_found(ResolverKind::Assignee, "不明", &candidates);
        let hint = err.hint.expect("expected hint");
        assert!(hint.contains("候補1"));
        assert!(hint.contains("候補20"));
        assert!(!hint.contains("候補21"));
        assert!(hint.contains("ほか 5 件"));
    }

    #[test]
    fn resolver_ambiguous_assignee_hint_uses_login_ids() {
        let err = BalomaError::resolver_ambiguous(
            ResolverKind::Assignee,
            "山田",
            &["yamada".to_string(), "yamada2".to_string()],
        );
        assert_eq!(err.message, "担当者が複数一致しました: 山田");
        assert_eq!(
            err.hint.as_deref(),
            Some("ログイン ID で指定すると一意に決まります: yamada, yamada2")
        );
    }

    #[test]
    fn resolver_notify_target_uses_its_own_label() {
        let err = BalomaError::resolver_not_found(
            ResolverKind::NotifyTarget,
            "不明",
            &["山田 太郎".to_string()],
        );
        assert_eq!(err.message, "通知先が見つかりません: 不明");
    }

    #[test]
    fn http_status_puts_body_summary_in_errors() {
        let err = BalomaError::from_api_response(500, "Internal Server Error detail");
        assert_eq!(err.message, "API エラーが発生しました (HTTP 500)");
        let errors = err.errors.expect("expected errors array");
        assert_eq!(errors[0].message, "Internal Server Error detail");
    }
}
