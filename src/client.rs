use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::{Client, StatusCode, Url};
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;

use crate::error::BalomaError;
use crate::models::{Attachment, Comment, Issue, Project, Status, User};

const MAX_CONCURRENT_REQUESTS: usize = 4;
const CONNECT_TIMEOUT_SECS: u64 = 10;
const REQUEST_TIMEOUT_SECS: u64 = 60;
const MAX_RATE_LIMIT_WAIT_SECS: u64 = 90;

static REQUEST_SEMAPHORE: Semaphore = Semaphore::const_new(MAX_CONCURRENT_REQUESTS);

#[derive(Debug, Clone)]
pub struct QueryParam {
    pub key: String,
    pub value: String,
}

impl QueryParam {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BacklogClient {
    http: Client,
    base_url: Url,
    api_key: String,
}

impl BacklogClient {
    pub fn new(space_url: &str, api_key: &str) -> Result<Self, BalomaError> {
        let base = format!("{}/api/v2/", space_url.trim_end_matches('/'));
        let base_url = Url::parse(&base)
            .map_err(|e| BalomaError::config_invalid(format!("スペース URL が不正です: {e}")))?;

        let http = Client::builder()
            .user_agent(format!("baloma/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .build()
            .map_err(|e| {
                BalomaError::internal_error(format!("HTTP クライアントの初期化に失敗: {e}"))
            })?;

        Ok(Self {
            http,
            base_url,
            api_key: api_key.to_string(),
        })
    }

    pub async fn get_myself(&self) -> Result<User, BalomaError> {
        self.get("users/myself").await
    }

    pub async fn get_project(&self, project_key_or_id: &str) -> Result<Project, BalomaError> {
        let path = format!("projects/{project_key_or_id}");
        self.get(&path).await
    }

    pub async fn get_project_statuses(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<Status>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/statuses");
        self.get(&path).await
    }

    pub async fn get_project_users(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<User>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/users");
        self.get(&path).await
    }

    pub async fn get_issues(&self, params: &[QueryParam]) -> Result<Vec<Issue>, BalomaError> {
        self.get_with_query("issues", params).await
    }

    pub async fn get_issue(&self, issue_key_or_id: &str) -> Result<Issue, BalomaError> {
        let path = format!("issues/{issue_key_or_id}");
        self.get(&path).await
    }

    pub async fn get_issue_comments(
        &self,
        issue_key_or_id: &str,
        params: &[QueryParam],
    ) -> Result<Vec<Comment>, BalomaError> {
        let path = format!("issues/{issue_key_or_id}/comments");
        self.get_with_query(&path, params).await
    }

    pub async fn get_issue_attachments(
        &self,
        issue_key_or_id: &str,
    ) -> Result<Vec<Attachment>, BalomaError> {
        let path = format!("issues/{issue_key_or_id}/attachments");
        self.get(&path).await
    }

    pub async fn download_issue_attachment(
        &self,
        issue_key_or_id: &str,
        attachment_id: u64,
    ) -> Result<reqwest::Response, BalomaError> {
        let path = format!("issues/{issue_key_or_id}/attachments/{attachment_id}");
        let url = self.build_url(&path, &[])?;
        let response = self.send_with_retry(|| self.http.get(url.clone())).await?;
        self.ensure_success(response).await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, BalomaError> {
        let url = self.build_url(path, &[])?;
        self.request_with_retry(|| self.http.get(url.clone())).await
    }

    async fn get_with_query<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[QueryParam],
    ) -> Result<T, BalomaError> {
        let url = self.build_url(path, params)?;
        self.request_with_retry(|| self.http.get(url.clone())).await
    }

    fn build_url(&self, path: &str, params: &[QueryParam]) -> Result<Url, BalomaError> {
        let path = path.trim_start_matches('/');
        let mut url = self
            .base_url
            .join(path)
            .map_err(|e| BalomaError::internal_error(format!("URL の構築に失敗: {e}")))?;
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("apiKey", &self.api_key);
        for param in params {
            pairs.append_pair(&param.key, &param.value);
        }
        drop(pairs);
        Ok(url)
    }

    async fn send_with_retry(
        &self,
        build_request: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, BalomaError> {
        let _permit = REQUEST_SEMAPHORE
            .acquire()
            .await
            .map_err(|_| BalomaError::internal_error("リクエストの同時実行制限で失敗しました"))?;

        let response = build_request().send().await.map_err(|e| {
            if e.is_timeout() || e.is_connect() {
                BalomaError::network_error(format!("Backlog API に接続できません: {e}"))
            } else {
                BalomaError::network_error(format!("リクエストに失敗しました: {e}"))
            }
        })?;

        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return self
                .handle_rate_limit_and_retry_raw(build_request, response)
                .await;
        }

        Ok(response)
    }

    async fn request_with_retry<T: DeserializeOwned>(
        &self,
        build_request: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<T, BalomaError> {
        let response = self.send_with_retry(build_request).await?;
        self.parse_response(response).await
    }

    async fn handle_rate_limit_and_retry_raw(
        &self,
        build_request: impl Fn() -> reqwest::RequestBuilder,
        response: reqwest::Response,
    ) -> Result<reqwest::Response, BalomaError> {
        let reset_header = response
            .headers()
            .get("X-RateLimit-Reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());

        let wait_secs = match reset_header {
            Some(reset_ts) => seconds_until(reset_ts),
            None => MAX_RATE_LIMIT_WAIT_SECS,
        };

        if wait_secs > MAX_RATE_LIMIT_WAIT_SECS {
            let body = response.text().await.unwrap_or_default();
            return Err(BalomaError::from_api_response(429, &body));
        }

        eprintln!("レート制限に達しました。{wait_secs} 秒待機して再試行します…");
        tokio::time::sleep(Duration::from_secs(wait_secs)).await;

        let retry_response = build_request().send().await.map_err(|e| {
            BalomaError::network_error(format!("再試行リクエストに失敗しました: {e}"))
        })?;

        if retry_response.status() == StatusCode::TOO_MANY_REQUESTS {
            let body = retry_response.text().await.unwrap_or_default();
            return Err(BalomaError::from_api_response(429, &body));
        }

        Ok(retry_response)
    }

    async fn ensure_success(
        &self,
        response: reqwest::Response,
    ) -> Result<reqwest::Response, BalomaError> {
        if response.status().is_success() {
            return Ok(response);
        }

        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        Err(BalomaError::from_api_response(status, &body))
    }

    async fn parse_response<T: DeserializeOwned>(
        &self,
        response: reqwest::Response,
    ) -> Result<T, BalomaError> {
        let status = response.status();
        if status.is_success() {
            return response.json::<T>().await.map_err(|e| {
                BalomaError::internal_error(format!("レスポンスの解析に失敗しました: {e}"))
            });
        }

        let body = response.text().await.unwrap_or_default();
        Err(BalomaError::from_api_response(status.as_u16(), &body))
    }
}

fn seconds_until(reset_timestamp: u64) -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    reset_timestamp.saturating_sub(now).max(1)
}

/// Content-Disposition ヘッダからファイル名を取り出す。取れなければ None。
/// `content_disposition` の `filename_full()` は `filename` と `filename*` が併存すると
/// RFC 6266 とは逆に `filename` を優先するが、Backlog は `filename*` のみを返すことを
/// 実機で確認済みなので、この差は問題にならない。
pub fn filename_from_content_disposition(header: &str) -> Option<String> {
    let parsed = content_disposition::parse_content_disposition(header);
    parsed.filename_full()
}

/// ダウンロード先のファイル名を安全な最終成分だけにする。
pub fn sanitize_download_filename(raw_name: &str, attachment_id: u64) -> String {
    use std::path::Path;

    let file_name = Path::new(raw_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");

    if file_name.is_empty() || file_name == ".." {
        attachment_id.to_string()
    } else {
        file_name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::prelude::*;

    fn client_for(server: &MockServer) -> BacklogClient {
        BacklogClient::new(&server.base_url(), "test-api-key").unwrap()
    }

    #[tokio::test]
    async fn get_myself_success() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/users/myself")
                .query_param("apiKey", "test-api-key");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    r#"{"id":1,"userId":"yamada","name":"山田太郎","mailAddress":"a@example.com"}"#,
                );
        });

        let client = client_for(&server);
        let user = client.get_myself().await.unwrap();
        assert_eq!(user.id, 1);
        assert_eq!(user.user_id, "yamada");
        assert_eq!(user.name, "山田太郎");
        mock.assert();
    }

    #[tokio::test]
    async fn maps_401_to_authentication_error() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET).path("/api/v2/users/myself");
            then.status(401)
                .header("content-type", "application/json")
                .body(r#"{"errors":[{"message":"認証に失敗","code":11,"moreInfo":""}]}"#);
        });

        let client = client_for(&server);
        let err = client.get_myself().await.unwrap_err();
        assert_eq!(err.code, "authentication_error");
        assert_eq!(err.exit_code, 3);
        mock.assert();
    }

    #[tokio::test]
    async fn maps_404_to_not_found() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET).path("/api/v2/users/myself");
            then.status(404)
                .header("content-type", "application/json")
                .body(r#"{"errors":[{"message":"見つかりません","code":6,"moreInfo":""}]}"#);
        });

        let client = client_for(&server);
        let err = client.get_myself().await.unwrap_err();
        assert_eq!(err.code, "not_found");
        assert_eq!(err.exit_code, 4);
        mock.assert();
    }

    #[tokio::test]
    async fn retries_on_rate_limit() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let server = MockServer::start();
        let reset = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 1;

        let call_count = Arc::new(AtomicUsize::new(0));
        let call_count_clone = call_count.clone();
        let reset_str = reset.to_string();

        let mock = server.mock(|when, then| {
            when.method(GET).path("/api/v2/users/myself");
            then.respond_with(move |_| {
                let n = call_count_clone.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    httpmock::HttpMockResponse::builder()
                        .status(429)
                        .header("X-RateLimit-Reset", reset_str.as_str())
                        .header("content-type", "application/json")
                        .body(r#"{"errors":[{"message":"too many","code":13,"moreInfo":""}]}"#)
                        .build()
                } else {
                    httpmock::HttpMockResponse::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(r#"{"id":2,"userId":"retry","name":"再試行"}"#)
                        .build()
                }
            });
        });

        let client = client_for(&server);
        let user = client.get_myself().await.unwrap();
        assert_eq!(user.user_id, "retry");
        assert_eq!(call_count.load(Ordering::SeqCst), 2);
        mock.assert_calls(2);
    }

    #[tokio::test]
    async fn handles_multiple_api_errors() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET).path("/api/v2/users/myself");
            then.status(400)
                .header("content-type", "application/json")
                .body(
                    r#"{"errors":[
                        {"message":"first","code":6,"moreInfo":""},
                        {"message":"second","code":7,"moreInfo":""}
                    ]}"#,
                );
        });

        let client = client_for(&server);
        let err = client.get_myself().await.unwrap_err();
        assert_eq!(err.code, "not_found");
        assert_eq!(err.message, "対象が見つかりません");
        let errors = err.errors.expect("expected errors");
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].message, "first");
        mock.assert();
    }

    #[tokio::test]
    async fn get_issues_with_array_params() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-api-key")
                .query_param("projectId[]", "1")
                .query_param("statusId[]", "1")
                .query_param("statusId[]", "2")
                .query_param("count", "20");
            then.status(200)
                .header("content-type", "application/json")
                .body("[]");
        });

        let client = client_for(&server);
        let params = [
            QueryParam::new("projectId[]", "1"),
            QueryParam::new("statusId[]", "1"),
            QueryParam::new("statusId[]", "2"),
            QueryParam::new("count", "20"),
        ];
        let issues = client.get_issues(&params).await.unwrap();
        assert!(issues.is_empty());
        mock.assert();
    }

    #[test]
    fn seconds_until_caps_at_least_one() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(seconds_until(now), 1);
    }

    #[test]
    fn sanitize_download_filename_uses_final_component() {
        assert_eq!(
            sanitize_download_filename("../../etc/passwd", 12345),
            "passwd"
        );
    }

    #[test]
    fn sanitize_download_filename_rejects_dot_dot() {
        assert_eq!(sanitize_download_filename("..", 12345), "12345");
    }

    #[test]
    fn sanitize_download_filename_rejects_empty() {
        assert_eq!(sanitize_download_filename("", 99), "99");
    }

    #[test]
    fn filename_from_content_disposition_parses_rfc5987() {
        let header = "attachment; filename*=UTF-8''%E7%94%BB%E9%9D%A2%E8%A8%AD%E8%A8%88.txt";
        assert_eq!(
            filename_from_content_disposition(header).as_deref(),
            Some("画面設計.txt")
        );
    }
}
