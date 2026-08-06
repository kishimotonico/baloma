use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::try_join_all;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use crate::client::{
    BacklogClient, Param, filename_from_content_disposition, sanitize_download_filename,
};
use crate::config::{self, Config, LoadedConfig};
use crate::error::BalomaError;
use crate::models::{Attachment, Comment, Issue, User};
use crate::resolver::Resolver;

const PAGE_SIZE: u32 = 100;
const MAX_COUNT: u32 = 100;
const DEFAULT_COUNT: u32 = 20;

const ISSUE_NOT_FOUND_HINT: &str =
    "課題キーを確認するか、baloma issue list で一覧を確認してください";

/// client の汎用エラー(「対象が見つかりません」)を、課題キーの分かる
/// メッセージに差し替える。文脈を知っているのはこの層だけなので、ここで補う。
fn with_issue_context(err: BalomaError, issue_key: &str) -> BalomaError {
    if err.code == "not_found" {
        err.with_message_and_hint(
            format!("課題が見つかりません: {issue_key}"),
            Some(ISSUE_NOT_FOUND_HINT.to_string()),
        )
    } else {
        err
    }
}

pub struct Service {
    client: BacklogClient,
    resolver: Resolver,
    loaded: LoadedConfig,
}

#[derive(Debug, Clone)]
pub struct IssueListInput {
    pub project: Option<String>,
    pub statuses: Vec<String>,
    pub assignees: Vec<String>,
    pub keyword: Option<String>,
    pub count: u32,
    pub all: bool,
}

#[derive(Debug, Clone)]
pub struct IssueListResult {
    pub issues: Vec<Issue>,
    pub count: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone)]
pub struct CommentListInput {
    pub issue_key: String,
    pub count: u32,
    pub all: bool,
}

#[derive(Debug, Clone)]
pub struct CommentListResult {
    pub comments: Vec<Comment>,
    pub count: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone)]
pub struct AttachmentListInput {
    pub issue_key: String,
}

#[derive(Debug, Clone)]
pub struct AttachmentListResult {
    pub attachments: Vec<Attachment>,
    pub count: usize,
}

#[derive(Debug, Clone)]
pub struct AttachmentDownloadInput {
    pub issue_key: String,
    pub all: bool,
    pub ids: Vec<u64>,
    pub names: Vec<String>,
    pub output_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct DownloadedAttachment {
    pub id: u64,
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct AttachmentDownloadResult {
    pub files: Vec<DownloadedAttachment>,
    pub count: usize,
}

/// 保存ファイル名の付け方。呼び出し側の用途で切り替える。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentNaming {
    /// 元のファイル名そのまま(attach download 用)
    Plain,
    /// `<添付ID>_<元の名前>`(export 用。同名衝突を防ぐ)
    PrefixedWithId,
}

impl Service {
    pub fn from_config() -> Result<Self, BalomaError> {
        let loaded = config::load()?;
        if !loaded.is_credentials_configured() {
            return Err(BalomaError::config_missing());
        }

        Self::from_loaded(loaded)
    }

    pub fn with_credentials(
        space_url: String,
        api_key: String,
        default_project: Option<String>,
    ) -> Result<Self, BalomaError> {
        let loaded = LoadedConfig {
            config: Config {
                space_url: Some(space_url),
                api_key: Some(api_key),
                default_project,
            },
            space_url_source: None,
            api_key_source: None,
            default_project_source: None,
        };
        Self::from_loaded(loaded)
    }

    fn from_loaded(loaded: LoadedConfig) -> Result<Self, BalomaError> {
        let space_url = loaded.config.space_url.as_deref().unwrap();
        let api_key = loaded.config.api_key.as_deref().unwrap();
        let client = BacklogClient::new(space_url, api_key)?;
        let resolver = Resolver::new(client.clone());

        Ok(Self {
            client,
            resolver,
            loaded,
        })
    }

    pub fn loaded(&self) -> &LoadedConfig {
        &self.loaded
    }

    pub async fn current_user(&self) -> Result<User, BalomaError> {
        self.client.get_myself().await
    }

    pub fn space_url(&self) -> &str {
        self.loaded.config.space_url.as_deref().unwrap()
    }

    pub fn resolve_project_key(&self, project: Option<String>) -> Result<String, BalomaError> {
        match project {
            Some(key) => Ok(key.to_uppercase()),
            None => self
                .loaded
                .config
                .default_project
                .clone()
                .map(|p| p.to_uppercase())
                .ok_or_else(BalomaError::project_required),
        }
    }

    pub async fn list_issues(&self, input: IssueListInput) -> Result<IssueListResult, BalomaError> {
        let project_key = self.resolve_project_key(input.project)?;
        let project_id = self.resolver.resolve_project_id(&project_key).await?;

        let mut params: Vec<Param> = vec![Param::new("projectId[]", project_id.to_string())];

        for status_name in &input.statuses {
            let status_id = self
                .resolver
                .resolve_status_id(&project_key, status_name)
                .await?;
            params.push(Param::new("statusId[]", status_id.to_string()));
        }

        for assignee in &input.assignees {
            let assignee_id = self
                .resolver
                .resolve_assignee_id(&project_key, assignee)
                .await?;
            params.push(Param::new("assigneeId[]", assignee_id.to_string()));
        }

        if let Some(keyword) = &input.keyword {
            params.push(Param::new("keyword", keyword.clone()));
        }

        let count = clamp_count(input.count);

        if input.all {
            let issues = self.fetch_all_issues(&params).await?;
            let total = issues.len();
            return Ok(IssueListResult {
                issues,
                count: total,
                has_more: false,
            });
        }

        let request_count = count + 1;
        params.push(Param::new("count", request_count.to_string()));
        params.push(Param::new("offset", "0"));

        let fetched = self.client.get_issues(&params).await?;
        let has_more = fetched.len() > count as usize;
        let issues: Vec<Issue> = fetched.into_iter().take(count as usize).collect();
        let displayed = issues.len();

        Ok(IssueListResult {
            issues,
            count: displayed,
            has_more,
        })
    }

    async fn fetch_all_issues(&self, base_params: &[Param]) -> Result<Vec<Issue>, BalomaError> {
        let mut all = Vec::new();
        let mut offset = 0u32;

        loop {
            let mut params = base_params.to_vec();
            params.push(Param::new("count", PAGE_SIZE.to_string()));
            params.push(Param::new("offset", offset.to_string()));

            let batch = self.client.get_issues(&params).await?;
            let batch_len = batch.len();
            all.extend(batch);

            if batch_len < PAGE_SIZE as usize {
                break;
            }
            offset += PAGE_SIZE;
        }

        Ok(all)
    }

    pub async fn get_issue(&self, issue_key: &str) -> Result<Issue, BalomaError> {
        self.client
            .get_issue(issue_key)
            .await
            .map_err(|err| with_issue_context(err, issue_key))
    }

    pub async fn list_comments(
        &self,
        input: CommentListInput,
    ) -> Result<CommentListResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        let count = clamp_count(input.count);

        if input.all {
            let comments = self.fetch_all_comments(&issue_key).await?;
            let total = comments.len();
            return Ok(CommentListResult {
                comments,
                count: total,
                has_more: false,
            });
        }

        let request_count = count + 1;
        let params = vec![
            Param::new("order", "asc"),
            Param::new("count", request_count.to_string()),
        ];

        let fetched = self
            .client
            .get_issue_comments(&issue_key, &params)
            .await
            .map_err(|err| with_issue_context(err, &issue_key))?;
        let has_more = fetched.len() > count as usize;
        let comments: Vec<Comment> = fetched.into_iter().take(count as usize).collect();
        let displayed = comments.len();

        Ok(CommentListResult {
            comments,
            count: displayed,
            has_more,
        })
    }

    pub async fn fetch_all_comments(&self, issue_key: &str) -> Result<Vec<Comment>, BalomaError> {
        let mut all: Vec<Comment> = Vec::new();
        let mut min_id: Option<u64> = None;

        loop {
            let mut params = vec![
                Param::new("order", "asc"),
                Param::new("count", PAGE_SIZE.to_string()),
            ];
            if let Some(id) = min_id {
                params.push(Param::new("minId", id.to_string()));
            }

            let batch = self
                .client
                .get_issue_comments(issue_key, &params)
                .await
                .map_err(|err| with_issue_context(err, issue_key))?;
            let batch_len = batch.len();
            if batch_len == 0 {
                break;
            }

            // minId が下限を含むか含まないかは API リファレンスに明記がない。
            // 直前ページの最終 ID をそのまま渡し、取得済みの ID を落として重複と
            // 取りこぼしのどちらも防ぐ。
            let last_id = batch[batch_len - 1].id;
            match min_id {
                Some(boundary) => all.extend(batch.into_iter().filter(|c| c.id > boundary)),
                None => all.extend(batch),
            }

            if batch_len < PAGE_SIZE as usize {
                break;
            }
            // 境界が進まないなら同じページを取り続けることになるので打ち切る
            if min_id.is_some_and(|boundary| last_id <= boundary) {
                break;
            }
            min_id = Some(last_id);
        }

        Ok(all)
    }

    pub async fn list_attachments(
        &self,
        input: AttachmentListInput,
    ) -> Result<AttachmentListResult, BalomaError> {
        let attachments = self.fetch_issue_attachments(&input.issue_key).await?;
        let count = attachments.len();
        Ok(AttachmentListResult { attachments, count })
    }

    pub(crate) async fn fetch_issue_attachments(
        &self,
        issue_key: &str,
    ) -> Result<Vec<Attachment>, BalomaError> {
        self.client
            .get_issue_attachments(issue_key)
            .await
            .map_err(|err| with_issue_context(err, issue_key))
    }

    pub(crate) async fn download_issue_attachments(
        &self,
        issue_key: &str,
        output_dir: &Path,
        attachments: &[Attachment],
        naming: AttachmentNaming,
    ) -> Result<Vec<DownloadedAttachment>, BalomaError> {
        if attachments.is_empty() {
            return Ok(Vec::new());
        }

        tokio::fs::create_dir_all(output_dir).await.map_err(|e| {
            BalomaError::internal_error(format!(
                "保存先ディレクトリを作成できません: {} ({e})",
                output_dir.display()
            ))
        })?;

        let claimed = Arc::new(Mutex::new(HashSet::<String>::new()));
        let output_dir = output_dir.to_path_buf();
        let client = self.client.clone();
        let issue_key = issue_key.to_string();

        try_join_all(attachments.iter().cloned().map(|attachment| {
            let issue_key = issue_key.clone();
            let output_dir = output_dir.clone();
            let client = client.clone();
            let claimed = claimed.clone();
            async move {
                download_attachment(
                    &client,
                    &issue_key,
                    &output_dir,
                    attachment,
                    naming,
                    claimed,
                )
                .await
            }
        }))
        .await
    }

    pub async fn download_attachments(
        &self,
        input: AttachmentDownloadInput,
    ) -> Result<AttachmentDownloadResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        let all_attachments = self.fetch_issue_attachments(&issue_key).await?;

        let selected = select_attachments(&all_attachments, &input)?;
        if selected.is_empty() {
            return Ok(AttachmentDownloadResult {
                files: Vec::new(),
                count: 0,
            });
        }

        let files = self
            .download_issue_attachments(
                &issue_key,
                &input.output_dir,
                &selected,
                AttachmentNaming::Plain,
            )
            .await?;

        let count = files.len();
        Ok(AttachmentDownloadResult { files, count })
    }
}

fn clamp_count(count: u32) -> u32 {
    count.clamp(1, MAX_COUNT)
}

pub(crate) fn select_attachments(
    all: &[Attachment],
    input: &AttachmentDownloadInput,
) -> Result<Vec<Attachment>, BalomaError> {
    if input.all {
        return Ok(all.to_vec());
    }

    let mut selected = Vec::new();
    let mut seen_ids = HashSet::new();

    for id in &input.ids {
        let attachment = all
            .iter()
            .find(|a| a.id == *id)
            .ok_or_else(|| BalomaError::attachment_not_found_by_id(*id))?;
        if seen_ids.insert(attachment.id) {
            selected.push(attachment.clone());
        }
    }

    for name in &input.names {
        let matches: Vec<_> = all.iter().filter(|a| a.name == *name).collect();
        match matches.len() {
            0 => {
                let candidates: Vec<String> = all.iter().map(|a| a.name.clone()).collect();
                return Err(BalomaError::attachment_not_found_by_name(name, &candidates));
            }
            1 => {
                let attachment = matches[0];
                if seen_ids.insert(attachment.id) {
                    selected.push(attachment.clone());
                }
            }
            _ => {
                let ids: Vec<u64> = matches.iter().map(|a| a.id).collect();
                return Err(BalomaError::attachment_ambiguous_by_name(name, &ids));
            }
        }
    }

    Ok(selected)
}

async fn download_attachment(
    client: &BacklogClient,
    issue_key: &str,
    output_dir: &Path,
    attachment: Attachment,
    naming: AttachmentNaming,
    claimed: Arc<Mutex<HashSet<String>>>,
) -> Result<DownloadedAttachment, BalomaError> {
    let response = client
        .download_issue_attachment(issue_key, attachment.id)
        .await?;

    let content_disposition = response
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok());

    let raw_filename = content_disposition
        .and_then(filename_from_content_disposition)
        .unwrap_or_else(|| attachment.name.clone());
    let sanitized = sanitize_download_filename(&raw_filename, attachment.id);
    let filename = match naming {
        AttachmentNaming::Plain => sanitized,
        AttachmentNaming::PrefixedWithId => format!("{}_{}", attachment.id, sanitized),
    };
    let path = output_dir.join(&filename);

    {
        let mut names = claimed.lock().await;
        // 並行ダウンロードで同じ名前になると、あとから書いたほうが前を静かに潰す
        let taken_in_batch = !names.insert(filename.clone());
        // attach download は保存先の既存ファイルも上書きしない
        let overwrites_existing = naming == AttachmentNaming::Plain && path.exists();
        if taken_in_batch || overwrites_existing {
            return Err(match naming {
                AttachmentNaming::Plain => BalomaError::file_already_exists(&path),
                // export は <添付ID>_<名前> なので本来は起こらず、起きたら baloma 側の不整合
                AttachmentNaming::PrefixedWithId => {
                    BalomaError::internal_error(format!("添付ファイル名が重複しました: {filename}"))
                }
            });
        }
    }

    let mut file = tokio::fs::File::create(&path).await.map_err(|e| {
        BalomaError::internal_error(format!(
            "ファイルを作成できません: {} ({e})",
            path.display()
        ))
    })?;

    let mut response = response;
    let mut size = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|e| {
        BalomaError::network_error(format!("添付ファイルのダウンロードに失敗しました: {e}"))
    })? {
        size += chunk.len() as u64;
        file.write_all(&chunk).await.map_err(|e| {
            BalomaError::internal_error(format!(
                "ファイルへの書き込みに失敗しました: {} ({e})",
                path.display()
            ))
        })?;
    }

    Ok(DownloadedAttachment {
        id: attachment.id,
        name: filename,
        path,
        size,
    })
}

pub fn default_count() -> u32 {
    DEFAULT_COUNT
}

#[cfg(test)]
mod tests {
    use httpmock::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::models::Attachment;

    static ENV_MUTEX: Mutex<()> = Mutex::const_new(());

    fn service_for(server: &MockServer) -> Service {
        Service::with_credentials(
            server.base_url(),
            "test-key".to_string(),
            Some("PROJ".to_string()),
        )
        .unwrap()
    }

    /// resolver のキャッシュパスは使用時に環境変数から解決されるため、
    /// テスト終了までロックを保持して環境変数の差し替えが他のテストと重ならないようにする。
    async fn service_with_isolated_cache(
        server: &MockServer,
    ) -> (
        Service,
        tempfile::TempDir,
        tokio::sync::MutexGuard<'static, ()>,
    ) {
        let guard = ENV_MUTEX.lock().await;
        let home = tempfile::tempdir().unwrap();
        unsafe {
            std::env::set_var("HOME", home.path());
            std::env::set_var("XDG_CONFIG_HOME", home.path().join("config"));
            std::env::set_var("XDG_CACHE_HOME", home.path().join("cache"));
        }
        let service = service_for(server);
        (service, home, guard)
    }

    fn project_mocks(server: &MockServer) {
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 1, "projectKey": "PROJ", "name": "Test"}));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/statuses")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 1, "projectId": 1, "name": "未対応"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/users")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 2, "userId": "yamada", "name": "山田太郎"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/issueTypes")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 1, "name": "タスク"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/customFields")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });
    }

    fn comment_json(id: u64) -> serde_json::Value {
        json!({
            "id": id,
            "content": format!("本文{id}"),
            "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
            "created": "2026-07-29T10:15:06Z",
            "updated": "2026-07-29T10:15:06Z",
        })
    }

    fn comment_batch(ids: &[u64]) -> Vec<serde_json::Value> {
        ids.iter().map(|id| comment_json(*id)).collect()
    }

    fn issue_json(key: &str, id: u64) -> serde_json::Value {
        json!({
            "id": id,
            "projectId": 1,
            "issueKey": key,
            "summary": format!("件名{id}"),
            "description": "",
            "issueType": { "id": 1, "name": "タスク" },
            "status": { "id": 1, "projectId": 1, "name": "未対応" },
            "priority": { "id": 3, "name": "中" },
            "assignee": null,
            "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
            "created": "2026-07-23T06:10:15Z",
            "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
            "updated": "2026-07-30T08:09:49Z",
        })
    }

    fn sample_attachments() -> Vec<Attachment> {
        vec![
            Attachment {
                id: 100,
                name: "design.png".to_string(),
                size: 100,
                created: None,
            },
            Attachment {
                id: 200,
                name: "spec.pdf".to_string(),
                size: 200,
                created: None,
            },
            Attachment {
                id: 300,
                name: "design.png".to_string(),
                size: 300,
                created: None,
            },
        ]
    }

    #[tokio::test]
    async fn fetch_all_comments_min_id_inclusive_no_duplicate() {
        // minId が下限を含む API でも境界 ID の重複が混入しない
        let server = MockServer::start();
        let service = service_for(&server);

        let page1_ids: Vec<u64> = (1..=100).collect();
        let page2_ids: Vec<u64> = (100..=199).collect();
        let page3_ids: Vec<u64> = (199..=205).collect();

        let page1_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .is_false(|req| {
                    req.uri()
                        .query()
                        .is_some_and(|q| q.split('&').any(|p| p.starts_with("minId=")))
                });
            then.status(200).json_body(json!(comment_batch(&page1_ids)));
        });

        let page2_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "100");
            then.status(200).json_body(json!(comment_batch(&page2_ids)));
        });

        let page3_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "199");
            then.status(200).json_body(json!(comment_batch(&page3_ids)));
        });

        let comments = service.fetch_all_comments("PROJ-123").await.unwrap();
        let ids: Vec<u64> = comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, (1..=205).collect::<Vec<u64>>());

        page1_mock.assert();
        page2_mock.assert();
        page3_mock.assert();
    }

    #[tokio::test]
    async fn fetch_all_comments_min_id_exclusive_no_gap() {
        // minId が下限を含まない API でも取りこぼしがない
        let server = MockServer::start();
        let service = service_for(&server);

        let page1_ids: Vec<u64> = (1..=100).collect();
        let page2_ids: Vec<u64> = (101..=200).collect();
        let page3_ids: Vec<u64> = (201..=250).collect();

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .is_false(|req| {
                    req.uri()
                        .query()
                        .is_some_and(|q| q.split('&').any(|p| p.starts_with("minId=")))
                });
            then.status(200).json_body(json!(comment_batch(&page1_ids)));
        });

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "100");
            then.status(200).json_body(json!(comment_batch(&page2_ids)));
        });

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "200");
            then.status(200).json_body(json!(comment_batch(&page3_ids)));
        });

        let comments = service.fetch_all_comments("PROJ-123").await.unwrap();
        let ids: Vec<u64> = comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, (1..=250).collect::<Vec<u64>>());
    }

    #[tokio::test]
    async fn fetch_all_comments_stops_when_second_page_under_page_size() {
        // 2ページ目が 100 件未満なら打ち切る
        let server = MockServer::start();
        let service = service_for(&server);

        let page1_ids: Vec<u64> = (1..=100).collect();
        let page2_ids: Vec<u64> = (101..=130).collect();

        let page1_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .is_false(|req| {
                    req.uri()
                        .query()
                        .is_some_and(|q| q.split('&').any(|p| p.starts_with("minId=")))
                });
            then.status(200).json_body(json!(comment_batch(&page1_ids)));
        });

        let page2_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "100");
            then.status(200).json_body(json!(comment_batch(&page2_ids)));
        });

        let comments = service.fetch_all_comments("PROJ-123").await.unwrap();
        assert_eq!(comments.len(), 130);

        page1_mock.assert();
        page2_mock.assert();
    }

    #[tokio::test]
    async fn fetch_all_comments_stops_on_empty_page() {
        // 0 件の応答なら即終了する
        let server = MockServer::start();
        let service = service_for(&server);

        let empty_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100");
            then.status(200).json_body(json!([]));
        });

        let comments = service.fetch_all_comments("PROJ-123").await.unwrap();
        assert!(comments.is_empty());
        empty_mock.assert();
    }

    #[tokio::test]
    async fn fetch_all_comments_stops_when_boundary_does_not_advance() {
        // 境界が進まない(同じページが返り続ける)とき無限ループせず打ち切る
        let server = MockServer::start();
        let service = service_for(&server);

        let page_ids: Vec<u64> = (1..=100).collect();

        let page1_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .is_false(|req| {
                    req.uri()
                        .query()
                        .is_some_and(|q| q.split('&').any(|p| p.starts_with("minId=")))
                });
            then.status(200).json_body(json!(comment_batch(&page_ids)));
        });

        let page2_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "100");
            then.status(200).json_body(json!(comment_batch(&page_ids)));
        });

        let comments = service.fetch_all_comments("PROJ-123").await.unwrap();
        let ids: Vec<u64> = comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, page_ids);

        page1_mock.assert();
        page2_mock.assert();
    }

    #[tokio::test]
    async fn list_issues_has_more_when_extra_item_returned() {
        // count+1 件返ると has_more=true で count 件に切り詰める
        let server = MockServer::start();
        project_mocks(&server);
        let (service, _home, _env_guard) = service_with_isolated_cache(&server).await;

        let issues: Vec<_> = (1..=21)
            .map(|i| issue_json(&format!("PROJ-{i}"), i as u64))
            .collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .query_param("projectId[]", "1")
                .query_param("count", "21")
                .query_param("offset", "0");
            then.status(200).json_body(json!(issues));
        });

        let result = service
            .list_issues(IssueListInput {
                project: Some("PROJ".to_string()),
                statuses: vec![],
                assignees: vec![],
                keyword: None,
                count: 20,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 20);
        assert!(result.has_more);
        assert_eq!(result.issues.len(), 20);
        mock.assert();
    }

    #[tokio::test]
    async fn list_issues_has_more_false_when_within_count() {
        // count 件以下なら has_more=false
        let server = MockServer::start();
        project_mocks(&server);
        let (service, _home, _env_guard) = service_with_isolated_cache(&server).await;

        let issues: Vec<_> = (1..=5)
            .map(|i| issue_json(&format!("PROJ-{i}"), i as u64))
            .collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .query_param("projectId[]", "1")
                .query_param("count", "21")
                .query_param("offset", "0");
            then.status(200).json_body(json!(issues));
        });

        let result = service
            .list_issues(IssueListInput {
                project: Some("PROJ".to_string()),
                statuses: vec![],
                assignees: vec![],
                keyword: None,
                count: 20,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 5);
        assert!(!result.has_more);
        assert_eq!(result.issues.len(), 5);
        mock.assert();
    }

    #[tokio::test]
    async fn list_comments_has_more_when_extra_item_returned() {
        // count+1 件返ると has_more=true で count 件に切り詰める
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=21).map(|i| comment_json(67880 + i as u64)).collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "21");
            then.status(200).json_body(json!(batch));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: "PROJ-123".to_string(),
                count: 20,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 20);
        assert!(result.has_more);
        assert_eq!(result.comments.len(), 20);
        mock.assert();
    }

    #[tokio::test]
    async fn list_comments_has_more_false_when_within_count() {
        // count 件以下なら has_more=false
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=5).map(|i| comment_json(i as u64)).collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "21");
            then.status(200).json_body(json!(batch));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: "PROJ-123".to_string(),
                count: 20,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 5);
        assert!(!result.has_more);
        assert_eq!(result.comments.len(), 5);
        mock.assert();
    }

    #[test]
    fn select_attachments_all_returns_every_attachment() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: "PROJ-123".to_string(),
            all: true,
            ids: vec![],
            names: vec![],
            output_dir: PathBuf::from("/tmp"),
        };

        let selected = select_attachments(&all, &input).unwrap();
        assert_eq!(selected.len(), 3);
    }

    #[test]
    fn select_attachments_by_id() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: "PROJ-123".to_string(),
            all: false,
            ids: vec![200],
            names: vec![],
            output_dir: PathBuf::from("/tmp"),
        };

        let selected = select_attachments(&all, &input).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, 200);
    }

    #[test]
    fn select_attachments_by_id_deduplicates() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: "PROJ-123".to_string(),
            all: false,
            ids: vec![100, 100],
            names: vec![],
            output_dir: PathBuf::from("/tmp"),
        };

        let selected = select_attachments(&all, &input).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, 100);
    }

    #[test]
    fn select_attachments_by_name() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: "PROJ-123".to_string(),
            all: false,
            ids: vec![],
            names: vec!["spec.pdf".to_string()],
            output_dir: PathBuf::from("/tmp"),
        };

        let selected = select_attachments(&all, &input).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, 200);
    }

    #[test]
    fn select_attachments_id_and_name_merged_without_duplicate() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: "PROJ-123".to_string(),
            all: false,
            ids: vec![100],
            names: vec!["spec.pdf".to_string()],
            output_dir: PathBuf::from("/tmp"),
        };

        let selected = select_attachments(&all, &input).unwrap();
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].id, 100);
        assert_eq!(selected[1].id, 200);
    }

    #[test]
    fn select_attachments_by_id_not_found() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: "PROJ-123".to_string(),
            all: false,
            ids: vec![999],
            names: vec![],
            output_dir: PathBuf::from("/tmp"),
        };

        let err = select_attachments(&all, &input).unwrap_err();
        assert_eq!(err.code, "not_found");
    }

    #[test]
    fn select_attachments_by_name_not_found() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: "PROJ-123".to_string(),
            all: false,
            ids: vec![],
            names: vec!["missing.txt".to_string()],
            output_dir: PathBuf::from("/tmp"),
        };

        let err = select_attachments(&all, &input).unwrap_err();
        assert_eq!(err.code, "not_found");
    }

    #[test]
    fn select_attachments_by_name_ambiguous() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: "PROJ-123".to_string(),
            all: false,
            ids: vec![],
            names: vec!["design.png".to_string()],
            output_dir: PathBuf::from("/tmp"),
        };

        let err = select_attachments(&all, &input).unwrap_err();
        assert_eq!(err.code, "not_found");
        assert!(err.message.contains("複数一致"));
    }
}
