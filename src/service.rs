use crate::client::{BacklogClient, QueryParam};
use crate::config::{self, LoadedConfig};
use crate::error::BalomaError;
use crate::models::{Comment, Issue};
use crate::resolver::Resolver;

const PAGE_SIZE: u32 = 100;
const MAX_COUNT: u32 = 100;
const DEFAULT_COUNT: u32 = 20;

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

impl Service {
    pub async fn from_config() -> Result<Self, BalomaError> {
        let loaded = config::load()?;
        if !loaded.is_credentials_configured() {
            return Err(BalomaError::config_missing());
        }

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
        self.client.get_issue(issue_key).await
    }

    pub async fn list_comments(
        &self,
        input: CommentListInput,
    ) -> Result<CommentListResult, BalomaError> {
        let count = clamp_count(input.count);

        if input.all {
            let comments = self.fetch_all_comments(&input.issue_key).await?;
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
            .get_issue_comments(&input.issue_key, &params)
            .await?;
        let has_more = fetched.len() > count as usize;
        let comments: Vec<Comment> = fetched.into_iter().take(count as usize).collect();
        let displayed = comments.len();

        Ok(CommentListResult {
            comments,
            count: displayed,
            has_more,
        })
    }

    async fn fetch_all_comments(&self, issue_key: &str) -> Result<Vec<Comment>, BalomaError> {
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

            let batch = self.client.get_issue_comments(issue_key, &params).await?;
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
}

fn clamp_count(count: u32) -> u32 {
    count.clamp(1, MAX_COUNT)
}

pub fn default_count() -> u32 {
    DEFAULT_COUNT
}
