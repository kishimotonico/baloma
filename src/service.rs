use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::try_join_all;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use crate::client::{
    BacklogClient, QueryParam, filename_from_content_disposition, sanitize_download_filename,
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

        let mut params: Vec<QueryParam> =
            vec![QueryParam::new("projectId[]", project_id.to_string())];

        for status_name in &input.statuses {
            let status_id = self
                .resolver
                .resolve_status_id(&project_key, status_name)
                .await?;
            params.push(QueryParam::new("statusId[]", status_id.to_string()));
        }

        for assignee in &input.assignees {
            let assignee_id = self
                .resolver
                .resolve_assignee_id(&project_key, assignee)
                .await?;
            params.push(QueryParam::new("assigneeId[]", assignee_id.to_string()));
        }

        if let Some(keyword) = &input.keyword {
            params.push(QueryParam::new("keyword", keyword.clone()));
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
        params.push(QueryParam::new("count", request_count.to_string()));
        params.push(QueryParam::new("offset", "0"));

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

    async fn fetch_all_issues(
        &self,
        base_params: &[QueryParam],
    ) -> Result<Vec<Issue>, BalomaError> {
        let mut all = Vec::new();
        let mut offset = 0u32;

        loop {
            let mut params = base_params.to_vec();
            params.push(QueryParam::new("count", PAGE_SIZE.to_string()));
            params.push(QueryParam::new("offset", offset.to_string()));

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

    pub fn client(&self) -> &BacklogClient {
        &self.client
    }

    pub(crate) fn with_issue_context(&self, err: BalomaError, issue_key: &str) -> BalomaError {
        with_issue_context(err, issue_key)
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
            QueryParam::new("order", "asc"),
            QueryParam::new("count", request_count.to_string()),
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
                QueryParam::new("order", "asc"),
                QueryParam::new("count", PAGE_SIZE.to_string()),
            ];
            if let Some(id) = min_id {
                params.push(QueryParam::new("minId", id.to_string()));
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
        let issue_key = input.issue_key.clone();
        let attachments = self
            .client
            .get_issue_attachments(&issue_key)
            .await
            .map_err(|err| with_issue_context(err, &issue_key))?;
        let count = attachments.len();
        Ok(AttachmentListResult { attachments, count })
    }

    pub async fn download_attachments(
        &self,
        input: AttachmentDownloadInput,
    ) -> Result<AttachmentDownloadResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        let all_attachments = self
            .client
            .get_issue_attachments(&issue_key)
            .await
            .map_err(|err| with_issue_context(err, &issue_key))?;

        let selected = select_attachments(&all_attachments, &input)?;
        if selected.is_empty() {
            return Ok(AttachmentDownloadResult {
                files: Vec::new(),
                count: 0,
            });
        }

        tokio::fs::create_dir_all(&input.output_dir)
            .await
            .map_err(|e| {
                BalomaError::internal_error(format!(
                    "保存先ディレクトリを作成できません: {} ({e})",
                    input.output_dir.display()
                ))
            })?;

        let claimed = Arc::new(Mutex::new(HashSet::<String>::new()));
        let output_dir = input.output_dir.clone();
        let client = self.client.clone();

        let files = try_join_all(selected.into_iter().map(|attachment| {
            let issue_key = issue_key.clone();
            let output_dir = output_dir.clone();
            let client = client.clone();
            let claimed = claimed.clone();
            async move {
                download_one_attachment(&client, &issue_key, &output_dir, attachment, claimed).await
            }
        }))
        .await?;

        let count = files.len();
        Ok(AttachmentDownloadResult { files, count })
    }
}

fn clamp_count(count: u32) -> u32 {
    count.clamp(1, MAX_COUNT)
}

fn select_attachments(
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

async fn download_one_attachment(
    client: &BacklogClient,
    issue_key: &str,
    output_dir: &Path,
    attachment: Attachment,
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
    let filename = sanitize_download_filename(&raw_filename, attachment.id);
    let path = output_dir.join(&filename);

    {
        let mut names = claimed.lock().await;
        if path.exists() || !names.insert(filename.clone()) {
            return Err(BalomaError::file_already_exists(&path));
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
