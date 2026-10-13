use super::{API_READ, API_WRITE, Service};
use crate::client::Param;
use crate::error::BalomaError;

#[derive(Debug, Clone)]
pub struct ApiRequestInput {
    pub method: reqwest::Method,
    pub path: String,
    pub params: Vec<ApiParameter>,
}

/// API リクエストのパラメータ。CLI の入力形式に依存しない構造化値。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiParameter {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct ApiResponse {
    pub is_json: bool,
    pub body: Vec<u8>,
}

impl Service {
    #[tracing::instrument(skip_all)]
    pub async fn api_request(&self, input: ApiRequestInput) -> Result<ApiResponse, BalomaError> {
        let required = if input.method == reqwest::Method::GET {
            API_READ
        } else {
            API_WRITE
        };
        self.permissions().check_api(required)?;

        let path = input.path.trim().to_string();
        validate_api_path(&path)?;
        let params: Vec<Param> = input
            .params
            .into_iter()
            .map(|param| Param::new(param.name, param.value))
            .collect();

        let response = self
            .client
            .request_raw(input.method, &path, &params)
            .await?;

        let is_json = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("application/json"));

        let body = response
            .bytes()
            .await
            .map_err(|e| {
                BalomaError::network_error(format!("レスポンスの読み取りに失敗しました: {e}"))
            })?
            .to_vec();

        Ok(ApiResponse { is_json, body })
    }
}

fn validate_api_path(path: &str) -> Result<(), BalomaError> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Err(BalomaError::invalid_request(
            "API のパスが空です",
            Some("例: baloma api /users".to_string()),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_api_path_rejects_empty() {
        let err = validate_api_path("").unwrap_err();
        assert_eq!(err.message, "API のパスが空です");
        assert_eq!(err.hint.as_deref(), Some("例: baloma api /users"));

        let err = validate_api_path("/").unwrap_err();
        assert_eq!(err.message, "API のパスが空です");
    }
}
