mod api_error;
mod comment;
mod issue_query;
mod issue_write;

pub(crate) use comment::{CommentQuery, CommentWrite};
pub(crate) use issue_query::IssueQuery;
pub(crate) use issue_write::{CustomFieldValues, IssueWrite};

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::{Client, Method, StatusCode, Url};
use serde::de::DeserializeOwned;
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::error::{BalomaError, ErrorKind};
use crate::issue_key::IssueKey;
use crate::logging;
use crate::models::{
    Attachment, Category, Comment, CustomFieldDefinition, Issue, IssueType, Priority, Project,
    Resolution, Status, Team, UploadedAttachment, User, Version,
};
use crate::secrets::{ApiKey, mask_secrets};
use crate::space::SpaceHost;

const MAX_CONCURRENT_REQUESTS: usize = 4;
const CONNECT_TIMEOUT_SECS: u64 = 10;
const REQUEST_TIMEOUT_SECS: u64 = 60;
const MAX_RATE_LIMIT_WAIT_SECS: u64 = 90;

/// 書き込みを送ったあとで通信が切れたときのヒント
const WRITE_UNKNOWN_HINT: &str = "送信のあとで通信が切れたため、書き込まれたかどうか分かりません。書き込まれているかもしれないので、再実行する前に結果を確かめてください";

/// API のパス指定に関するヒント文言。
pub(crate) const API_PATH_HINT: &str = "/api/v2/ からの相対パスで指定してください。例: /users";

static REQUEST_SEMAPHORE: Semaphore = Semaphore::const_new(MAX_CONCURRENT_REQUESTS);

/// 同時実行セマフォの permit を本文消費完了まで保持する HTTP レスポンス。
pub(crate) struct HeldResponse {
    _permit: SemaphorePermit<'static>,
    inner: reqwest::Response,
}

/// reqwest の Response の Debug は API キー入りの URL を含むので出さない
impl std::fmt::Debug for HeldResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldResponse")
            .field("status", &self.inner.status())
            .finish_non_exhaustive()
    }
}

impl HeldResponse {
    pub(crate) fn is_json(&self) -> bool {
        self.inner
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("application/json"))
    }

    async fn json<T: DeserializeOwned>(self) -> Result<T, BalomaError> {
        self.inner.json().await.map_err(|e| {
            BalomaError::internal_error(describe_reqwest_error("レスポンスの解析に失敗しました", e))
        })
    }

    pub(crate) async fn bytes(self) -> Result<bytes::Bytes, BalomaError> {
        self.inner.bytes().await.map_err(|e| {
            BalomaError::network_error(describe_reqwest_error(
                "レスポンスの読み取りに失敗しました",
                e,
            ))
        })
    }

    pub(crate) async fn chunk(&mut self) -> Result<Option<bytes::Bytes>, BalomaError> {
        self.inner.chunk().await.map_err(|e| {
            BalomaError::network_error(describe_reqwest_error(
                "添付ファイルのダウンロードに失敗しました",
                e,
            ))
        })
    }
}

/// api コマンドで使える HTTP メソッド
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApiMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl ApiMethod {
    fn to_reqwest(self) -> Method {
        match self {
            Self::Get => Method::GET,
            Self::Post => Method::POST,
            Self::Put => Method::PUT,
            Self::Patch => Method::PATCH,
            Self::Delete => Method::DELETE,
        }
    }
}

/// クエリ文字列とフォームボディの両方で使う HTTP パラメータ。
#[derive(Debug, Clone)]
pub(crate) struct Param {
    pub key: String,
    pub value: String,
}

impl Param {
    pub(crate) fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// レート制限で待機する直前に、待機秒数を受け取って呼ばれる。
pub(crate) type RateLimitNotice = Arc<dyn Fn(u64) + Send + Sync>;

#[derive(Clone)]
pub(crate) struct BacklogClient {
    http: Client,
    base_url: Url,
    /// ログに記録するスペース
    space: SpaceHost,
    api_key: ApiKey,
    rate_limit_notice: Option<RateLimitNotice>,
}

impl std::fmt::Debug for BacklogClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BacklogClient")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl BacklogClient {
    /// スペースのクライアント。接続は https 固定。
    pub(crate) fn for_space(host: &SpaceHost, api_key: &ApiKey) -> Result<Self, BalomaError> {
        Self::connect(&host.base_url(), host.clone(), api_key)
    }

    /// 接続先を URL で指定する。単体テストのモックサーバー(http)用。
    #[cfg(test)]
    pub(crate) fn new(space_url: &str, api_key: &ApiKey) -> Result<Self, BalomaError> {
        let authority = space_url
            .split_once("://")
            .map_or(space_url, |(_, rest)| rest);
        Self::connect(space_url, SpaceHost::parse_input(authority)?, api_key)
    }

    fn connect(space_url: &str, space: SpaceHost, api_key: &ApiKey) -> Result<Self, BalomaError> {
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
            space,
            api_key: api_key.clone(),
            rate_limit_notice: None,
        })
    }

    pub(crate) fn with_rate_limit_notice(mut self, notice: RateLimitNotice) -> Self {
        self.rate_limit_notice = Some(notice);
        self
    }

    pub(crate) async fn get_myself(&self) -> Result<User, BalomaError> {
        self.get("users/myself").await
    }

    pub(crate) async fn get_projects(&self) -> Result<Vec<Project>, BalomaError> {
        self.get("projects").await
    }

    pub(crate) async fn get_project(
        &self,
        project_key_or_id: &str,
    ) -> Result<Project, BalomaError> {
        let path = format!("projects/{project_key_or_id}");
        self.get(&path).await
    }

    pub(crate) async fn get_project_statuses(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<Status>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/statuses");
        self.get(&path).await
    }

    pub(crate) async fn get_project_users(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<User>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/users");
        self.get(&path).await
    }

    pub(crate) async fn get_project_teams(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<Team>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/teams");
        self.get(&path).await
    }

    pub(crate) async fn get_project_issue_types(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<IssueType>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/issueTypes");
        self.get(&path).await
    }

    pub(crate) async fn get_project_categories(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<Category>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/categories");
        self.get(&path).await
    }

    pub(crate) async fn get_project_versions(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<Version>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/versions");
        self.get(&path).await
    }

    pub(crate) async fn get_project_custom_fields(
        &self,
        project_key_or_id: &str,
    ) -> Result<Vec<CustomFieldDefinition>, BalomaError> {
        let path = format!("projects/{project_key_or_id}/customFields");
        self.get(&path).await
    }

    pub(crate) async fn get_priorities(&self) -> Result<Vec<Priority>, BalomaError> {
        self.get("priorities").await
    }

    pub(crate) async fn get_resolutions(&self) -> Result<Vec<Resolution>, BalomaError> {
        self.get("resolutions").await
    }

    pub(crate) async fn get_issues(&self, query: &IssueQuery) -> Result<Vec<Issue>, BalomaError> {
        self.get_with_query("issues", &query.to_params()).await
    }

    pub(crate) async fn get_issue(&self, issue_key: &IssueKey) -> Result<Issue, BalomaError> {
        let path = format!("issues/{issue_key}");
        self.get(&path).await
    }

    pub(crate) async fn get_issue_by_id(&self, issue_id: u64) -> Result<Issue, BalomaError> {
        let path = format!("issues/{issue_id}");
        self.get(&path).await
    }

    pub(crate) async fn get_issue_comments(
        &self,
        issue_key: &IssueKey,
        query: CommentQuery,
    ) -> Result<Vec<Comment>, BalomaError> {
        let path = format!("issues/{issue_key}/comments");
        self.get_with_query(&path, &query.to_params()).await
    }

    pub(crate) async fn get_issue_attachments(
        &self,
        issue_key: &IssueKey,
    ) -> Result<Vec<Attachment>, BalomaError> {
        let path = format!("issues/{issue_key}/attachments");
        self.get(&path).await
    }

    pub(crate) async fn download_issue_attachment(
        &self,
        issue_key: &IssueKey,
        attachment_id: u64,
    ) -> Result<HeldResponse, BalomaError> {
        let path = format!("issues/{issue_key}/attachments/{attachment_id}");
        let url = self.build_url(&path, &[])?;
        self.dispatch(Method::GET, &url, &Body::None).await
    }

    /// 汎用 api コマンド用。任意のパスとメソッドでリクエストする。
    /// GET はパラメータをクエリ文字列に、それ以外はフォームボディ
    /// (application/x-www-form-urlencoded)に載せる。
    pub(crate) async fn request_raw(
        &self,
        method: ApiMethod,
        path: &str,
        params: &[Param],
    ) -> Result<HeldResponse, BalomaError> {
        let method = method.to_reqwest();
        let (query, body) = if method == Method::GET {
            (params, Body::None)
        } else {
            (&[][..], Body::Form(params))
        };
        let url = self.build_url(path, query)?;
        self.ensure_api_url_within_base(&url, path)?;
        self.dispatch(method, &url, &body).await
    }

    pub(crate) async fn create_issue(&self, issue: &IssueWrite) -> Result<Issue, BalomaError> {
        self.post_form("issues", &issue.to_params()).await
    }

    pub(crate) async fn update_issue(
        &self,
        issue_key: &IssueKey,
        issue: &IssueWrite,
    ) -> Result<Issue, BalomaError> {
        let path = format!("issues/{issue_key}");
        self.patch_form(&path, &issue.to_params()).await
    }

    pub(crate) async fn add_comment(
        &self,
        issue_key: &IssueKey,
        comment: &CommentWrite,
    ) -> Result<Comment, BalomaError> {
        let path = format!("issues/{issue_key}/comments");
        self.post_form(&path, &comment.to_params()).await
    }

    /// 新しい順に `count` 件
    pub(crate) async fn get_recent_comments(
        &self,
        issue_key: &IssueKey,
        count: u32,
    ) -> Result<Vec<Comment>, BalomaError> {
        let path = format!("issues/{issue_key}/comments");
        self.get_with_query(&path, &comment::recent_params(count))
            .await
    }

    pub(crate) async fn get_comment(
        &self,
        issue_key: &IssueKey,
        comment_id: u64,
    ) -> Result<Comment, BalomaError> {
        let path = format!("issues/{issue_key}/comments/{comment_id}");
        self.get(&path).await
    }

    pub(crate) async fn update_comment_content(
        &self,
        issue_key: &IssueKey,
        comment_id: u64,
        content: &str,
    ) -> Result<Comment, BalomaError> {
        let path = format!("issues/{issue_key}/comments/{comment_id}");
        self.patch_form(&path, &comment::content_params(content))
            .await
    }

    pub(crate) async fn add_comment_notification(
        &self,
        issue_key: &IssueKey,
        comment_id: u64,
        notified_user_ids: &[u64],
    ) -> Result<Comment, BalomaError> {
        let path = format!("issues/{issue_key}/comments/{comment_id}/notifications");
        self.post_form(&path, &comment::notified_user_params(notified_user_ids))
            .await
    }

    pub(crate) async fn upload_attachment(
        &self,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<UploadedAttachment, BalomaError> {
        self.request_json(
            Method::POST,
            "space/attachment",
            &[],
            Body::Upload { file_name, bytes },
        )
        .await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, BalomaError> {
        self.get_with_query(path, &[]).await
    }

    async fn get_with_query<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[Param],
    ) -> Result<T, BalomaError> {
        self.request_json(Method::GET, path, params, Body::None)
            .await
    }

    async fn post_form<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[Param],
    ) -> Result<T, BalomaError> {
        self.request_json(Method::POST, path, &[], Body::Form(params))
            .await
    }

    async fn patch_form<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[Param],
    ) -> Result<T, BalomaError> {
        self.request_json(Method::PATCH, path, &[], Body::Form(params))
            .await
    }

    async fn request_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[Param],
        body: Body<'_>,
    ) -> Result<T, BalomaError> {
        let url = self.build_url(path, query)?;
        let response = self.dispatch(method, &url, &body).await?;
        let written = body.is_write();
        response.json::<T>().await.map_err(|err| {
            if written {
                BalomaError {
                    kind: ErrorKind::AlreadyWritten,
                    ..err
                }
            } else {
                err
            }
        })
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

    /// 送信して、2xx 以外は Backlog のエラーに写して返す。
    async fn dispatch(
        &self,
        method: Method,
        url: &Url,
        body: &Body<'_>,
    ) -> Result<HeldResponse, BalomaError> {
        let response = self.send(&method, url, body).await?;
        if response.inner.status().is_success() {
            return Ok(response);
        }
        Err(api_error(response.inner).await)
    }

    /// 429 のときは 1 回だけ待って再送する。待機が上限を超える場合や再送も 429 の場合はエラーにする。
    async fn send(
        &self,
        method: &Method,
        url: &Url,
        body: &Body<'_>,
    ) -> Result<HeldResponse, BalomaError> {
        let permit = REQUEST_SEMAPHORE
            .acquire()
            .await
            .map_err(|_| BalomaError::internal_error("リクエストの同時実行制限で失敗しました"))?;

        let path = url.path();
        let mut retried = false;
        loop {
            let started = Instant::now();
            let response = body
                .apply(self.http.request(method.clone(), url.clone()))?
                .send()
                .await
                .map_err(|e| {
                    let prefix = if retried {
                        "再試行リクエストに失敗しました"
                    } else if e.is_timeout() || e.is_connect() {
                        "Backlog API に接続できません"
                    } else {
                        "リクエストに失敗しました"
                    };
                    let unsent = e.is_connect();
                    let message = describe_reqwest_error(prefix, e);
                    logging::log_http_failure(
                        self.space.as_str(),
                        method.as_str(),
                        path,
                        started.elapsed(),
                        &message,
                    );
                    let mut err = BalomaError::network_error(message);
                    if body.is_write() && !unsent {
                        err.hint = Some(WRITE_UNKNOWN_HINT.to_string());
                    }
                    err
                })?;
            logging::log_http_response(
                self.space.as_str(),
                method.as_str(),
                path,
                response.status().as_u16(),
                started.elapsed(),
            );

            if response.status() != StatusCode::TOO_MANY_REQUESTS {
                return Ok(HeldResponse {
                    _permit: permit,
                    inner: response,
                });
            }

            let wait_secs = rate_limit_wait_secs(response.headers());
            if retried || wait_secs > MAX_RATE_LIMIT_WAIT_SECS {
                return Err(api_error(response).await);
            }

            if let Some(notice) = &self.rate_limit_notice {
                notice(wait_secs);
            }
            tracing::info!(wait_secs, "rate limit wait");
            tokio::time::sleep(Duration::from_secs(wait_secs)).await;
            tracing::debug!(method = method.as_str(), path, "retrying after rate limit");
            retried = true;
        }
    }
}

/// リクエストボディの種類。再送のたびに組み立て直す。
enum Body<'a> {
    None,
    Form(&'a [Param]),
    Upload { file_name: &'a str, bytes: Vec<u8> },
}

impl Body<'_> {
    /// 課題やコメントへの書き込み。添付のアップロードは一時的な登録なので含めない
    fn is_write(&self) -> bool {
        matches!(self, Body::Form(_))
    }

    fn apply(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, BalomaError> {
        match self {
            Body::None => Ok(builder),
            Body::Form(params) => {
                let pairs: Vec<(&str, &str)> = params
                    .iter()
                    .map(|p| (p.key.as_str(), p.value.as_str()))
                    .collect();
                Ok(builder.form(&pairs))
            }
            Body::Upload { file_name, bytes } => {
                let part = reqwest::multipart::Part::bytes(bytes.clone())
                    .file_name(file_name.to_string())
                    .mime_str("application/octet-stream")
                    .map_err(|e| {
                        BalomaError::internal_error(format!(
                            "multipart パートの構築に失敗しました: {e}"
                        ))
                    })?;
                Ok(builder.multipart(reqwest::multipart::Form::new().part("file", part)))
            }
        }
    }
}

async fn api_error(response: reqwest::Response) -> BalomaError {
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    api_error::from_response(status, &body)
}

fn rate_limit_wait_secs(headers: &reqwest::header::HeaderMap) -> u64 {
    headers
        .get("X-RateLimit-Reset")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(MAX_RATE_LIMIT_WAIT_SECS, seconds_until)
}

fn describe_reqwest_error(prefix: &str, e: reqwest::Error) -> String {
    let e = e.without_url();
    mask_secrets(&format!("{prefix}: {e}"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::http_base_url;
    use httpmock::prelude::*;

    fn client_for(server: &MockServer) -> BacklogClient {
        BacklogClient::new(&http_base_url(server), &ApiKey::new("test-api-key")).unwrap()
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

        let notified = Arc::new(AtomicUsize::new(0));
        let notified_clone = notified.clone();
        let client = client_for(&server).with_rate_limit_notice(Arc::new(move |_| {
            notified_clone.fetch_add(1, Ordering::SeqCst);
        }));
        let user = client.get_myself().await.unwrap();
        assert_eq!(user.user_id.as_deref(), Some("retry"));
        assert_eq!(call_count.load(Ordering::SeqCst), 2);
        assert_eq!(notified.load(Ordering::SeqCst), 1);
        mock.assert_calls(2);
    }

    #[tokio::test]
    async fn fails_when_retry_is_also_rate_limited() {
        let server = MockServer::start();
        let reset = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 1;
        let mock = server.mock(|when, then| {
            when.method(GET).path("/api/v2/users/myself");
            then.status(429)
                .header("X-RateLimit-Reset", reset.to_string())
                .header("content-type", "application/json")
                .body(r#"{"errors":[{"message":"too many","code":13,"moreInfo":""}]}"#);
        });

        let err = client_for(&server).get_myself().await.unwrap_err();
        assert_eq!(err.code(), "rate_limited");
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
        let query = IssueQuery {
            project_id: Some(1),
            status_ids: vec![1, 2],
            count: Some(20),
            ..Default::default()
        };
        let issues = client.get_issues(&query).await.unwrap();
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
        let write = IssueWrite {
            project_id: Some(1),
            summary: Some("件名".to_string()),
            custom_fields: vec![CustomFieldValues {
                id: 1,
                values: vec!["a".to_string(), "a".to_string()],
            }],
            attachment_ids: vec![100, 100],
            ..Default::default()
        };
        let issue = client.create_issue(&write).await.unwrap();
        assert_eq!(issue.issue_key.to_string(), "PROJ-1");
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

        let client = client_with_key(&http_base_url(&server), secret);
        let err = client.get_myself().await.unwrap_err();
        assert!(!err.message.contains(secret));
        mock.assert();
    }

    #[tokio::test]
    async fn unparsable_write_response_is_already_written() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-1");
            then.status(200)
                .header("content-type", "text/html")
                .body("<html>not json</html>");
        });

        let client = client_for(&server);
        let err = client
            .update_issue(&"PROJ-1".parse().unwrap(), &IssueWrite::default())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "already_written");
        assert_eq!(err.exit_code(), 8);
    }

    /// 要求を読んだあと応答せずに接続を閉じるサーバー
    async fn closing_server() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                drop(socket);
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn connection_lost_after_sending_a_write_says_it_may_be_written() {
        let client = client_for_base(&closing_server().await);
        let err = client
            .update_issue(&"PROJ-1".parse().unwrap(), &IssueWrite::default())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "network_error");
        assert_eq!(err.exit_code(), 7);
        assert_eq!(err.hint.as_deref(), Some(WRITE_UNKNOWN_HINT));

        let err = client.get_myself().await.unwrap_err();
        assert_eq!(err.code(), "network_error");
        assert_ne!(err.hint.as_deref(), Some(WRITE_UNKNOWN_HINT));
    }

    #[tokio::test]
    async fn unreachable_server_does_not_say_a_write_may_be_written() {
        let client = client_for_base("http://127.0.0.1:1");
        let err = client
            .update_issue(&"PROJ-1".parse().unwrap(), &IssueWrite::default())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "network_error");
        assert_ne!(err.hint.as_deref(), Some(WRITE_UNKNOWN_HINT));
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
            .request_raw(ApiMethod::Get, "/issues", &params)
            .await
            .unwrap();
        assert!(response.is_json());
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
            .request_raw(ApiMethod::Post, "/projects/PROJ/versions", &params)
            .await
            .unwrap();
        assert!(response.is_json());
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
            .request_raw(ApiMethod::Delete, "/issues/PROJ-1", &params)
            .await
            .unwrap();
        assert!(response.is_json());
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
            .request_raw(ApiMethod::Get, "/issues", &params)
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
                .request_raw(ApiMethod::Get, path, &[])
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
            .request_raw(ApiMethod::Get, "/projects/PROJ/files/metadata/設計", &[])
            .await
            .unwrap();
        assert!(response.is_json());
        mock.assert();
    }

    #[tokio::test]
    async fn body_read_failure_does_not_leak_api_key() {
        use std::io::{Read, Write};

        let secret = "body-read-secret-key";
        // Content-Length より短い本文を送って接続を閉じ、本文の読み取りを失敗させる
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).unwrap();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
                    .unwrap();
            }
        });

        let client = client_with_key(&base_url, secret);

        let response = client
            .request_raw(ApiMethod::Get, "/space/image", &[])
            .await
            .unwrap();
        let err = response.bytes().await.unwrap_err();
        assert_eq!(err.code(), "network_error");
        assert!(
            err.message
                .starts_with("レスポンスの読み取りに失敗しました")
        );
        assert!(!err.message.contains(secret), "{}", err.message);

        let mut response = client
            .request_raw(ApiMethod::Get, "/space/image", &[])
            .await
            .unwrap();
        let err = loop {
            match response.chunk().await {
                Ok(Some(_)) => {}
                Ok(None) => panic!("本文の読み取りが成功した"),
                Err(err) => break err,
            }
        };
        assert!(!err.message.contains(secret), "{}", err.message);
        server.join().unwrap();
    }

    #[tokio::test]
    async fn request_raw_does_not_reject_valid_path_before_network() {
        let client = client_for_base("http://127.0.0.1:1");
        let err = client
            .request_raw(ApiMethod::Get, "/users", &[])
            .await
            .unwrap_err();
        assert_ne!(err.code(), "invalid_request");
    }
}
