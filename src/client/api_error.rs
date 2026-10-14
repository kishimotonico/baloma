//! Backlog API のエラーレスポンスを `BalomaError` に写す。

use crate::error::{ApiSubError, BalomaError, ErrorKind};

#[derive(Debug, serde::Deserialize)]
struct ErrorResponse {
    #[serde(default)]
    errors: Vec<ApiErrorEntry>,
}

#[derive(Debug, serde::Deserialize)]
struct ApiErrorEntry {
    message: String,
    code: i32,
}

const BODY_SUMMARY_MAX_CHARS: usize = 200;

/// エラーレスポンスの本文に Backlog のエラーコードがあればそれを、
/// なければ HTTP ステータスを対応するエラーコードに読み替えて写す。
pub(super) fn from_response(status: u16, body: &str) -> BalomaError {
    if let Ok(parsed) = serde_json::from_str::<ErrorResponse>(body)
        && let Some(primary) = parsed.errors.first()
    {
        let mut err = from_backlog_code(primary.code);
        err.errors = Some(
            parsed
                .errors
                .iter()
                .map(|e| ApiSubError {
                    code: describe(e.code).0.code().to_string(),
                    message: e.message.clone(),
                })
                .collect(),
        );
        return err;
    }

    let mut err = match backlog_code_for_status(status) {
        Some(code) => from_backlog_code(code),
        None => BalomaError::new(
            ErrorKind::ApiError,
            format!("API エラーが発生しました (HTTP {status})"),
            None,
        ),
    };
    err.errors = summarize_body(body).map(|summary| {
        vec![ApiSubError {
            code: "raw_response".to_string(),
            message: summary,
        }]
    });
    err
}

/// HTTP ステータスとエラーコードは 1 対 1 に対応する(architecture.md の実測仕様)
fn backlog_code_for_status(status: u16) -> Option<i32> {
    match status {
        401 => Some(11),
        403 => Some(5),
        404 => Some(6),
        429 => Some(13),
        _ => None,
    }
}

fn from_backlog_code(code: i32) -> BalomaError {
    let (kind, message, hint) = describe(code);
    BalomaError::new(kind, message, hint.map(str::to_string))
}

fn describe(code: i32) -> (ErrorKind, &'static str, Option<&'static str>) {
    match code {
        1 => (
            ErrorKind::BacklogInternalError,
            "Backlog 側で内部エラーが発生しました",
            Some(
                "時間をおいて再実行してください。繰り返す場合は Backlog のサポートに問い合わせてください",
            ),
        ),
        2 => (
            ErrorKind::LicenceError,
            "ご利用のプランでは実行できない操作です",
            Some("プランのアップグレードが必要か、スペース管理者に確認してください"),
        ),
        3 => (
            ErrorKind::LicenceExpired,
            "ライセンスの有効期限が切れています",
            Some("スペース管理者にライセンスの更新を依頼してください"),
        ),
        4 => (
            ErrorKind::AccessDenied,
            "アクセスが拒否されました",
            Some("IP アドレス制限などのアクセス制限を確認してください"),
        ),
        5 => (
            ErrorKind::Forbidden,
            "この操作を実行する権限がありません",
            Some("操作に必要な権限があるか確認してください"),
        ),
        6 => (
            ErrorKind::NotFound,
            "対象が見つかりません",
            Some("指定したリソースが存在するか確認してください"),
        ),
        7 => (
            ErrorKind::InvalidRequest,
            "リクエストの内容が不正です",
            Some("リクエストパラメータを確認してください"),
        ),
        8 => (
            ErrorKind::SpaceOverCapacity,
            "スペースの容量制限を超えています",
            Some("不要な添付ファイルを削除するか、スペース管理者に容量の拡張を依頼してください"),
        ),
        9 => (
            ErrorKind::ResourceOverflow,
            "作成できる上限を超えています",
            Some("不要なリソースを削除してから再実行してください"),
        ),
        10 => (
            ErrorKind::TooLargeFile,
            "ファイルサイズの上限を超えています",
            Some("ファイルを分割するか圧縮してから再実行してください"),
        ),
        11 => (
            ErrorKind::AuthenticationError,
            "認証に失敗しました",
            Some("API キーが正しいか確認してください"),
        ),
        12 => (
            ErrorKind::MfaRequired,
            "2 段階認証が必要です",
            Some("2 段階認証を有効にしてください"),
        ),
        13 => (
            ErrorKind::RateLimited,
            "レート制限に達しました",
            Some("しばらく待ってから再実行してください"),
        ),
        _ => (ErrorKind::ApiError, "API エラーが発生しました", None),
    }
}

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
            let err = from_response(400, &body);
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
    fn maps_unknown_backlog_code_to_generic_message() {
        let body = r#"{"errors":[{"message":"unknown","code":99,"moreInfo":""}]}"#;
        let err = from_response(400, body);
        assert_eq!(err.kind, ErrorKind::ApiError);
        assert_eq!(err.code(), "api_error");
        assert_eq!(err.message, "API エラーが発生しました");
    }

    #[test]
    fn maps_http_status_to_the_same_messages_as_backlog_codes() {
        for (status, code) in [(401, 11), (403, 5), (404, 6), (429, 13)] {
            let by_status = from_response(status, "");
            let by_code = from_backlog_code(code);
            assert_eq!(by_status.kind, by_code.kind, "HTTP {status}");
            assert_eq!(by_status.message, by_code.message, "HTTP {status}");
            assert_eq!(by_status.hint, by_code.hint, "HTTP {status}");
        }
        let err = from_response(401, "");
        assert_eq!(err.code(), "authentication_error");
        assert_eq!(err.exit_code(), 3);
    }

    #[test]
    fn includes_multiple_errors_in_array() {
        let body = r#"{"errors":[
            {"message":"first","code":6,"moreInfo":""},
            {"message":"second","code":7,"moreInfo":""}
        ]}"#;
        let err = from_response(404, body);
        assert_eq!(err.kind, ErrorKind::NotFound);
        assert_eq!(err.message, "対象が見つかりません");
        let errors = err.errors.expect("expected errors array");
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].code, "not_found");
        assert_eq!(errors[0].message, "first");
        assert_eq!(errors[1].code, "invalid_request");
        assert_eq!(errors[1].message, "second");
    }

    #[test]
    fn http_status_puts_body_summary_in_errors() {
        let err = from_response(500, "Internal Server Error detail");
        assert_eq!(err.message, "API エラーが発生しました (HTTP 500)");
        let errors = err.errors.expect("expected errors array");
        assert_eq!(errors[0].code, "raw_response");
        assert_eq!(errors[0].message, "Internal Server Error detail");
    }
}
