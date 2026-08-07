use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ApiSubError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct BalomaError {
    pub code: String,
    pub message: String,
    pub hint: Option<String>,
    pub exit_code: i32,
    pub errors: Option<Vec<ApiSubError>>,
    /// エラー固有の構造化情報。`--json` の `error.details` にそのまま出す。
    /// テキスト出力には出さないので、人間が読む必要のある内容は message にも含める。
    /// Box で包むのは BalomaError を Result のエラー型として持ち回るときのサイズを抑えるため。
    pub details: Option<Box<serde_json::Value>>,
}

const MAX_HINT_CANDIDATES: usize = 20;

impl BalomaError {
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        hint: Option<String>,
        exit_code: i32,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            hint,
            exit_code,
            errors: None,
            details: None,
        }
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
            "internal_error",
            message,
            Some(
                "未置換の課題を再エクスポートし、置換済みの課題が意図どおりか確認してください"
                    .to_string(),
            ),
            1,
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
            "config_missing",
            "スペース URL または API キーが未設定です",
            Some(
                "baloma auth login を実行するか、環境変数 BALOMA_SPACE_URL と BALOMA_API_KEY を設定してください"
                    .to_string(),
            ),
            3,
        )
    }

    pub fn config_invalid(message: impl Into<String>) -> Self {
        Self::config_invalid_with_hint(message, "設定ファイルと環境変数の値を確認してください")
    }

    pub fn config_invalid_with_hint(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new("config_invalid", message, Some(hint.into()), 2)
    }

    pub fn network_error(message: impl Into<String>) -> Self {
        Self::new(
            "network_error",
            message,
            Some("ネットワーク接続とスペース URL を確認してください".to_string()),
            7,
        )
    }

    pub fn internal_error(message: impl Into<String>) -> Self {
        Self::new("internal_error", message, None, 1)
    }

    pub fn project_required() -> Self {
        Self::new(
            "project_required",
            "プロジェクトが指定されていません",
            Some("--project を指定するか、設定の default_project を設定してください".to_string()),
            2,
        )
    }

    pub fn resolver_not_found(kind: ResolverKind, name: &str, candidates: &[String]) -> Self {
        let message = format!("{}が見つかりません: {name}", kind.label());
        Self::new("not_found", message, kind.not_found_hint(candidates), 4)
    }

    pub fn resolver_ambiguous(kind: ResolverKind, name: &str, candidates: &[String]) -> Self {
        let message = format!("{}が複数一致しました: {name}", kind.label());
        Self::new("not_found", message, kind.ambiguous_hint(candidates), 4)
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
        Self::new("not_found", message, hint, 4)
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
        Self::new("not_found", message, hint, 4)
    }

    pub fn attachment_not_found_by_id(id: u64) -> Self {
        Self::new(
            "not_found",
            format!("添付ファイルが見つかりません (ID: {id})"),
            Some("baloma issue attach list で添付ファイルの ID を確認してください".to_string()),
            4,
        )
    }

    pub fn file_already_exists(path: &std::path::Path) -> Self {
        Self::new(
            "invalid_request",
            format!("ファイルが既に存在します: {}", path.display()),
            Some(
                "-o で別のディレクトリを指定するか、既存のファイルを移動・削除してください"
                    .to_string(),
            ),
            2,
        )
    }

    pub fn invalid_request(message: impl Into<String>, hint: Option<String>) -> Self {
        Self::new("invalid_request", message, hint, 2)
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

    pub fn attachment_not_registered(expected: usize, actual: usize) -> Self {
        Self::invalid_request(
            format!("添付ファイルの登録に失敗しました(送信: {expected} 件、登録: {actual} 件)"),
            Some(
                "アップロードから時間が経ちすぎた可能性があります。ファイルを添付し直してください"
                    .to_string(),
            ),
        )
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
    IssueType,
    Priority,
    CustomField,
    CustomFieldItem,
}

impl ResolverKind {
    fn label(self) -> &'static str {
        match self {
            Self::Project => "プロジェクト",
            Self::Status => "状態",
            Self::Assignee => "担当者",
            Self::IssueType => "種別",
            Self::Priority => "優先度",
            Self::CustomField => "カスタム属性",
            Self::CustomFieldItem => "カスタム属性の項目",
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
            Self::CustomFieldItem => Some(format!(
                "この属性で指定できる値: {}",
                format_candidates_list(candidates)
            )),
            Self::IssueType | Self::Status | Self::Assignee | Self::CustomField => Some(format!(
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
            Self::Assignee => Some(format!("ログイン ID で指定すると一意に決まります: {list}")),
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

struct MappedError {
    code: &'static str,
    message: &'static str,
    exit_code: i32,
    hint: Option<&'static str>,
}

fn map_backlog_code(code: i32) -> MappedError {
    match code {
        1 => MappedError {
            code: "internal_error",
            message: "Backlog 側で内部エラーが発生しました",
            exit_code: 7,
            hint: Some(
                "時間をおいて再実行してください。繰り返す場合は Backlog のサポートに問い合わせてください",
            ),
        },
        2 => MappedError {
            code: "licence_error",
            message: "ご利用のプランでは実行できない操作です",
            exit_code: 5,
            hint: Some("プランのアップグレードが必要か、スペース管理者に確認してください"),
        },
        3 => MappedError {
            code: "licence_expired",
            message: "ライセンスの有効期限が切れています",
            exit_code: 5,
            hint: Some("スペース管理者にライセンスの更新を依頼してください"),
        },
        4 => MappedError {
            code: "access_denied",
            message: "アクセスが拒否されました",
            exit_code: 5,
            hint: Some("IP アドレス制限などのアクセス制限を確認してください"),
        },
        5 => MappedError {
            code: "forbidden",
            message: "この操作を実行する権限がありません",
            exit_code: 5,
            hint: Some("操作に必要な権限があるか確認してください"),
        },
        6 => MappedError {
            code: "not_found",
            message: "対象が見つかりません",
            exit_code: 4,
            hint: Some("指定したリソースが存在するか確認してください"),
        },
        7 => MappedError {
            code: "invalid_request",
            message: "リクエストの内容が不正です",
            exit_code: 2,
            hint: Some("リクエストパラメータを確認してください"),
        },
        8 => MappedError {
            code: "space_over_capacity",
            message: "スペースの容量制限を超えています",
            exit_code: 7,
            hint: Some(
                "不要な添付ファイルを削除するか、スペース管理者に容量の拡張を依頼してください",
            ),
        },
        9 => MappedError {
            code: "resource_overflow",
            message: "作成できる上限を超えています",
            exit_code: 7,
            hint: Some("不要なリソースを削除してから再実行してください"),
        },
        10 => MappedError {
            code: "too_large_file",
            message: "ファイルサイズの上限を超えています",
            exit_code: 7,
            hint: Some("ファイルを分割するか圧縮してから再実行してください"),
        },
        11 => MappedError {
            code: "authentication_error",
            message: "認証に失敗しました",
            exit_code: 3,
            hint: Some("API キーが正しいか確認してください。baloma auth login で再設定できます"),
        },
        12 => MappedError {
            code: "mfa_required",
            message: "2 段階認証が必要です",
            exit_code: 3,
            hint: Some("2 段階認証を有効にしてください"),
        },
        13 => MappedError {
            code: "rate_limited",
            message: "レート制限に達しました",
            exit_code: 6,
            hint: Some("しばらく待ってから再実行してください"),
        },
        _ => MappedError {
            code: "api_error",
            message: "API エラーが発生しました",
            exit_code: 7,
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
            code: map_backlog_code(e.code).code.to_string(),
            message: e.message.clone(),
        })
        .collect();

    BalomaError {
        code: mapped.code.to_string(),
        message: mapped.message.to_string(),
        hint: mapped.hint.map(str::to_string),
        exit_code: mapped.exit_code,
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
    let (code, message, exit_code, hint): (&str, String, i32, Option<&str>) = match status {
        401 => (
            "authentication_error",
            "認証に失敗しました".to_string(),
            3,
            Some("API キーが正しいか確認してください。baloma auth login で再設定できます"),
        ),
        403 => (
            "forbidden",
            "この操作を実行する権限がありません".to_string(),
            5,
            Some("操作に必要な権限があるか確認してください"),
        ),
        404 => (
            "not_found",
            "対象が見つかりません".to_string(),
            4,
            Some("指定したリソースが存在するか確認してください"),
        ),
        429 => (
            "rate_limited",
            "レート制限に達しました".to_string(),
            6,
            Some("しばらく待ってから再実行してください"),
        ),
        _ => (
            "api_error",
            format!("API エラーが発生しました (HTTP {status})"),
            7,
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
        code: code.to_string(),
        message,
        hint: hint.map(str::to_string),
        exit_code,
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
                "internal_error",
                "Backlog 側で内部エラーが発生しました",
                7,
            ),
            (
                2,
                "licence_error",
                "ご利用のプランでは実行できない操作です",
                5,
            ),
            (
                3,
                "licence_expired",
                "ライセンスの有効期限が切れています",
                5,
            ),
            (4, "access_denied", "アクセスが拒否されました", 5),
            (5, "forbidden", "この操作を実行する権限がありません", 5),
            (6, "not_found", "対象が見つかりません", 4),
            (7, "invalid_request", "リクエストの内容が不正です", 2),
            (
                8,
                "space_over_capacity",
                "スペースの容量制限を超えています",
                7,
            ),
            (9, "resource_overflow", "作成できる上限を超えています", 7),
            (
                10,
                "too_large_file",
                "ファイルサイズの上限を超えています",
                7,
            ),
            (11, "authentication_error", "認証に失敗しました", 3),
            (12, "mfa_required", "2 段階認証が必要です", 3),
            (13, "rate_limited", "レート制限に達しました", 6),
        ];

        for (api_code, expected_code, expected_message, expected_exit) in cases {
            let body = format!(
                r#"{{"errors":[{{"message":"No project.","code":{api_code},"moreInfo":""}}]}}"#
            );
            let err = BalomaError::from_api_response(400, &body);
            assert_eq!(err.code, expected_code, "api code {api_code}");
            assert_eq!(err.message, expected_message, "api code {api_code}");
            assert_eq!(err.exit_code, expected_exit, "api code {api_code}");
            let errors = err.errors.expect("expected errors array");
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].message, "No project.");
        }
    }

    #[test]
    fn maps_unknown_backlog_code_to_generic_message() {
        let body = r#"{"errors":[{"message":"unknown","code":99,"moreInfo":""}]}"#;
        let err = BalomaError::from_api_response(400, body);
        assert_eq!(err.code, "api_error");
        assert_eq!(err.message, "API エラーが発生しました");
    }

    #[test]
    fn maps_http_status_when_code_unknown() {
        let err = BalomaError::from_api_response(401, "");
        assert_eq!(err.code, "authentication_error");
        assert_eq!(err.message, "認証に失敗しました");
        assert_eq!(err.exit_code, 3);
    }

    #[test]
    fn includes_multiple_errors_in_array() {
        let body = r#"{"errors":[
            {"message":"first","code":6,"moreInfo":""},
            {"message":"second","code":7,"moreInfo":""}
        ]}"#;
        let err = BalomaError::from_api_response(404, body);
        assert_eq!(err.code, "not_found");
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
    fn http_status_puts_body_summary_in_errors() {
        let err = BalomaError::from_api_response(500, "Internal Server Error detail");
        assert_eq!(err.message, "API エラーが発生しました (HTTP 500)");
        let errors = err.errors.expect("expected errors array");
        assert_eq!(errors[0].message, "Internal Server Error detail");
    }
}
