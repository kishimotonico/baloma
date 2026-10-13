use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::{Client, StatusCode, Url};
use serde::de::DeserializeOwned;
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::error::BalomaError;
use crate::issue_key::IssueKey;
use crate::models::{
    Attachment, Category, Comment, CustomFieldDefinition, Issue, IssueType, Priority, Project,
    Resolution, Status, Team, UploadedAttachment, User, Version,
};
use crate::secrets::{ApiKey, mask_secrets};

const MAX_CONCURRENT_REQUESTS: usize = 4;
const CONNECT_TIMEOUT_SECS: u64 = 10;
const REQUEST_TIMEOUT_SECS: u64 = 60;
const MAX_RATE_LIMIT_WAIT_SECS: u64 = 90;

/// api コマンドのパス指定に関するヒント文言。
pub const API_PATH_HINT: &str = "/api/v2/ からの相対パスで指定してください。例: /users";

static REQUEST_SEMAPHORE: Semaphore = Semaphore::const_new(MAX_CONCURRENT_REQUESTS);

/// 同時実行セマフォの permit を本文消費完了まで保持する HTTP レスポンス。
#[derive(Debug)]
pub struct HeldResponse {
    _permit: SemaphorePermit<'static>,
    inner: reqwest::Response,
}

impl HeldResponse {
    pub fn status(&self) -> StatusCode {
        self.inner.status()
    }

    pub fn headers(&self) -> &reqwest::header::HeaderMap {
        self.inner.headers()
    }

    pub async fn json<T: DeserializeOwned>(self) -> Result<T, reqwest::Error> {
        self.inner.json().await
    }

    pub async fn bytes(self) -> Result<bytes::Bytes, reqwest::Error> {
        self.inner.bytes().await
    }

    pub async fn text(self) -> Result<String, reqwest::Error> {
        self.inner.text().await
    }

    pub async fn chunk(&mut self) -> Result<Option<bytes::Bytes>, reqwest::Error> {
        self.inner.chunk().await
    }
}

/// クエリ文字列とフォームボディの両方で使う HTTP パラメータ。
#[derive(Debug, Clone)]
pub struct Param {
    pub key: String,
    pub value: String,
}

impl Param {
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
    api_key: ApiKey,
}

impl BacklogClient {
    pub fn new(space_url: &str, api_key: &ApiKey) -> Result<Self, BalomaError> {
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
            api_key: api_key.clone(),
        })
    }

    pub async fn get_myself(&self) -> Result<User, BalomaError> {
        self.get("users/myself").await
    }

    pub async fn get_projects(&self) -> Result<Vec<Project>, BalomaError> {
        self.get("projects").await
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

    pub async fn get_project_teams(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<Team>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/teams");
        self.get(&path).await
    }

    pub async fn get_project_issue_types(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<IssueType>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/issueTypes");
        self.get(&path).await
    }

    pub async fn get_project_categories(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<Category>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/categories");
        self.get(&path).await
    }

    pub async fn get_project_versions(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<Version>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/versions");
        self.get(&path).await
    }

    pub async fn get_project_custom_fields(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<CustomFieldDefinition>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/customFields");
        self.get(&path).await
    }

    pub async fn get_priorities(&self) -> Result<Vec<Priority>, BalomaError> {
        self.get("priorities").await
    }

    pub async fn get_resolutions(&self) -> Result<Vec<Resolution>, BalomaError> {
        self.get("resolutions").await
    }

    pub async fn get_issues(&self, params: &[Param]) -> Result<Vec<Issue>, BalomaError> {
        self.get_with_query("issues", params).await
    }

    pub async fn get_issue(&self, issue_key: &IssueKey) -> Result<Issue, BalomaError> {
        let path = format!("issues/{issue_key}");
        self.get(&path).await
    }

    pub async fn get_issue_comments(
        &self,
        issue_key: &IssueKey,
        params: &[Param],
    ) -> Result<Vec<Comment>, BalomaError> {
        let path = format!("issues/{issue_key}/comments");
        self.get_with_query(&path, params).await
    }

    pub async fn get_issue_attachments(
        &self,
        issue_key: &IssueKey,
    ) -> Result<Vec<Attachment>, BalomaError> {
        let path = format!("issues/{issue_key}/attachments");
        self.get(&path).await
    }

    pub async fn download_issue_attachment(
        &self,
        issue_key: &IssueKey,
        attachment_id: u64,
    ) -> Result<HeldResponse, BalomaError> {
        let path = format!("issues/{issue_key}/attachments/{attachment_id}");
        let url = self.build_url(&path, &[])?;
        let log_path = url.path();
        let response = self
            .send_with_retry("GET", log_path, || Ok(self.http.get(url.clone())))
            .await?;
        self.ensure_success(response).await
    }

    /// 汎用 api コマンド用。任意のパスとメソッドでリクエストする。
    /// GET はパラメータをクエリ文字列に、それ以外はフォームボディ
    /// (application/x-www-form-urlencoded)に載せる。
    pub async fn request_raw(
        &self,
        method: reqwest::Method,
        path: &str,
        params: &[Param],
    ) -> Result<HeldResponse, BalomaError> {
        let is_get = method == reqwest::Method::GET;
        let url = if is_get {
            self.build_url(path, params)?
        } else {
            self.build_url(path, &[])?
        };
        self.ensure_api_url_within_base(&url, path)?;

        let log_path = url.path();
        let response = self
            .send_with_retry(method.as_str(), log_path, || {
                if is_get {
                    Ok(self.http.get(url.clone()))
                } else {
                    Ok(self.form_request(self.http.request(method.clone(), url.clone()), params))
                }
            })
            .await?;
        self.ensure_success(response).await
    }

    pub async fn create_issue(&self, params: &[Param]) -> Result<Issue, BalomaError> {
        self.post_form("issues", params).await
    }

    pub async fn update_issue(
        &self,
        issue_key: &IssueKey,
        params: &[Param],
    ) -> Result<Issue, BalomaError> {
        let path = format!("issues/{issue_key}");
        self.patch_form(&path, params).await
    }

    pub async fn add_comment(
        &self,
        issue_key: &IssueKey,
        params: &[Param],
    ) -> Result<Comment, BalomaError> {
        let path = format!("issues/{issue_key}/comments");
        self.post_form(&path, params).await
    }

    pub async fn get_comment(
        &self,
        issue_key: &IssueKey,
        comment_id: u64,
    ) -> Result<Comment, BalomaError> {
        let path = format!("issues/{issue_key}/comments/{comment_id}");
        self.get(&path).await
    }

    pub async fn update_comment(
        &self,
        issue_key: &IssueKey,
        comment_id: u64,
        params: &[Param],
    ) -> Result<Comment, BalomaError> {
        let path = format!("issues/{issue_key}/comments/{comment_id}");
        self.patch_form(&path, params).await
    }

    pub async fn add_comment_notification(
        &self,
        issue_key: &IssueKey,
        comment_id: u64,
        params: &[Param],
    ) -> Result<Comment, BalomaError> {
        let path = format!("issues/{issue_key}/comments/{comment_id}/notifications");
        self.post_form(&path, params).await
    }

    pub async fn upload_attachment(
        &self,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<UploadedAttachment, BalomaError> {
        let url = self.build_url("space/attachment", &[])?;
        let log_path = url.path();
        let file_name = file_name.to_string();
        self.request_with_retry("POST", log_path, || {
            let part = reqwest::multipart::Part::bytes(bytes.clone())
                .file_name(file_name.clone())
                .mime_str("application/octet-stream")
                .map_err(|e| {
                    BalomaError::internal_error(format!(
                        "multipart パートの構築に失敗しました: {e}"
                    ))
                })?;
            let form = reqwest::multipart::Form::new().part("file", part);
            Ok(self.http.post(url.clone()).multipart(form))
        })
        .await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, BalomaError> {
        let url = self.build_url(path, &[])?;
        let log_path = url.path();
        self.request_with_retry("GET", log_path, || Ok(self.http.get(url.clone())))
            .await
    }

    async fn get_with_query<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[Param],
    ) -> Result<T, BalomaError> {
        let url = self.build_url(path, params)?;
        let log_path = url.path();
        self.request_with_retry("GET", log_path, || Ok(self.http.get(url.clone())))
            .await
    }

    async fn post_form<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[Param],
    ) -> Result<T, BalomaError> {
        let url = self.build_url(path, &[])?;
        let log_path = url.path();
        self.request_with_retry("POST", log_path, || {
            Ok(self.form_request(self.http.post(url.clone()), params))
        })
        .await
    }

    async fn patch_form<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[Param],
    ) -> Result<T, BalomaError> {
        let url = self.build_url(path, &[])?;
        let log_path = url.path();
        self.request_with_retry("PATCH", log_path, || {
            Ok(self.form_request(self.http.patch(url.clone()), params))
        })
        .await
    }

    fn form_request(
        &self,
        builder: reqwest::RequestBuilder,
        params: &[Param],
    ) -> reqwest::RequestBuilder {
        let pairs: Vec<(String, String)> = params
            .iter()
            .map(|p| (p.key.clone(), p.value.clone()))
            .collect();
        let refs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        builder.form(&refs)
    }

    fn build_url(&self, path: &str, params: &[Param]) -> Result<Url, BalomaError> {
        let path = path.trim_start_matches('/');
        let mut url = self
            .base_url
            .join(path)
            .map_err(|e| BalomaError::internal_error(format!("URL の構築に失敗: {e}")))?;
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("apiKey", self.api_key.expose());
        for param in params {
            pairs.append_pair(&param.key, &param.value);
        }
        drop(pairs);
        Ok(url)
    }

    fn ensure_api_url_within_base(&self, url: &Url, path: &str) -> Result<(), BalomaError> {
        // build_url は先頭の / をすべて取り除くため、// や絶対 URL は join 後に
        // 同一オリジン配下へ正規化されて見える。join 前の入力形もここで弾く。
        if path.contains("://") || path.starts_with("//") {
            return Err(api_path_outside_error(path));
        }

        if url.origin() != self.base_url.origin() {
            return Err(api_path_outside_error(path));
        }

        if !url_path_is_within_base(url.path(), self.base_url.path()) {
            return Err(api_path_outside_error(path));
        }

        Ok(())
    }

    async fn send_with_retry(
        &self,
        method: &str,
        path: &str,
        build_request: impl Fn() -> Result<reqwest::RequestBuilder, BalomaError>,
    ) -> Result<HeldResponse, BalomaError> {
        let permit = REQUEST_SEMAPHORE
            .acquire()
            .await
            .map_err(|_| BalomaError::internal_error("リクエストの同時実行制限で失敗しました"))?;

        let started = Instant::now();
        let response = build_request()?.send().await.map_err(|e| {
            let prefix = if e.is_timeout() || e.is_connect() {
                "Backlog API に接続できません"
            } else {
                "リクエストに失敗しました"
            };
            BalomaError::network_error(log_http_failure(method, path, started.elapsed(), prefix, e))
        })?;

        log_http_response(method, path, response.status().as_u16(), started.elapsed());

        let inner = if response.status() == StatusCode::TOO_MANY_REQUESTS {
            self.handle_rate_limit_and_retry_raw(method, path, build_request, response)
                .await?
        } else {
            response
        };

        Ok(HeldResponse {
            _permit: permit,
            inner,
        })
    }

    async fn request_with_retry<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        build_request: impl Fn() -> Result<reqwest::RequestBuilder, BalomaError>,
    ) -> Result<T, BalomaError> {
        let response = self.send_with_retry(method, path, build_request).await?;
        self.parse_response(response).await
    }

    async fn handle_rate_limit_and_retry_raw(
        &self,
        method: &str,
        path: &str,
        build_request: impl Fn() -> Result<reqwest::RequestBuilder, BalomaError>,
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
        tracing::info!(wait_secs, "rate limit wait");
        tokio::time::sleep(Duration::from_secs(wait_secs)).await;

        tracing::debug!(method, path, "retrying after rate limit");
        let started = Instant::now();
        let retry_response = build_request()?.send().await.map_err(|e| {
            BalomaError::network_error(log_http_failure(
                method,
                path,
                started.elapsed(),
                "再試行リクエストに失敗しました",
                e,
            ))
        })?;

        log_http_response(
            method,
            path,
            retry_response.status().as_u16(),
            started.elapsed(),
        );

        if retry_response.status() == StatusCode::TOO_MANY_REQUESTS {
            let body = retry_response.text().await.unwrap_or_default();
            return Err(BalomaError::from_api_response(429, &body));
        }

        Ok(retry_response)
    }

    async fn ensure_success(&self, response: HeldResponse) -> Result<HeldResponse, BalomaError> {
        if response.status().is_success() {
            return Ok(response);
        }

        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        Err(BalomaError::from_api_response(status, &body))
    }

    async fn parse_response<T: DeserializeOwned>(
        &self,
        response: HeldResponse,
    ) -> Result<T, BalomaError> {
        let status = response.status();
        if status.is_success() {
            return response.json::<T>().await.map_err(|e| {
                BalomaError::internal_error(describe_reqwest_error(
                    "レスポンスの解析に失敗しました",
                    e,
                ))
            });
        }

        let body = response.text().await.unwrap_or_default();
        Err(BalomaError::from_api_response(status.as_u16(), &body))
    }
}

fn describe_reqwest_error(prefix: &str, e: reqwest::Error) -> String {
    let e = e.without_url();
    mask_secrets(&format!("{prefix}: {e}"))
}

fn log_http_failure(
    method: &str,
    path: &str,
    elapsed: Duration,
    prefix: &str,
    e: reqwest::Error,
) -> String {
    let message = describe_reqwest_error(prefix, e);
    tracing::warn!(
        method = method,
        path = path,
        elapsed_ms = elapsed.as_millis() as u64,
        error = %message,
        "HTTP request failed"
    );
    message
}

fn log_http_response(method: &str, path: &str, status: u16, elapsed: Duration) {
    tracing::info!(
        method = method,
        path = path,
        status = status,
        elapsed_ms = elapsed.as_millis() as u64,
        "HTTP request"
    );
}

fn seconds_until(reset_timestamp: u64) -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    reset_timestamp.saturating_sub(now).max(1)
}

fn url_path_is_within_base(url_path: &str, base_path: &str) -> bool {
    let base = base_path.trim_end_matches('/');
    if base.is_empty() || base == "/" {
        return true;
    }
    let path = url_path.trim_end_matches('/');
    path == base || path.starts_with(&format!("{base}/"))
}

fn api_path_outside_error(path: &str) -> BalomaError {
    BalomaError::invalid_request(
        format!("API のパスが /api/v2/ の外を指しています: {path}"),
        Some(API_PATH_HINT.to_string()),
    )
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
        BacklogClient::new(&server.base_url(), &ApiKey::new("test-api-key")).unwrap()
    }

    fn client_for_base(base_url: &str) -> BacklogClient {
        BacklogClient::new(base_url, &ApiKey::new("test-api-key")).unwrap()
    }

    fn client_with_key(base_url: &str, api_key: &str) -> BacklogClient {
        BacklogClient::new(base_url, &ApiKey::new(api_key)).unwrap()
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
        assert_eq!(user.user_id.as_deref(), Some("yamada"));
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
        assert_eq!(err.code(), "authentication_error");
        assert_eq!(err.exit_code(), 3);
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
        assert_eq!(err.code(), "not_found");
        assert_eq!(err.exit_code(), 4);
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
        assert_eq!(user.user_id.as_deref(), Some("retry"));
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
        assert_eq!(err.code(), "not_found");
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
            Param::new("projectId[]", "1"),
            Param::new("statusId[]", "1"),
            Param::new("statusId[]", "2"),
            Param::new("count", "20"),
        ];
        let issues = client.get_issues(&params).await.unwrap();
        assert!(issues.is_empty());
        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_sends_form_urlencoded_with_repeated_keys() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-api-key")
                .header("content-type", "application/x-www-form-urlencoded")
                .form_urlencoded_tuple("projectId", "1")
                .form_urlencoded_tuple("summary", "件名")
                .form_urlencoded_tuple_count("attachmentId\\[\\]", "100", 2)
                .form_urlencoded_tuple_count("customField_1", "a", 2);
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    r#"{"id":1,"projectId":1,"issueKey":"PROJ-1","summary":"件名","description":"","issueType":{"id":1,"name":"タスク"},"status":{"id":1,"projectId":1,"name":"未対応"},"priority":{"id":3,"name":"中"},"createdUser":{"id":1,"userId":"admin","name":"admin"},"created":"2026-07-23T06:10:15Z","updatedUser":{"id":1,"userId":"admin","name":"admin"},"updated":"2026-07-30T08:09:49Z"}"#,
                );
        });

        let client = client_for(&server);
        let params = [
            Param::new("projectId", "1"),
            Param::new("summary", "件名"),
            Param::new("attachmentId[]", "100"),
            Param::new("attachmentId[]", "100"),
            Param::new("customField_1", "a"),
            Param::new("customField_1", "a"),
        ];
        let issue = client.create_issue(&params).await.unwrap();
        assert_eq!(issue.issue_key, "PROJ-1");
        mock.assert();
    }

    #[tokio::test]
    async fn upload_attachment_sends_file_part_and_returns_id() {
        let server = MockServer::start();
        let file_bytes = b"binary-content".to_vec();
        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-api-key")
                .is_true(|req| {
                    req.headers()
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.starts_with("multipart/form-data"))
                        && req.body_string().contains("filename=\"画面.png\"")
                        && req.body_string().contains("binary-content")
                });
            then.status(200)
                .header("content-type", "application/json")
                .body(r#"{"id":999,"name":"画面.png","size":14}"#);
        });

        let client = client_for(&server);
        let uploaded = client
            .upload_attachment("画面.png", file_bytes)
            .await
            .unwrap();
        assert_eq!(uploaded.id, 999);
        assert_eq!(uploaded.name, "画面.png");
        mock.assert();
    }

    #[tokio::test]
    async fn parse_response_error_does_not_leak_api_key() {
        let secret = "parse-error-secret-key";
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/users/myself")
                .query_param("apiKey", secret);
            then.status(200)
                .header("content-type", "text/html")
                .body("<html>not json</html>");
        });

        let client = client_with_key(&server.base_url(), secret);
        let err = client.get_myself().await.unwrap_err();
        assert!(!err.message.contains(secret));
        mock.assert();
    }

    #[tokio::test]
    async fn network_error_does_not_leak_api_key() {
        let secret = "network-error-secret-key";
        let client = client_with_key("http://127.0.0.1:1", secret);
        let err = client.get_myself().await.unwrap_err();
        assert_eq!(err.code(), "network_error");
        assert!(!err.message.contains(secret));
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

    #[tokio::test]
    async fn request_raw_get_puts_params_in_query() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-api-key")
                .query_param("projectId[]", "123")
                .query_param("statusId[]", "1")
                .query_param("statusId[]", "2");
            then.status(200)
                .header("content-type", "application/json")
                .body("[]");
        });

        let client = client_for(&server);
        let params = [
            Param::new("projectId[]", "123"),
            Param::new("statusId[]", "1"),
            Param::new("statusId[]", "2"),
        ];
        let response = client
            .request_raw(reqwest::Method::GET, "/issues", &params)
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        mock.assert();
    }

    #[tokio::test]
    async fn request_raw_post_sends_form_urlencoded_body() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/projects/PROJ/versions")
                .query_param("apiKey", "test-api-key")
                .header("content-type", "application/x-www-form-urlencoded")
                .form_urlencoded_tuple("name", "v1.1.0");
            then.status(200)
                .header("content-type", "application/json")
                .body(r#"{"id":1,"name":"v1.1.0"}"#);
        });

        let client = client_for(&server);
        let params = [Param::new("name", "v1.1.0")];
        let response = client
            .request_raw(reqwest::Method::POST, "/projects/PROJ/versions", &params)
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        mock.assert();
    }

    #[tokio::test]
    async fn request_raw_delete_sends_form_urlencoded_body() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(DELETE)
                .path("/api/v2/issues/PROJ-1")
                .query_param("apiKey", "test-api-key")
                .header("content-type", "application/x-www-form-urlencoded")
                .form_urlencoded_tuple("notify", "false");
            then.status(200)
                .header("content-type", "application/json")
                .body(r#"{"id":1}"#);
        });

        let client = client_for(&server);
        let params = [Param::new("notify", "false")];
        let response = client
            .request_raw(reqwest::Method::DELETE, "/issues/PROJ-1", &params)
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        mock.assert();
    }

    #[tokio::test]
    async fn request_raw_preserves_repeated_keys() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-api-key")
                .query_param("statusId[]", "1")
                .query_param("statusId[]", "2");
            then.status(200)
                .header("content-type", "application/json")
                .body("[]");
        });

        let client = client_for(&server);
        let params = [Param::new("statusId[]", "1"), Param::new("statusId[]", "2")];
        client
            .request_raw(reqwest::Method::GET, "/issues", &params)
            .await
            .unwrap();
        mock.assert();
    }

    #[tokio::test]
    async fn request_raw_rejects_path_outside_api_v2() {
        let client = client_for_base("http://127.0.0.1:1");

        for path in [
            "/%2e%2e/%2e%2e/evil",
            "\\..\\..\\evil",
            "https://evil.example/users",
            "//evil.example/users",
        ] {
            let err = client
                .request_raw(reqwest::Method::GET, path, &[])
                .await
                .unwrap_err();
            assert_eq!(
                err.code(),
                "invalid_request",
                "path {path:?} returned {}",
                err.code()
            );
            assert!(
                err.message
                    .contains("API のパスが /api/v2/ の外を指しています")
            );
        }
    }

    #[tokio::test]
    async fn request_raw_accepts_percent_encoded_path_within_base() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/files/metadata/%E8%A8%AD%E8%A8%88")
                .query_param("apiKey", "test-api-key");
            then.status(200)
                .header("content-type", "application/json")
                .body("[]");
        });

        let client = client_for(&server);
        let response = client
            .request_raw(
                reqwest::Method::GET,
                "/projects/PROJ/files/metadata/設計",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        mock.assert();
    }

    #[tokio::test]
    async fn request_raw_does_not_reject_valid_path_before_network() {
        let client = client_for_base("http://127.0.0.1:1");
        let err = client
            .request_raw(reqwest::Method::GET, "/users", &[])
            .await
            .unwrap_err();
        assert_ne!(err.code(), "invalid_request");
    }
}
