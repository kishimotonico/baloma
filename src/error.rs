use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ApiSubError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct BalomaError {
    pub code: String,
    pub message: String,
    pub hint: Option<String>,
    pub exit_code: i32,
    pub errors: Option<Vec<ApiSubError>>,
}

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
        }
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
        Self::new(
            "config_invalid",
            message,
            Some("設定ファイルの内容を確認してください".to_string()),
            2,
        )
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

    pub fn resolver_not_found(kind: &str, name: &str, candidates: &[String]) -> Self {
        let candidates_text = candidates.join(", ");
        let message = if candidates.is_empty() {
            format!("{kind}が見つかりません: {name}")
        } else {
            format!("{kind}が見つかりません: {name}(このプロジェクトの{kind}: {candidates_text})")
        };
        Self::new("not_found", message, None, 4)
    }

    pub fn resolver_ambiguous(kind: &str, name: &str, candidates: &[String]) -> Self {
        let candidates_text = candidates.join(", ");
        Self::new(
            "not_found",
            format!("{kind}が複数一致しました: {name}({candidates_text})"),
            None,
            4,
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

impl std::fmt::Display for BalomaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for BalomaError {}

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
    exit_code: i32,
    hint: Option<&'static str>,
}

fn map_backlog_code(code: i32) -> MappedError {
    match code {
        1 => MappedError {
            code: "internal_error",
            exit_code: 7,
            hint: None,
        },
        2 => MappedError {
            code: "licence_error",
            exit_code: 5,
            hint: Some("ご利用のプランで利用できない操作です"),
        },
        3 => MappedError {
            code: "licence_expired",
            exit_code: 5,
            hint: Some("ライセンスの有効期限を確認してください"),
        },
        4 => MappedError {
            code: "access_denied",
            exit_code: 5,
            hint: Some("IP アドレス制限などのアクセス制限を確認してください"),
        },
        5 => MappedError {
            code: "forbidden",
            exit_code: 5,
            hint: Some("操作に必要な権限があるか確認してください"),
        },
        6 => MappedError {
            code: "not_found",
            exit_code: 4,
            hint: Some("指定したリソースが存在するか確認してください"),
        },
        7 => MappedError {
            code: "invalid_request",
            exit_code: 2,
            hint: Some("リクエストパラメータを確認してください"),
        },
        8 => MappedError {
            code: "space_over_capacity",
            exit_code: 7,
            hint: Some("スペースの容量制限を確認してください"),
        },
        9 => MappedError {
            code: "resource_overflow",
            exit_code: 7,
            hint: Some("リソースの上限を確認してください"),
        },
        10 => MappedError {
            code: "too_large_file",
            exit_code: 7,
            hint: Some("ファイルサイズの上限を確認してください"),
        },
        11 => MappedError {
            code: "authentication_error",
            exit_code: 3,
            hint: Some("API キーが正しいか確認してください。baloma auth login で再設定できます"),
        },
        12 => MappedError {
            code: "mfa_required",
            exit_code: 3,
            hint: Some("2 段階認証を有効にしてください"),
        },
        13 => MappedError {
            code: "rate_limited",
            exit_code: 6,
            hint: Some("しばらく待ってから再実行してください"),
        },
        _ => MappedError {
            code: "api_error",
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
        message: primary.message.clone(),
        hint: mapped.hint.map(str::to_string),
        exit_code: mapped.exit_code,
        errors: if errors.len() > 1 {
            Some(sub_errors)
        } else {
            None
        },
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
    let (code, exit_code, hint) = match status {
        401 => (
            "authentication_error",
            3,
            Some("API キーが正しいか確認してください。baloma auth login で再設定できます"),
        ),
        403 => (
            "forbidden",
            5,
            Some("操作に必要な権限があるか確認してください"),
        ),
        404 => (
            "not_found",
            4,
            Some("指定したリソースが存在するか確認してください"),
        ),
        429 => (
            "rate_limited",
            6,
            Some("しばらく待ってから再実行してください"),
        ),
        _ => ("api_error", 7, None),
    };

    // Backlog のエラー JSON として解釈できなかった本文(プロキシの HTML など)を
    // そのままメッセージにすると読めない出力になるため、要約して添える。
    let message = match summarize_body(body) {
        Some(summary) => format!("API エラーが発生しました (HTTP {status}): {summary}"),
        None => format!("API エラーが発生しました (HTTP {status})"),
    };

    BalomaError {
        code: code.to_string(),
        message,
        hint: hint.map(str::to_string),
        exit_code,
        errors: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_backlog_error_codes() {
        let cases = [
            (1, "internal_error", 7),
            (2, "licence_error", 5),
            (3, "licence_expired", 5),
            (4, "access_denied", 5),
            (5, "forbidden", 5),
            (6, "not_found", 4),
            (7, "invalid_request", 2),
            (8, "space_over_capacity", 7),
            (9, "resource_overflow", 7),
            (10, "too_large_file", 7),
            (11, "authentication_error", 3),
            (12, "mfa_required", 3),
            (13, "rate_limited", 6),
        ];

        for (api_code, expected_code, expected_exit) in cases {
            let body =
                format!(r#"{{"errors":[{{"message":"test","code":{api_code},"moreInfo":""}}]}}"#);
            let err = BalomaError::from_api_response(400, &body);
            assert_eq!(err.code, expected_code, "api code {api_code}");
            assert_eq!(err.exit_code, expected_exit, "api code {api_code}");
        }
    }

    #[test]
    fn maps_http_status_when_code_unknown() {
        let err = BalomaError::from_api_response(401, "");
        assert_eq!(err.code, "authentication_error");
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
        assert_eq!(err.message, "first");
        let errors = err.errors.expect("expected errors array");
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].code, "not_found");
        assert_eq!(errors[1].code, "invalid_request");
    }

    #[test]
    fn omits_errors_array_for_single_api_error() {
        let body = r#"{"errors":[{"message":"only","code":11,"moreInfo":""}]}"#;
        let err = BalomaError::from_api_response(401, body);
        assert!(err.errors.is_none());
    }
}
