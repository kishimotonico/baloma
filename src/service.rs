use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::try_join_all;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use crate::client::{
    BacklogClient, Param, filename_from_content_disposition, sanitize_download_filename,
};
use crate::config::{self, LoadedConfig, ResolvedConfig};
use crate::error::{AttachmentOperation, BalomaError, ErrorKind, ResolverKind};
pub use crate::issue_key::{ClearableIssueKey, IssueKey};
use crate::mention::{self, Unresolved};
use crate::models::{Attachment, Comment, CustomFieldDefinition, Issue, UploadedAttachment, User};
use crate::permission::{Action, Permission, PermissionLayers, Resource};
pub use crate::project_key::ProjectKey;
use crate::resolver::{Resolver, custom_field_item_id};
use crate::secrets::ApiKey;

const PAGE_SIZE: u32 = 100;
const MAX_COUNT: u32 = 100;
const DEFAULT_COUNT: u32 = 20;
const MAX_ATTACHMENT_SIZE: u64 = 52_428_800;
const DEFAULT_PRIORITY: &str = "中";

const ISSUE_NOT_FOUND_HINT: &str =
    "課題キーを確認するか、baloma issue list で一覧を確認してください";

/// 各操作が要求する権限(docs/config.md「権限制御」の権限表に対応)。
pub(crate) const ISSUE_READ: Permission = Permission::new(Resource::Issue, Action::Read);
pub(crate) const ISSUE_WRITE: Permission = Permission::new(Resource::Issue, Action::Write);
pub(crate) const COMMENT_READ: Permission = Permission::new(Resource::Comment, Action::Read);
pub(crate) const COMMENT_WRITE: Permission = Permission::new(Resource::Comment, Action::Write);
pub(crate) const ATTACHMENT_READ: Permission = Permission::new(Resource::Attachment, Action::Read);
pub(crate) const ATTACHMENT_WRITE: Permission =
    Permission::new(Resource::Attachment, Action::Write);
const API_READ: Permission = Permission::new(Resource::Api, Action::Read);
const API_WRITE: Permission = Permission::new(Resource::Api, Action::Write);

/// client の汎用エラー(「対象が見つかりません」)を、課題キーの分かる
/// メッセージに差し替える。文脈を知っているのはこの層だけなので、ここで補う。
fn with_issue_context(err: BalomaError, issue_key: &IssueKey) -> BalomaError {
    if err.kind == ErrorKind::NotFound {
        err.with_message_and_hint(
            format!("課題が見つかりません: {issue_key}"),
            Some(ISSUE_NOT_FOUND_HINT.to_string()),
        )
    } else {
        err
    }
}

/// コメント編集系 API の 403 は、他人のコメントか存在しないコメント ID のときに返る。
fn with_comment_edit_context(err: BalomaError, issue_key: &IssueKey) -> BalomaError {
    if err.kind == ErrorKind::Forbidden {
        err.with_message_and_hint(
            "コメントを編集できません",
            Some(
                "編集できるのは自分が投稿したコメントだけです。コメント ID を確認してください"
                    .to_string(),
            ),
        )
    } else {
        with_issue_context(err, issue_key)
    }
}

/// 本文の更新後にお知らせの追加が失敗したとき、本文が更新済みであることを伝える。
/// kind・終了コード・API の詳細は元のエラーのまま
fn after_body_updated(err: BalomaError) -> BalomaError {
    let message = if err.kind == ErrorKind::NetworkError {
        "本文は更新しましたが、お知らせの追加に失敗した可能性があります"
    } else {
        "本文は更新しましたが、お知らせの追加に失敗しました"
    };
    let retry = "--notify だけを指定して comment edit を再実行してください";
    let hint = if err.kind == ErrorKind::Forbidden {
        format!("お知らせを追加する権限がありません。{retry}")
    } else {
        retry.to_string()
    };
    err.with_message_and_hint(message, Some(hint))
}

pub struct Service {
    client: BacklogClient,
    resolver: Resolver,
    resolved: ResolvedConfig,
}

#[derive(Debug, Clone)]
pub struct IssueListInput {
    pub project: Option<ProjectKey>,
    pub statuses: Vec<String>,
    pub assignees: Vec<String>,
    pub keyword: Option<String>,
    pub count: u32,
    pub all: bool,
    pub include_done: bool,
}

#[derive(Debug, Clone)]
pub struct IssueListResult {
    pub issues: Vec<Issue>,
    pub count: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone)]
pub struct CommentListInput {
    pub issue_key: IssueKey,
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
    pub issue_key: IssueKey,
}

#[derive(Debug, Clone)]
pub struct AttachmentListResult {
    pub attachments: Vec<Attachment>,
    pub count: usize,
}

#[derive(Debug, Clone)]
pub struct AttachmentDownloadInput {
    pub issue_key: IssueKey,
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

#[derive(Debug, Clone)]
pub struct IssueCreateInput {
    pub project: Option<ProjectKey>,
    pub issue_type: String,
    pub summary: String,
    pub description: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub parent: Option<ClearableIssueKey>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub fields: Vec<CustomFieldAssignment>,
    pub attrs: IssueAttrs,
    pub attachment_paths: Vec<PathBuf>,
    pub notify: Vec<String>,
    pub no_mention: bool,
}

/// 課題のカテゴリー・マイルストーン・発生バージョン・時間。空文字の指定はクリア
#[derive(Debug, Clone, Default)]
pub struct IssueAttrs {
    pub categories: Vec<String>,
    pub milestones: Vec<String>,
    pub versions: Vec<String>,
    pub estimated_hours: Option<String>,
    pub actual_hours: Option<String>,
}

/// 課題のカスタム属性に設定する値。
///
/// `values` は属性の型に応じて単一または複数の値を持つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomFieldAssignment {
    pub name: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct IssueUpdateInput {
    pub issue_key: IssueKey,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub issue_type: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub resolution: Option<String>,
    pub parent: Option<ClearableIssueKey>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub fields: Vec<CustomFieldAssignment>,
    pub attrs: IssueAttrs,
    pub attachment_paths: Vec<PathBuf>,
    pub comment: Option<String>,
    pub notify: Vec<String>,
    pub no_mention: bool,
}

/// 課題の作成の結果。`unresolved_mentions` は変換できずに送った `@`
#[derive(Debug, Clone)]
pub struct IssueWriteResult {
    pub issue: Issue,
    pub unresolved_mentions: Vec<Unresolved>,
}

/// 課題の更新の結果。直し方が違うため、変換できなかった `@` を説明とコメントで分ける
#[derive(Debug, Clone)]
pub struct IssueUpdateResult {
    pub issue: Issue,
    pub unresolved_mentions: Vec<Unresolved>,
    pub comment_unresolved_mentions: Vec<Unresolved>,
}

#[derive(Debug, Clone)]
pub struct CommentAddInput {
    pub issue_key: IssueKey,
    pub content: String,
    pub attachment_paths: Vec<PathBuf>,
    pub notify: Vec<String>,
    pub no_mention: bool,
}

#[derive(Debug, Clone)]
pub struct CommentEditInput {
    pub issue_key: IssueKey,
    pub comment_id: u64,
    pub content: Option<String>,
    pub notify: Vec<String>,
    pub no_mention: bool,
}

#[derive(Debug, Clone)]
pub struct CommentEditResult {
    pub comment: Comment,
    pub unresolved_mentions: Vec<Unresolved>,
}

#[derive(Debug, Clone)]
pub struct CommentAddResult {
    pub comment: Comment,
    pub issue_key: String,
    pub attachments: Vec<AttachedFile>,
    pub unresolved_mentions: Vec<Unresolved>,
}

#[derive(Debug, Clone)]
pub struct AttachAddInput {
    pub issue_key: IssueKey,
    pub file_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct AttachedFile {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct AttachAddResult {
    pub files: Vec<AttachedFile>,
}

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
        Self::from_loaded(&loaded)
    }

    pub fn from_loaded(loaded: &LoadedConfig) -> Result<Self, BalomaError> {
        let resolved = loaded.resolve()?;
        let client = BacklogClient::new(&resolved.space_url, &resolved.api_key)?;
        let resolver = Resolver::new(client.clone(), &resolved.space_url, &resolved.api_key);

        Ok(Self {
            client,
            resolver,
            resolved,
        })
    }

    pub fn with_credentials(
        space_url: String,
        api_key: ApiKey,
        default_project: Option<String>,
        done_statuses: Option<Vec<String>>,
    ) -> Result<Self, BalomaError> {
        let resolved = ResolvedConfig {
            space_url,
            api_key,
            default_project,
            done_statuses: done_statuses.unwrap_or_else(config::default_done_statuses),
            permissions: PermissionLayers::default(),
        };
        let client = BacklogClient::new(&resolved.space_url, &resolved.api_key)?;
        let resolver = Resolver::new(client.clone(), &resolved.space_url, &resolved.api_key);

        Ok(Self {
            client,
            resolver,
            resolved,
        })
    }

    pub async fn current_user(&self) -> Result<User, BalomaError> {
        self.client.get_myself().await
    }

    /// 参加しているプロジェクトの一覧。権限の対象にならない(`permission edit` の選択肢用)。
    pub async fn list_projects(&self) -> Result<Vec<crate::models::Project>, BalomaError> {
        self.client.get_projects().await
    }

    pub fn space_url(&self) -> &str {
        &self.resolved.space_url
    }

    /// 実効権限の検査に使う。
    pub fn permissions(&self) -> &PermissionLayers {
        &self.resolved.permissions
    }

    /// `--project` (既に検証済みの `ProjectKey`)が指定されていればそれを使い、
    /// 省略時は設定の `default_project`(未検証の生文字列)をここで検証する。
    /// `--project` は CLI の value_parser で不正値を弾くため API を呼ばずに失敗するが、
    /// `default_project` は設定ファイル・環境変数由来なのでここで検証しないと、
    /// 数値のプロジェクト ID などで `[permissions]` の個別設定を迂回できてしまう。
    pub fn resolve_project_key(
        &self,
        project: Option<ProjectKey>,
    ) -> Result<ProjectKey, BalomaError> {
        match project {
            Some(key) => Ok(key),
            None => {
                let raw = self
                    .resolved
                    .default_project
                    .clone()
                    .ok_or_else(BalomaError::project_required)?;
                ProjectKey::parse_relaxed(&raw).map_err(|_| {
                    BalomaError::config_invalid_with_hint(
                        format!("default_project の値が不正です: {raw}"),
                        "英字で始まり、英字・数字・_ からなるプロジェクトキーを指定してください",
                    )
                })
            }
        }
    }

    #[tracing::instrument(skip_all)]
    pub async fn list_issues(&self, input: IssueListInput) -> Result<IssueListResult, BalomaError> {
        let project_key = self.resolve_project_key(input.project)?;
        self.permissions()
            .check_project(&project_key, &[ISSUE_READ])?;
        let project_id = self
            .resolver
            .resolve_project_id(project_key.as_str())
            .await?;

        let mut params: Vec<Param> = vec![Param::new("projectId[]", project_id.to_string())];

        if input.statuses.is_empty() && !input.include_done {
            let status_ids = self
                .resolver
                .status_ids_excluding(project_key.as_str(), &self.resolved.done_statuses)
                .await?;
            if status_ids.is_empty() {
                return Ok(IssueListResult {
                    issues: vec![],
                    count: 0,
                    has_more: false,
                });
            }
            for status_id in status_ids {
                params.push(Param::new("statusId[]", status_id.to_string()));
            }
        } else {
            for status_name in &input.statuses {
                let status_id = self
                    .resolver
                    .resolve_status_id(project_key.as_str(), status_name)
                    .await?;
                params.push(Param::new("statusId[]", status_id.to_string()));
            }
        }

        for assignee in &input.assignees {
            let assignee_id = self
                .resolver
                .resolve_user_id(project_key.as_str(), assignee, ResolverKind::Assignee)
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

        let request_count = count.saturating_add(1).min(MAX_COUNT);
        params.push(Param::new("count", request_count.to_string()));
        params.push(Param::new("offset", "0"));

        let fetched = self.client.get_issues(&params).await?;
        let has_more = if count < MAX_COUNT {
            fetched.len() > count as usize
        } else if fetched.len() < MAX_COUNT as usize {
            false
        } else {
            let mut probe_params = params;
            probe_params.retain(|param| param.key != "count" && param.key != "offset");
            probe_params.push(Param::new("count", "1"));
            probe_params.push(Param::new("offset", count.to_string()));
            !self.client.get_issues(&probe_params).await?.is_empty()
        };
        let issues: Vec<Issue> = fetched.into_iter().take(count as usize).collect();
        let displayed = issues.len();
        tracing::debug!(count = displayed, has_more, "issues listed");

        Ok(IssueListResult {
            issues,
            count: displayed,
            has_more,
        })
    }

    async fn fetch_all_issues(&self, base_params: &[Param]) -> Result<Vec<Issue>, BalomaError> {
        let mut all = Vec::new();
        let mut offset = 0u32;
        let mut pages = 0u32;

        loop {
            let mut params = base_params.to_vec();
            params.push(Param::new("count", PAGE_SIZE.to_string()));
            params.push(Param::new("offset", offset.to_string()));

            let batch = self.client.get_issues(&params).await?;
            let batch_len = batch.len();
            all.extend(batch);
            pages += 1;

            if batch_len < PAGE_SIZE as usize {
                break;
            }
            offset += PAGE_SIZE;
        }

        tracing::debug!(pages, total = all.len(), "fetched all issue pages");
        Ok(all)
    }

    #[tracing::instrument(skip_all, fields(issue = %issue_key))]
    pub async fn get_issue(&self, issue_key: &IssueKey) -> Result<Issue, BalomaError> {
        self.permissions()
            .check_project(issue_key.project_key(), &[ISSUE_READ])?;
        self.fetch_issue(issue_key).await
    }

    /// 権限を検査せずに課題を取得する。`--parent` の解決など、書き込みに伴う内部の読み取りに使う。
    async fn fetch_issue(&self, issue_key: &IssueKey) -> Result<Issue, BalomaError> {
        self.client
            .get_issue(issue_key)
            .await
            .map_err(|err| with_issue_context(err, issue_key))
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub async fn list_comments(
        &self,
        input: CommentListInput,
    ) -> Result<CommentListResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        self.permissions()
            .check_project(issue_key.project_key(), &[COMMENT_READ])?;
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

        let request_count = count.saturating_add(1).min(MAX_COUNT);
        let params = vec![
            Param::new("order", "asc"),
            Param::new("count", request_count.to_string()),
        ];

        let fetched = self
            .client
            .get_issue_comments(&issue_key, &params)
            .await
            .map_err(|err| with_issue_context(err, &issue_key))?;
        let has_more = if count < MAX_COUNT {
            fetched.len() > count as usize
        } else if fetched.len() < MAX_COUNT as usize {
            false
        } else {
            let last_id = fetched[fetched.len() - 1].id;
            let probe_params = vec![
                Param::new("order", "asc"),
                Param::new("count", "2"),
                Param::new("minId", last_id.to_string()),
            ];
            self.client
                .get_issue_comments(&issue_key, &probe_params)
                .await
                .map_err(|err| with_issue_context(err, &issue_key))?
                .iter()
                .any(|comment| comment.id > last_id)
        };
        let comments: Vec<Comment> = fetched.into_iter().take(count as usize).collect();
        let displayed = comments.len();

        Ok(CommentListResult {
            comments,
            count: displayed,
            has_more,
        })
    }

    #[tracing::instrument(skip_all, fields(issue = %issue_key))]
    pub async fn fetch_all_comments(
        &self,
        issue_key: &IssueKey,
    ) -> Result<Vec<Comment>, BalomaError> {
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

        tracing::debug!(total = all.len(), "fetched all comments");
        Ok(all)
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub async fn list_attachments(
        &self,
        input: AttachmentListInput,
    ) -> Result<AttachmentListResult, BalomaError> {
        self.permissions()
            .check_project(input.issue_key.project_key(), &[ATTACHMENT_READ])?;
        let attachments = self.fetch_issue_attachments(&input.issue_key).await?;
        let count = attachments.len();
        Ok(AttachmentListResult { attachments, count })
    }

    pub(crate) async fn fetch_issue_attachments(
        &self,
        issue_key: &IssueKey,
    ) -> Result<Vec<Attachment>, BalomaError> {
        self.client
            .get_issue_attachments(issue_key)
            .await
            .map_err(|err| with_issue_context(err, issue_key))
    }

    pub(crate) async fn download_issue_attachments(
        &self,
        issue_key: &IssueKey,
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
        let issue_key = issue_key.clone();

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

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub async fn download_attachments(
        &self,
        input: AttachmentDownloadInput,
    ) -> Result<AttachmentDownloadResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        self.permissions()
            .check_project(issue_key.project_key(), &[ATTACHMENT_READ])?;
        let all_attachments = self.fetch_issue_attachments(&issue_key).await?;

        let selected = select_attachments(&all_attachments, &input)?;
        tracing::debug!(
            selected = selected.len(),
            available = all_attachments.len(),
            "downloading attachments"
        );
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

    #[tracing::instrument(skip_all)]
    pub async fn create_issue(
        &self,
        input: IssueCreateInput,
    ) -> Result<IssueWriteResult, BalomaError> {
        let project_key = self.resolve_project_key(input.project)?;
        let mut required = vec![ISSUE_WRITE];
        if !input.attachment_paths.is_empty() {
            required.push(ATTACHMENT_WRITE);
        }
        self.permissions().check_project(&project_key, &required)?;
        validate_attachment_files(&input.attachment_paths).await?;
        let project_id = self
            .resolver
            .resolve_project_id(project_key.as_str())
            .await?;

        let issue_type_id = self
            .resolver
            .resolve_issue_type_id(project_key.as_str(), &input.issue_type)
            .await?;

        let priority_name = input.priority.as_deref().unwrap_or(DEFAULT_PRIORITY);
        let priority_id = self.resolver.resolve_priority_id(priority_name).await?;

        let mut params = vec![
            Param::new("projectId", project_id.to_string()),
            Param::new("summary", input.summary),
            Param::new("issueTypeId", issue_type_id.to_string()),
            Param::new("priorityId", priority_id.to_string()),
        ];

        let mut unresolved_mentions = Vec::new();
        if let Some(description) = input.description {
            let (description, unresolved) = self
                .convert_mentions(project_key.as_str(), description, input.no_mention)
                .await?;
            unresolved_mentions = unresolved;
            params.push(Param::new("description", description));
        }

        if let Some(assignee) = &input.assignee {
            let assignee_id = self
                .resolver
                .resolve_user_id(project_key.as_str(), assignee, ResolverKind::Assignee)
                .await?;
            params.push(Param::new("assigneeId", assignee_id.to_string()));
        }

        params.extend(self.parent_issue_params(input.parent.as_ref()).await?);
        params.extend(issue_date_params(
            input.start_date.as_deref(),
            input.due_date.as_deref(),
        )?);

        params.extend(
            self.resolve_custom_field_params(project_key.as_str(), &input.fields)
                .await?,
        );
        params.extend(
            self.issue_attr_params(project_key.as_str(), &input.attrs)
                .await?,
        );
        params.extend(
            self.notified_user_params(project_key.as_str(), &input.notify)
                .await?,
        );

        let uploaded = self.upload_files(&input.attachment_paths).await?;
        params.extend(attachment_id_params(&uploaded));

        // 作成時の not_found はプロジェクトや種別に対するものなので、
        // 課題キー向けのメッセージ(with_issue_context)には差し替えない
        let created = self.client.create_issue(&params).await?;
        if !uploaded.is_empty() {
            registered_attachments(
                &uploaded,
                &HashSet::new(),
                created.attachments.clone(),
                AttachmentOperation::IssueCreated,
                &created.issue_key,
            )?;
        }
        tracing::debug!(issue = %created.issue_key, "issue created");
        Ok(IssueWriteResult {
            issue: created,
            unresolved_mentions,
        })
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub async fn update_issue(
        &self,
        input: IssueUpdateInput,
    ) -> Result<IssueUpdateResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        let project_key = issue_key.project_key().clone();
        let mut required = vec![ISSUE_WRITE];
        if input.comment.is_some() {
            required.push(COMMENT_WRITE);
        }
        if !input.attachment_paths.is_empty() {
            required.push(ATTACHMENT_WRITE);
        }
        self.permissions().check_project(&project_key, &required)?;
        validate_attachment_files(&input.attachment_paths).await?;

        let mut params = Vec::new();

        if let Some(summary) = input.summary {
            params.push(Param::new("summary", summary));
        }

        let mut unresolved_mentions = Vec::new();
        if let Some(description) = input.description {
            let (description, unresolved) = self
                .convert_mentions(project_key.as_str(), description, input.no_mention)
                .await?;
            unresolved_mentions = unresolved;
            params.push(Param::new("description", description));
        }

        if let Some(issue_type) = &input.issue_type {
            let issue_type_id = self
                .resolver
                .resolve_issue_type_id(project_key.as_str(), issue_type)
                .await?;
            params.push(Param::new("issueTypeId", issue_type_id.to_string()));
        }

        if let Some(status) = &input.status {
            let status_id = self
                .resolver
                .resolve_status_id(project_key.as_str(), status)
                .await?;
            params.push(Param::new("statusId", status_id.to_string()));
        }

        if let Some(priority) = &input.priority {
            let priority_id = self.resolver.resolve_priority_id(priority).await?;
            params.push(Param::new("priorityId", priority_id.to_string()));
        }

        if let Some(assignee) = &input.assignee {
            let assignee_id = self
                .resolver
                .resolve_user_id(project_key.as_str(), assignee, ResolverKind::Assignee)
                .await?;
            params.push(Param::new("assigneeId", assignee_id.to_string()));
        }

        if let Some(resolution) = &input.resolution {
            if resolution.is_empty() {
                params.push(Param::new("resolutionId", String::new()));
            } else {
                let resolution_id = self.resolver.resolve_resolution_id(resolution).await?;
                params.push(Param::new("resolutionId", resolution_id.to_string()));
            }
        }

        params.extend(self.parent_issue_params(input.parent.as_ref()).await?);
        params.extend(issue_date_params(
            input.start_date.as_deref(),
            input.due_date.as_deref(),
        )?);

        params.extend(
            self.resolve_custom_field_params(project_key.as_str(), &input.fields)
                .await?,
        );
        params.extend(
            self.issue_attr_params(project_key.as_str(), &input.attrs)
                .await?,
        );

        let mut comment_unresolved_mentions = Vec::new();
        if let Some(comment) = input.comment {
            let (comment, unresolved) = self
                .convert_mentions(project_key.as_str(), comment, input.no_mention)
                .await?;
            comment_unresolved_mentions = unresolved;
            params.push(Param::new("comment", comment));
        }

        // 通知は変更やコメントに付随するものなので、変更の有無の判定には含めない
        if params.is_empty() && input.attachment_paths.is_empty() {
            return Err(BalomaError::no_changes_specified());
        }

        params.extend(
            self.notified_user_params(project_key.as_str(), &input.notify)
                .await?,
        );

        let attachments_before = if input.attachment_paths.is_empty() {
            HashSet::new()
        } else {
            self.fetch_issue_attachments(&issue_key)
                .await?
                .iter()
                .map(|a| a.id)
                .collect()
        };
        let uploaded = self.upload_files(&input.attachment_paths).await?;
        params.extend(attachment_id_params(&uploaded));

        tracing::debug!(fields = params.len(), "updating issue");
        let issue = self
            .client
            .update_issue(&issue_key, &params)
            .await
            .map_err(|err| with_issue_context(err, &issue_key))?;
        if !uploaded.is_empty() {
            registered_attachments(
                &uploaded,
                &attachments_before,
                issue.attachments.clone(),
                AttachmentOperation::IssueUpdated,
                &issue_key,
            )?;
        }
        Ok(IssueUpdateResult {
            issue,
            unresolved_mentions,
            comment_unresolved_mentions,
        })
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub async fn add_comment(
        &self,
        input: CommentAddInput,
    ) -> Result<CommentAddResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        let mut required = vec![COMMENT_WRITE];
        if !input.attachment_paths.is_empty() {
            required.push(ATTACHMENT_WRITE);
        }
        self.permissions()
            .check_project(issue_key.project_key(), &required)?;
        validate_attachment_files(&input.attachment_paths).await?;
        let notify_params = self
            .notified_user_params(issue_key.project_key().as_str(), &input.notify)
            .await?;

        let (content, unresolved_mentions) = self
            .convert_mentions(
                issue_key.project_key().as_str(),
                input.content,
                input.no_mention,
            )
            .await?;

        let uploaded = self.upload_files(&input.attachment_paths).await?;

        let mut params = vec![Param::new("content", content)];
        params.extend(attachment_id_params(&uploaded));
        params.extend(notify_params);

        let comment = self
            .client
            .add_comment(&issue_key, &params)
            .await
            .map_err(|err| with_issue_context(err, &issue_key))?;

        // changeLog にはサイズがないので、ファイル名で1対1に消し込む
        let attachments = attachment_change_logs(&comment);
        let mut remaining = attachments.iter().map(|a| &a.name).collect::<Vec<_>>();
        let missing: Vec<String> = uploaded
            .iter()
            .filter(
                |file| match remaining.iter().position(|name| **name == file.name) {
                    Some(index) => {
                        remaining.remove(index);
                        false
                    }
                    None => true,
                },
            )
            .map(|file| file.name.clone())
            .collect();
        if !missing.is_empty() {
            return Err(BalomaError::attachment_not_registered(
                AttachmentOperation::CommentAdded,
                &issue_key,
                &missing,
            ));
        }

        tracing::debug!(
            comment_id = comment.id,
            attachments = uploaded.len(),
            "comment added"
        );
        Ok(CommentAddResult {
            comment,
            issue_key: issue_key.to_string(),
            attachments,
            unresolved_mentions,
        })
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key, comment_id = input.comment_id))]
    pub async fn edit_comment(
        &self,
        input: CommentEditInput,
    ) -> Result<CommentEditResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        self.permissions()
            .check_project(issue_key.project_key(), &[COMMENT_WRITE])?;
        if input.content.is_none() && input.notify.is_empty() {
            return Err(BalomaError::invalid_request(
                "コメント本文または --notify が指定されていません",
                Some("--body、--body-file、--notify のいずれかを指定してください".to_string()),
            ));
        }
        let notify_ids = self
            .resolve_notify_ids(issue_key.project_key().as_str(), &input.notify)
            .await?;

        let myself = if notify_ids.is_empty() {
            None
        } else {
            Some(self.resolver.resolve_myself_id().await?)
        };

        let mut unresolved_mentions = Vec::new();
        let mut comment = None;
        let body_updated = input.content.is_some();
        if let Some(content) = input.content {
            let (content, unresolved) = self
                .convert_mentions(issue_key.project_key().as_str(), content, input.no_mention)
                .await?;
            unresolved_mentions = unresolved;
            let params = vec![Param::new("content", content)];
            comment = Some(
                self.client
                    .update_comment(&issue_key, input.comment_id, &params)
                    .await
                    .map_err(|err| with_comment_edit_context(err, &issue_key))?,
            );
        }
        let current = match comment {
            Some(comment) => comment,
            None => self
                .client
                .get_comment(&issue_key, input.comment_id)
                .await
                .map_err(|err| with_comment_edit_context(err, &issue_key))?,
        };
        let comment = if let Some(myself) = myself {
            let params: Vec<Param> = notify_ids
                .into_iter()
                .filter(|id| {
                    *id != myself && !current.notifications.iter().any(|n| n.user.id == *id)
                })
                .map(|id| Param::new("notifiedUserId[]", id.to_string()))
                .collect();
            if params.is_empty() {
                current
            } else {
                self.client
                    .add_comment_notification(&issue_key, input.comment_id, &params)
                    .await
                    .map_err(|err| {
                        if body_updated {
                            after_body_updated(err)
                        } else {
                            with_comment_edit_context(err, &issue_key)
                        }
                    })?
            }
        } else {
            current
        };

        tracing::debug!(comment_id = input.comment_id, "comment edited");
        Ok(CommentEditResult {
            comment,
            unresolved_mentions,
        })
    }

    /// 本文の `@名前` をメンション記法に変換する。変換できなかった `@` は本文のまま残して返す。
    /// 候補はまずキャッシュで試し、見つからない `@` があればユーザーとチームを1回だけ更新して変換し直す
    async fn convert_mentions(
        &self,
        project_key: &str,
        text: String,
        no_mention: bool,
    ) -> Result<(String, Vec<Unresolved>), BalomaError> {
        if no_mention || !text.contains('@') {
            return Ok((text, Vec::new()));
        }
        let format = self
            .resolver
            .resolve_text_formatting_rule(project_key)
            .await?;
        if !mention::has_mention_candidates(&text, format) {
            return Ok((text, Vec::new()));
        }

        let (targets, cached) = self.resolver.mention_targets(project_key).await?;
        let mut converted = mention::convert(&text, format, &targets);
        if !converted.unresolved.is_empty() && cached.any() {
            let targets = self
                .resolver
                .refresh_mention_targets(project_key, cached)
                .await?;
            converted = mention::convert(&text, format, &targets);
        }
        Ok((converted.text, converted.unresolved))
    }

    /// `--notify` の名前を解決し、重複を除いた `notifiedUserId[]` を返す。
    async fn issue_attr_params(
        &self,
        project_key: &str,
        attrs: &IssueAttrs,
    ) -> Result<Vec<Param>, BalomaError> {
        let mut params = Vec::new();

        for (label, key, value) in [
            ("予定時間", "estimatedHours", &attrs.estimated_hours),
            ("実績時間", "actualHours", &attrs.actual_hours),
        ] {
            let Some(value) = value else { continue };
            if !value.is_empty() && !value.parse::<f64>().is_ok_and(f64::is_finite) {
                return Err(BalomaError::invalid_request(
                    format!("{label}は数値で指定してください: {value}"),
                    Some("時間数を指定してください(例: 2.5)".to_string()),
                ));
            }
            params.push(Param::new(key, value.clone()));
        }

        let lists = [
            ("categoryId[]", ResolverKind::Category, &attrs.categories),
            ("milestoneId[]", ResolverKind::Milestone, &attrs.milestones),
            ("versionId[]", ResolverKind::Version, &attrs.versions),
        ];
        for (key, kind, names) in lists {
            if names.is_empty() {
                continue;
            }
            if names.iter().any(String::is_empty) {
                if names.len() > 1 {
                    return Err(BalomaError::invalid_request(
                        format!("{}に空文字と名前は同時に指定できません", kind.label()),
                        Some("クリアするときは空文字だけを指定してください".to_string()),
                    ));
                }
                params.push(clear_list_param(key));
                continue;
            }

            let mut ids: Vec<u64> = Vec::new();
            for name in names {
                let id = match kind {
                    ResolverKind::Category => {
                        self.resolver.resolve_category_id(project_key, name).await?
                    }
                    _ => {
                        self.resolver
                            .resolve_version_id(project_key, name, kind)
                            .await?
                    }
                };
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            params.extend(ids.into_iter().map(|id| Param::new(key, id.to_string())));
        }

        Ok(params)
    }

    async fn notified_user_params(
        &self,
        project_key: &str,
        names: &[String],
    ) -> Result<Vec<Param>, BalomaError> {
        let ids = self.resolve_notify_ids(project_key, names).await?;
        Ok(ids
            .into_iter()
            .map(|id| Param::new("notifiedUserId[]", id.to_string()))
            .collect())
    }

    async fn resolve_notify_ids(
        &self,
        project_key: &str,
        names: &[String],
    ) -> Result<Vec<u64>, BalomaError> {
        let mut ids: Vec<u64> = Vec::new();
        for name in names {
            let id = self
                .resolver
                .resolve_user_id(project_key, name, ResolverKind::NotifyTarget)
                .await?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub async fn add_attachments(
        &self,
        input: AttachAddInput,
    ) -> Result<AttachAddResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        self.permissions()
            .check_project(issue_key.project_key(), &[ATTACHMENT_WRITE])?;
        validate_attachment_files(&input.file_paths).await?;

        let existing = self.fetch_issue_attachments(&issue_key).await?;
        let before_ids: HashSet<u64> = existing.iter().map(|a| a.id).collect();

        let uploaded = self.upload_files(&input.file_paths).await?;

        let params = attachment_id_params(&uploaded);

        let updated = self
            .client
            .update_issue(&issue_key, &params)
            .await
            .map_err(|err| with_issue_context(err, &issue_key))?;

        let files = registered_attachments(
            &uploaded,
            &before_ids,
            updated.attachments,
            AttachmentOperation::AttachAdded,
            &issue_key,
        )?;

        tracing::debug!(files = files.len(), "attachments added");
        Ok(AttachAddResult { files })
    }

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

    /// 親課題の課題キーを ID に解決する。循環や自己指定の事前検証はせず、
    /// API のエラーに任せる。クリア指定なら解決しにいかない。
    async fn parent_issue_params(
        &self,
        parent: Option<&ClearableIssueKey>,
    ) -> Result<Vec<Param>, BalomaError> {
        let parent_key = match parent {
            None => return Ok(Vec::new()),
            Some(ClearableIssueKey::Clear) => {
                return Ok(vec![Param::new("parentIssueId", String::new())]);
            }
            Some(ClearableIssueKey::Key(key)) => key,
        };

        let parent_issue = self.fetch_issue(parent_key).await?;
        Ok(vec![Param::new(
            "parentIssueId",
            parent_issue.id.to_string(),
        )])
    }

    async fn resolve_custom_field_params(
        &self,
        project_key: &str,
        fields: &[CustomFieldAssignment],
    ) -> Result<Vec<Param>, BalomaError> {
        let mut params = Vec::new();

        for assignment in fields {
            let name = &assignment.name;
            let values = &assignment.values;
            let definition = self
                .resolver
                .resolve_custom_field(project_key, name)
                .await?;
            if !custom_field_allows_multiple(definition.type_id) && values.len() > 1 {
                return Err(BalomaError::custom_field_multiple_values(name));
            }

            for value in values {
                let key = format!("customField_{}", definition.id);
                let resolved = resolve_custom_field_value(&definition, name, value)?;
                params.push(Param::new(key, resolved));
            }
        }

        Ok(params)
    }

    async fn upload_files(
        &self,
        paths: &[PathBuf],
    ) -> Result<Vec<UploadedAttachment>, BalomaError> {
        let mut uploaded = Vec::with_capacity(paths.len());
        for path in paths {
            let (file_name, bytes) = read_file_to_upload(path).await?;
            let attachment = self.client.upload_attachment(&file_name, bytes).await?;
            uploaded.push(attachment);
        }
        Ok(uploaded)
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
    issue_key: &IssueKey,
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

    // 最終パスと同じディレクトリに一時ファイルを作り、ダウンロード完了まで
    // 最終パスを作成しない。途中で接続が切れても、NamedTempFile の Drop で一時
    // ファイルが削除され、壊れたファイルが成功扱いで残ることを防ぐ。
    let temp_file = tempfile::Builder::new()
        .prefix(".baloma-download-")
        .tempfile_in(output_dir)
        .map_err(|e| {
            BalomaError::internal_error(format!(
                "一時ファイルを作成できません: {} ({e})",
                path.display()
            ))
        })?;
    let std_file = temp_file.reopen().map_err(|e| {
        BalomaError::internal_error(format!(
            "一時ファイルを開けません: {} ({e})",
            path.display()
        ))
    })?;
    let mut file = tokio::fs::File::from_std(std_file);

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

    // tokio::fs::File は内部にバッファを持ち、drop では書き込みの完了を待たない。
    // flush しないと中身が欠けたファイルが成功として残る
    file.flush().await.map_err(|e| {
        BalomaError::internal_error(format!(
            "ファイルへの書き込みを完了できませんでした: {} ({e})",
            path.display()
        ))
    })?;
    drop(file);

    // 最終パスが通信中に作られた場合も上書きせず、配置と既存ファイル確認を
    // 原子的に行う。失敗時は NamedTempFile が Drop されるため一時ファイルも残らない。
    temp_file.persist_noclobber(&path).map_err(|e| {
        if naming == AttachmentNaming::Plain && e.error.kind() == std::io::ErrorKind::AlreadyExists
        {
            BalomaError::file_already_exists(&path)
        } else {
            BalomaError::internal_error(format!(
                "添付ファイルを配置できません: {} ({e})",
                path.display()
            ))
        }
    })?;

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

/// 配列パラメータをクリアする指定。送り方はここだけで決める
fn clear_list_param(key: &str) -> Param {
    Param::new(key, String::new())
}

/// 日付オプションを API のパラメータにする。空文字はクリア指定なので
/// 書式検証をせずそのまま渡す(カスタム属性の `--field "環境="` と同じ扱い)。
fn issue_date_params(
    start_date: Option<&str>,
    due_date: Option<&str>,
) -> Result<Vec<Param>, BalomaError> {
    let mut params = Vec::new();

    for (label, name, value) in [
        ("開始日", "startDate", start_date),
        ("期限日", "dueDate", due_date),
    ] {
        let Some(value) = value else { continue };
        if !value.is_empty() && !is_valid_date(value) {
            return Err(BalomaError::invalid_request(
                format!("{label}の書式が不正です: {value}"),
                Some("yyyy-MM-dd 形式で指定してください(例: 2026-09-30)".to_string()),
            ));
        }
        params.push(Param::new(name, value.to_string()));
    }

    Ok(params)
}

fn attachment_id_params(uploaded: &[UploadedAttachment]) -> Vec<Param> {
    uploaded
        .iter()
        .map(|a| Param::new("attachmentId[]", a.id.to_string()))
        .collect()
}

/// 更新後の添付のうち、更新前になかったものから、送ったファイルが登録されたことを確かめる
fn registered_attachments(
    uploaded: &[UploadedAttachment],
    before_ids: &HashSet<u64>,
    current: Vec<Attachment>,
    done: AttachmentOperation,
    issue_key: impl std::fmt::Display,
) -> Result<Vec<AttachedFile>, BalomaError> {
    let appeared = current
        .into_iter()
        .filter(|a| !before_ids.contains(&a.id))
        .collect();
    let (matched, missing) = match_uploaded_attachments(uploaded, appeared);
    if missing.is_empty() {
        Ok(matched)
    } else {
        Err(BalomaError::attachment_not_registered(
            done, issue_key, &missing,
        ))
    }
}

/// 送ったファイルを、課題に増えた添付と名前・サイズで1対1に対応付ける。
///
/// 増えた件数を数えるだけだと、添付一覧を取ってから更新するまでの間に
/// 別の利用者が添付したものを自分の登録結果と取り違える。全部登録できたのに
/// 件数超過で失敗したり、逆に登録漏れが同時追加分で埋まって見逃されたりする。
/// アップロード API は元のファイル名とサイズをそのまま返すので、これで絞れる。
/// 対応付けできなかったファイルの名前も返す。
fn match_uploaded_attachments(
    uploaded: &[UploadedAttachment],
    mut appeared: Vec<Attachment>,
) -> (Vec<AttachedFile>, Vec<String>) {
    let mut matched = Vec::with_capacity(uploaded.len());
    let mut missing = Vec::new();

    for file in uploaded {
        // 同名同サイズを複数送ることもあるので、対応付けた分は候補から取り除く
        let found = appeared
            .iter()
            .position(|a| a.name == file.name && a.size == file.size);
        if let Some(index) = found {
            let attachment = appeared.remove(index);
            matched.push(AttachedFile {
                id: attachment.id,
                name: attachment.name,
            });
        } else {
            missing.push(file.name.clone());
        }
    }

    (matched, missing)
}

fn attachment_change_logs(comment: &Comment) -> Vec<AttachedFile> {
    comment
        .change_log
        .iter()
        .flatten()
        .filter(|e| e.field == "attachment")
        .filter_map(|e| e.attachment_info.as_ref())
        .map(|info| AttachedFile {
            id: info.id,
            name: info.name.clone(),
        })
        .collect()
}

fn custom_field_allows_multiple(type_id: u64) -> bool {
    matches!(type_id, 6 | 7)
}

fn resolve_custom_field_value(
    field: &CustomFieldDefinition,
    field_name: &str,
    value: &str,
) -> Result<String, BalomaError> {
    if value.is_empty() {
        return Ok(String::new());
    }

    match field.type_id {
        1 | 2 => Ok(value.to_string()),
        3 => {
            if !is_valid_numeric(value) {
                return Err(BalomaError::custom_field_invalid_numeric(field_name, value));
            }
            Ok(value.to_string())
        }
        4 => {
            if !is_valid_date(value) {
                return Err(BalomaError::custom_field_invalid_date(field_name, value));
            }
            Ok(value.to_string())
        }
        5..=8 => {
            let item_id = custom_field_item_id(field, value)?;
            Ok(item_id.to_string())
        }
        // Backlog が型を増やした場合。値の書式が分からないまま送ると
        // 読めない英語のエラーになるので、ここで止めて api コマンドに逃がす
        unknown => Err(BalomaError::custom_field_unsupported_type(
            field_name, unknown,
        )),
    }
}

fn is_valid_numeric(value: &str) -> bool {
    !value.is_empty() && value.parse::<f64>().is_ok()
}

/// API は yyyy-MM-dd の桁数どおりを要求する。strptime は `2026-9-30` のような
/// ゼロ埋めなしも通すため、長さで先に弾く。
fn is_valid_date(value: &str) -> bool {
    value.len() == 10 && jiff::civil::Date::strptime("%Y-%m-%d", value).is_ok()
}

/// 送るファイルを1件も転送しないうちに検査する。1件目を送ったあとに
/// 2件目が上限超過で弾かれると、宙に浮いた添付が1時間残るため。
async fn validate_attachment_files(paths: &[PathBuf]) -> Result<(), BalomaError> {
    for path in paths {
        validate_attachment_file(path).await?;
    }
    Ok(())
}

async fn validate_attachment_file(path: &Path) -> Result<(), BalomaError> {
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|e| BalomaError::body_file_read_error(path, &e))?;
    let size = metadata.len();
    if size == 0 {
        return Err(BalomaError::file_empty(path));
    }
    if size > MAX_ATTACHMENT_SIZE {
        return Err(BalomaError::file_too_large(path, size));
    }
    Ok(())
}

async fn read_file_to_upload(path: &Path) -> Result<(String, Vec<u8>), BalomaError> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            BalomaError::invalid_request(format!("ファイル名が不正です: {}", path.display()), None)
        })?
        .to_string();
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| BalomaError::body_file_read_error(path, &e))?;
    Ok((file_name, bytes))
}

#[cfg(test)]
mod tests {
    use httpmock::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::models::Attachment;

    static ENV_MUTEX: Mutex<()> = Mutex::const_new(());

    /// テスト用の課題キー(必ず妥当な形式なので unwrap してよい)。
    fn ik(s: &str) -> IssueKey {
        s.parse().unwrap()
    }

    fn service_for(server: &MockServer) -> Service {
        Service::with_credentials(
            server.base_url(),
            ApiKey::new("test-key"),
            Some("PROJ".to_string()),
            None,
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
                .json_body(json!({"id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": "markdown"}));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/statuses")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 1, "projectId": 1, "name": "未対応"},
                {"id": 2, "projectId": 1, "name": "完了"},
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

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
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

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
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

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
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

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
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

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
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
                .query_param("statusId[]", "1")
                .query_param("count", "21")
                .query_param("offset", "0");
            then.status(200).json_body(json!(issues));
        });

        let result = service
            .list_issues(IssueListInput {
                project: Some("PROJ".parse().unwrap()),
                statuses: vec![],
                assignees: vec![],
                keyword: None,
                count: 20,
                all: false,
                include_done: false,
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
                .query_param("statusId[]", "1")
                .query_param("count", "21")
                .query_param("offset", "0");
            then.status(200).json_body(json!(issues));
        });

        let result = service
            .list_issues(IssueListInput {
                project: Some("PROJ".parse().unwrap()),
                statuses: vec![],
                assignees: vec![],
                keyword: None,
                count: 20,
                all: false,
                include_done: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 5);
        assert!(!result.has_more);
        assert_eq!(result.issues.len(), 5);
        mock.assert();
    }

    #[tokio::test]
    async fn list_issues_count_100_probes_next_page_and_detects_more() {
        let server = MockServer::start();
        project_mocks(&server);
        let (service, _home, _env_guard) = service_with_isolated_cache(&server).await;

        let issues: Vec<_> = (1..=100)
            .map(|i| issue_json(&format!("PROJ-{i}"), i as u64))
            .collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .query_param("projectId[]", "1")
                .query_param("statusId[]", "1")
                .query_param("count", "100")
                .query_param("offset", "0");
            then.status(200).json_body(json!(issues));
        });
        let probe = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .query_param("projectId[]", "1")
                .query_param("statusId[]", "1")
                .query_param("count", "1")
                .query_param("offset", "100");
            then.status(200)
                .json_body(json!([issue_json("PROJ-101", 101)]));
        });

        let result = service
            .list_issues(IssueListInput {
                project: Some("PROJ".parse().unwrap()),
                statuses: vec![],
                assignees: vec![],
                keyword: None,
                count: 100,
                all: false,
                include_done: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 100);
        assert!(result.has_more);
        assert_eq!(result.issues.len(), 100);
        mock.assert();
        probe.assert();
    }

    #[tokio::test]
    async fn list_issues_count_100_is_not_more_at_exact_boundary() {
        let server = MockServer::start();
        project_mocks(&server);
        let (service, _home, _env_guard) = service_with_isolated_cache(&server).await;

        let issues: Vec<_> = (1..=100)
            .map(|i| issue_json(&format!("PROJ-{i}"), i as u64))
            .collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .query_param("projectId[]", "1")
                .query_param("statusId[]", "1")
                .query_param("count", "100")
                .query_param("offset", "0");
            then.status(200).json_body(json!(issues));
        });
        let probe = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .query_param("projectId[]", "1")
                .query_param("statusId[]", "1")
                .query_param("count", "1")
                .query_param("offset", "100");
            then.status(200).json_body(json!([]));
        });

        let result = service
            .list_issues(IssueListInput {
                project: Some("PROJ".parse().unwrap()),
                statuses: vec![],
                assignees: vec![],
                keyword: None,
                count: 100,
                all: false,
                include_done: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 100);
        assert!(!result.has_more);
        assert_eq!(result.issues.len(), 100);
        mock.assert();
        probe.assert();
    }

    #[tokio::test]
    async fn list_issues_include_done_does_not_filter_by_status() {
        let server = MockServer::start();
        project_mocks(&server);
        let (service, _home, _env_guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .query_param("projectId[]", "1")
                .query_param("count", "21")
                .query_param("offset", "0")
                .is_false(|req| {
                    req.uri()
                        .query()
                        .is_some_and(|q| q.contains("statusId%5B%5D") || q.contains("statusId[]"))
                });
            then.status(200).json_body(json!([]));
        });

        service
            .list_issues(IssueListInput {
                project: Some("PROJ".parse().unwrap()),
                statuses: vec![],
                assignees: vec![],
                keyword: None,
                count: 20,
                all: false,
                include_done: true,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn list_issues_returns_empty_when_all_statuses_are_done() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": "markdown"}));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/statuses")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 3, "projectId": 1, "name": "完了"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/users")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/issueTypes")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/customFields")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });

        let (service, _home, _env_guard) = service_with_isolated_cache(&server).await;

        let result = service
            .list_issues(IssueListInput {
                project: Some("PROJ".parse().unwrap()),
                statuses: vec![],
                assignees: vec![],
                keyword: None,
                count: 20,
                all: false,
                include_done: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 0);
        assert!(!result.has_more);
        assert!(result.issues.is_empty());
    }

    #[tokio::test]
    async fn list_issues_explicit_status_ignores_done_filter() {
        let server = MockServer::start();
        project_mocks(&server);
        let (service, _home, _env_guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .query_param("projectId[]", "1")
                .query_param("statusId[]", "2")
                .query_param("count", "21")
                .query_param("offset", "0");
            then.status(200).json_body(json!([]));
        });

        service
            .list_issues(IssueListInput {
                project: Some("PROJ".parse().unwrap()),
                statuses: vec!["完了".to_string()],
                assignees: vec![],
                keyword: None,
                count: 20,
                all: false,
                include_done: false,
            })
            .await
            .unwrap();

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
                issue_key: ik("PROJ-123"),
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
                issue_key: ik("PROJ-123"),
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

    #[tokio::test]
    async fn list_comments_count_100_probes_boundary_and_detects_more() {
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=100).map(|i| comment_json(67880 + i as u64)).collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100");
            then.status(200).json_body(json!(batch));
        });
        let probe = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "2")
                .query_param("minId", "67980");
            then.status(200).json_body(json!([comment_json(67981)]));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                count: 100,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 100);
        assert!(result.has_more);
        assert_eq!(result.comments.len(), 100);
        mock.assert();
        probe.assert();
    }

    #[tokio::test]
    async fn list_comments_count_100_is_not_more_at_exact_boundary() {
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=100).map(|i| comment_json(67880 + i as u64)).collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100");
            then.status(200).json_body(json!(batch));
        });
        let probe = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "2")
                .query_param("minId", "67980");
            then.status(200).json_body(json!([comment_json(67980)]));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                count: 100,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 100);
        assert!(!result.has_more);
        assert_eq!(result.comments.len(), 100);
        mock.assert();
        probe.assert();
    }

    #[test]
    fn select_attachments_all_returns_every_attachment() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: ik("PROJ-123"),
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
            issue_key: ik("PROJ-123"),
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
            issue_key: ik("PROJ-123"),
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
            issue_key: ik("PROJ-123"),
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
            issue_key: ik("PROJ-123"),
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
            issue_key: ik("PROJ-123"),
            all: false,
            ids: vec![999],
            names: vec![],
            output_dir: PathBuf::from("/tmp"),
        };

        let err = select_attachments(&all, &input).unwrap_err();
        assert_eq!(err.code(), "not_found");
    }

    #[test]
    fn select_attachments_by_name_not_found() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: ik("PROJ-123"),
            all: false,
            ids: vec![],
            names: vec!["missing.txt".to_string()],
            output_dir: PathBuf::from("/tmp"),
        };

        let err = select_attachments(&all, &input).unwrap_err();
        assert_eq!(err.code(), "not_found");
    }

    #[test]
    fn select_attachments_by_name_ambiguous() {
        let all = sample_attachments();
        let input = AttachmentDownloadInput {
            issue_key: ik("PROJ-123"),
            all: false,
            ids: vec![],
            names: vec!["design.png".to_string()],
            output_dir: PathBuf::from("/tmp"),
        };

        let err = select_attachments(&all, &input).unwrap_err();
        assert_eq!(err.code(), "not_found");
        assert!(err.message.contains("複数一致"));
    }

    fn write_project_mocks(server: &MockServer) {
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": "markdown"}));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/statuses")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 1, "projectId": 1, "name": "未対応"},
                {"id": 2, "projectId": 1, "name": "完了"},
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
            then.status(200).json_body(json!([
                {
                    "id": 10,
                    "typeId": 5,
                    "name": "環境",
                    "items": [
                        {"id": 1, "name": "本番"},
                        {"id": 2, "name": "ステージング"},
                    ]
                },
                {
                    "id": 11,
                    "typeId": 6,
                    "name": "影響範囲",
                    "items": [
                        {"id": 1, "name": "全体"},
                        {"id": 2, "name": "一部"},
                    ]
                },
                {
                    "id": 12,
                    "typeId": 1,
                    "name": "メモ",
                    "items": [],
                },
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/priorities")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 2, "name": "高"},
                {"id": 3, "name": "中"},
                {"id": 4, "name": "低"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/resolutions")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 0, "name": "対応済み"},
                {"id": 1, "name": "対応しない"},
                {"id": 2, "name": "無効"},
                {"id": 3, "name": "重複"},
                {"id": 4, "name": "再現しない"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/users/myself")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!({
                "id": 2, "userId": "yamada", "name": "山田太郎"
            }));
        });
    }

    fn created_issue_json() -> serde_json::Value {
        json!({
            "id": 99,
            "projectId": 1,
            "issueKey": "PROJ-99",
            "summary": "新機能",
            "description": "本文",
            "issueType": { "id": 1, "name": "タスク" },
            "status": { "id": 1, "projectId": 1, "name": "未対応" },
            "priority": { "id": 3, "name": "中" },
            "assignee": { "id": 2, "userId": "yamada", "name": "山田太郎" },
            "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
            "created": "2026-07-23T06:10:15Z",
            "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
            "updated": "2026-07-30T08:09:49Z",
        })
    }

    #[tokio::test]
    async fn create_issue_defaults_priority_to_medium() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .header("content-type", "application/x-www-form-urlencoded")
                .form_urlencoded_tuple("projectId", "1")
                .form_urlencoded_tuple("summary", "新機能")
                .form_urlencoded_tuple("issueTypeId", "1")
                .form_urlencoded_tuple("priorityId", "3");
            then.status(200)
                .header("content-type", "application/json")
                .json_body(created_issue_json());
        });

        let issue = service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "新機能".to_string(),
                description: None,
                priority: None,
                assignee: None,
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        assert_eq!(issue.issue.issue_key, "PROJ-99");
        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_resolves_type_priority_and_assignee() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("issueTypeId", "1")
                .form_urlencoded_tuple("priorityId", "2")
                .form_urlencoded_tuple("assigneeId", "2");
            then.status(200)
                .header("content-type", "application/json")
                .json_body(created_issue_json());
        });

        service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "新機能".to_string(),
                description: None,
                priority: Some("高".to_string()),
                assignee: Some("@me".to_string()),
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_sends_custom_fields_by_type() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("projectId", "1")
                .form_urlencoded_tuple("summary", "新機能")
                .form_urlencoded_tuple("issueTypeId", "1")
                .form_urlencoded_tuple("priorityId", "3")
                .form_urlencoded_tuple("customField_10", "1")
                .form_urlencoded_tuple("customField_11", "1")
                .form_urlencoded_tuple("customField_11", "2")
                .form_urlencoded_tuple("customField_12", "メモ本文");
            then.status(200)
                .header("content-type", "application/json")
                .json_body(created_issue_json());
        });

        service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "新機能".to_string(),
                description: None,
                priority: None,
                assignee: None,
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![
                    CustomFieldAssignment {
                        name: "環境".to_string(),
                        values: vec!["本番".to_string()],
                    },
                    CustomFieldAssignment {
                        name: "影響範囲".to_string(),
                        values: vec!["全体".to_string(), "一部".to_string()],
                    },
                    CustomFieldAssignment {
                        name: "メモ".to_string(),
                        values: vec!["メモ本文".to_string()],
                    },
                ],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_rejects_multiple_values_for_single_field() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let err = service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "新機能".to_string(),
                description: None,
                priority: None,
                assignee: None,
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![CustomFieldAssignment {
                    name: "環境".to_string(),
                    values: vec!["本番".to_string(), "ステージング".to_string()],
                }],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap_err();

        assert!(
            err.message
                .contains("カスタム属性「環境」は複数の値を持てません")
        );
    }

    #[tokio::test]
    async fn create_issue_sends_parent_and_dates() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-100")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(issue_json("PROJ-100", 100));
        });

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("parentIssueId", "100")
                .form_urlencoded_tuple("startDate", "2026-08-01")
                .form_urlencoded_tuple("dueDate", "2026-09-30");
            then.status(200)
                .header("content-type", "application/json")
                .json_body(created_issue_json());
        });

        service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "新機能".to_string(),
                description: None,
                priority: None,
                assignee: None,
                parent: Some(ClearableIssueKey::Key(ik("PROJ-100"))),
                start_date: Some("2026-08-01".to_string()),
                due_date: Some("2026-09-30".to_string()),
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_clears_parent_and_dates_with_empty_string() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("parentIssueId", "")
                .form_urlencoded_tuple("startDate", "")
                .form_urlencoded_tuple("dueDate", "");
            then.status(200)
                .header("content-type", "application/json")
                .json_body(created_issue_json());
        });

        service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "新機能".to_string(),
                description: None,
                priority: None,
                assignee: None,
                parent: Some(ClearableIssueKey::Clear),
                start_date: Some(String::new()),
                due_date: Some(String::new()),
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_rejects_invalid_due_date() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let err = service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "新機能".to_string(),
                description: None,
                priority: None,
                assignee: None,
                parent: None,
                start_date: None,
                due_date: Some("2026-9-30".to_string()),
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap_err();

        assert!(err.message.contains("期限日の書式が不正です"));
        assert_eq!(
            err.hint.as_deref(),
            Some("yyyy-MM-dd 形式で指定してください(例: 2026-09-30)")
        );
    }

    #[tokio::test]
    async fn update_issue_resolves_resolution_and_sends_id_zero() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("resolutionId", "0");
            then.status(200).json_body(created_issue_json());
        });

        service
            .update_issue(IssueUpdateInput {
                issue_key: ik("PROJ-99"),
                summary: None,
                description: None,
                issue_type: None,
                status: None,
                priority: None,
                assignee: None,
                resolution: Some("対応済み".to_string()),
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                comment: None,
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_resolution_not_found_lists_candidates() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let err = service
            .update_issue(IssueUpdateInput {
                issue_key: ik("PROJ-99"),
                summary: None,
                description: None,
                issue_type: None,
                status: None,
                priority: None,
                assignee: None,
                resolution: Some("不明".to_string()),
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                comment: None,
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap_err();

        assert_eq!(err.message, "完了理由が見つかりません: 不明");
        assert_eq!(
            err.hint.as_deref(),
            Some("完了理由: 対応済み, 対応しない, 無効, 重複, 再現しない")
        );
    }

    #[tokio::test]
    async fn update_issue_clears_resolution_with_empty_string() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("resolutionId", "");
            then.status(200).json_body(created_issue_json());
        });

        service
            .update_issue(IssueUpdateInput {
                issue_key: ik("PROJ-99"),
                summary: None,
                description: None,
                issue_type: None,
                status: None,
                priority: None,
                assignee: None,
                resolution: Some(String::new()),
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                comment: None,
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn add_comment_rejects_silent_attachment_failure() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("shot.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("content", "添付します")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(json!({
                "id": 67890,
                "content": "添付します",
                "changeLog": [],
                "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
                "created": "2026-07-29T10:15:06Z",
                "updated": "2026-07-29T10:15:06Z",
            }));
        });

        let err = service
            .add_comment(CommentAddInput {
                issue_key: ik("PROJ-123"),
                content: "添付します".to_string(),
                attachment_paths: vec![file_path],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(
            err.message
                .contains("課題 PROJ-123 へのコメントは投稿しましたが")
        );
        assert!(err.message.contains("1 件が登録されませんでした: shot.png"));
        assert_attach_add_hint(&err, "PROJ-123");
        assert!(
            err.hint
                .as_deref()
                .unwrap()
                .contains("コメントには後から添付できない")
        );
    }

    #[tokio::test]
    async fn add_comment_returns_registered_attachments_from_change_log() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("設計書.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "設計書.png", "size": 3}));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(json!({
                "id": 67890,
                "content": "添付します",
                "changeLog": [
                    {
                        "field": "attachment",
                        "newValue": "設計書.png",
                        "originalValue": null,
                        "attachmentInfo": { "id": 501, "name": "設計書.png" }
                    }
                ],
                "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
                "created": "2026-07-29T10:15:06Z",
                "updated": "2026-07-29T10:15:06Z",
            }));
        });

        let result = service
            .add_comment(CommentAddInput {
                issue_key: ik("PROJ-123"),
                content: "添付します".to_string(),
                attachment_paths: vec![file_path],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        assert_eq!(result.attachments.len(), 1);
        assert_eq!(result.attachments[0].id, 501);
        assert_eq!(result.attachments[0].name, "設計書.png");
    }

    fn notify_user_mocks(server: &MockServer) {
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/users")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 2, "userId": "yamada", "name": "山田太郎"},
                {"id": 3, "userId": "sato", "name": "佐藤 太郎"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/users/myself")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 2, "userId": "yamada", "name": "山田太郎"}));
        });
    }

    fn comment_response(id: u64, content: &str) -> serde_json::Value {
        json!({
            "id": id,
            "content": content,
            "changeLog": [],
            "createdUser": { "id": 2, "userId": "yamada", "name": "山田太郎" },
            "created": "2026-07-29T10:15:06Z",
            "updated": "2026-07-29T10:15:06Z",
        })
    }

    fn edit_input(content: Option<&str>, notify: &[&str]) -> CommentEditInput {
        CommentEditInput {
            issue_key: ik("PROJ-123"),
            comment_id: 456,
            content: content.map(String::from),
            notify: notify.iter().map(|s| s.to_string()).collect(),
            no_mention: false,
        }
    }

    #[tokio::test]
    async fn edit_comment_body_only_patches_content() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("content", "修正後");
            then.status(200).json_body(comment_response(456, "修正後"));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(200).json_body(comment_response(456, "修正後"));
        });

        let comment = service
            .edit_comment(edit_input(Some("修正後"), &[]))
            .await
            .unwrap();

        assert_eq!(comment.comment.id, 456);
        patch.assert();
        notification.assert_calls(0);
    }

    #[tokio::test]
    async fn edit_comment_notify_only_does_not_patch() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "x"));
        });
        let get = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200)
                .json_body(comment_with_notified(456, "元の本文", &[4]));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("notifiedUserId[]", "3");
            then.status(200)
                .json_body(comment_response(456, "元の本文"));
        });

        let comment = service
            .edit_comment(edit_input(None, &["佐藤 太郎"]))
            .await
            .unwrap();

        assert_eq!(comment.comment.content.as_deref(), Some("元の本文"));
        notification.assert();
        get.assert();
        patch.assert_calls(0);
    }

    fn comment_with_notified(id: u64, content: &str, user_ids: &[u64]) -> serde_json::Value {
        let mut value = comment_response(id, content);
        value["notifications"] = user_ids
            .iter()
            .map(|uid| {
                json!({
                    "id": 900 + uid,
                    "alreadyRead": false,
                    "reason": 2,
                    "user": {"id": uid, "userId": "u", "name": "n"},
                    "resourceAlreadyRead": false,
                })
            })
            .collect();
        value
    }

    #[tokio::test]
    async fn edit_comment_notify_without_body_skips_already_notified_and_myself() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200)
                .json_body(comment_with_notified(456, "元の本文", &[3]));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(200).json_body(comment_response(456, "通知後"));
        });

        let result = service
            .edit_comment(edit_input(None, &["sato", "@me"]))
            .await
            .unwrap();

        notification.assert_calls(0);
        assert_eq!(result.comment.content.as_deref(), Some("元の本文"));
    }

    #[tokio::test]
    async fn edit_comment_with_body_and_notify_patches_then_notifies() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456")
                .form_urlencoded_tuple("content", "修正後");
            then.status(200)
                .json_body(comment_with_notified(456, "修正後", &[4]));
        });
        let get = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "x"));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications")
                .form_urlencoded_tuple("notifiedUserId[]", "3");
            then.status(200).json_body(comment_response(456, "通知後"));
        });

        let comment = service
            .edit_comment(edit_input(Some("修正後"), &["sato", "@me", "佐藤 太郎"]))
            .await
            .unwrap();

        assert_eq!(comment.comment.content.as_deref(), Some("通知後"));
        patch.assert();
        notification.assert();
        get.assert_calls(0);
    }

    #[tokio::test]
    async fn edit_comment_with_body_skips_users_mentioned_by_patch() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200)
                .json_body(comment_with_notified(456, "修正後", &[3]));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(200).json_body(comment_response(456, "通知後"));
        });

        let result = service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap();

        notification.assert_calls(0);
        assert_eq!(result.comment.content.as_deref(), Some("修正後"));
    }

    #[tokio::test]
    async fn edit_comment_notify_resolves_name_with_emoji_and_space() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/projects/PROJ/users");
            then.status(200).json_body(json!([
                {"id": 2, "userId": "yamada", "name": "山田太郎"},
                {"id": 5, "userId": "dummy", "name": "だみー ゆーざー🐇"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/users/myself");
            then.status(200)
                .json_body(json!({"id": 2, "userId": "yamada", "name": "山田太郎"}));
        });
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "本文"));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications")
                .form_urlencoded_tuple("notifiedUserId[]", "5");
            then.status(200).json_body(comment_response(456, "本文"));
        });

        service
            .edit_comment(edit_input(None, &["だみー ゆーざー🐇"]))
            .await
            .unwrap();

        notification.assert();
    }

    #[tokio::test]
    async fn edit_comment_without_body_and_notify_is_invalid() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let err = service
            .edit_comment(edit_input(None, &[]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
    }

    #[tokio::test]
    async fn edit_comment_forbidden_explains_own_comment_only() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(403).json_body(json!({
                "errors": [{"message": "It's not my own comment.(commentId:456)", "code": 5, "errorInfo": "", "moreInfo": ""}]
            }));
        });

        let err = service
            .edit_comment(edit_input(Some("修正後"), &[]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::Forbidden);
        assert_eq!(err.message, "コメントを編集できません");
        assert_eq!(
            err.hint.as_deref(),
            Some("編集できるのは自分が投稿したコメントだけです。コメント ID を確認してください")
        );
        assert_eq!(
            err.errors.as_ref().unwrap()[0].message,
            "It's not my own comment.(commentId:456)"
        );
    }

    #[tokio::test]
    async fn edit_comment_notification_failure_after_patch_reports_body_updated() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "修正後"));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(500).json_body(json!({
                "errors": [{"message": "boom", "code": 1, "errorInfo": "", "moreInfo": ""}]
            }));
        });

        let err = service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::BacklogInternalError);
        assert_eq!(
            err.message,
            "本文は更新しましたが、お知らせの追加に失敗しました"
        );
        assert_eq!(
            err.hint.as_deref(),
            Some("--notify だけを指定して comment edit を再実行してください")
        );
        assert_eq!(err.errors.as_ref().unwrap()[0].message, "boom");
    }

    #[tokio::test]
    async fn edit_comment_notification_forbidden_after_patch_keeps_body_updated_message() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "修正後"));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(403).json_body(json!({
                "errors": [{"message": "no permission", "code": 5, "errorInfo": "", "moreInfo": ""}]
            }));
        });

        let err = service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::Forbidden);
        assert!(err.message.starts_with("本文は更新しました"));
        assert!(err.hint.as_deref().unwrap().contains("--notify だけを指定"));
    }

    #[tokio::test]
    async fn edit_comment_resolves_myself_before_patch() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/projects/PROJ/users");
            then.status(200)
                .json_body(json!([{"id": 3, "userId": "sato", "name": "佐藤 太郎"}]));
        });
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/users/myself");
            then.status(500).json_body(json!({
                "errors": [{"message": "boom", "code": 1, "errorInfo": "", "moreInfo": ""}]
            }));
        });
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "修正後"));
        });

        service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap_err();

        patch.assert_calls(0);
    }

    #[tokio::test]
    async fn notify_unknown_user_is_reported_as_notify_target() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let err = service
            .edit_comment(edit_input(None, &["存在しない"]))
            .await
            .unwrap_err();

        assert_eq!(err.message, "通知先が見つかりません: 存在しない");
    }

    #[tokio::test]
    async fn add_comment_sends_deduplicated_notified_users() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments")
                .form_urlencoded_tuple("content", "お願いします")
                .form_urlencoded_tuple("notifiedUserId[]", "3")
                .form_urlencoded_tuple("notifiedUserId[]", "2");
            then.status(200)
                .json_body(comment_response(1, "お願いします"));
        });

        service
            .add_comment(CommentAddInput {
                issue_key: ik("PROJ-123"),
                content: "お願いします".to_string(),
                attachment_paths: vec![],
                notify: vec![
                    "佐藤 太郎".to_string(),
                    "yamada".to_string(),
                    "sato".to_string(),
                ],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_sends_multiple_notified_users() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .form_urlencoded_tuple("notifiedUserId[]", "3")
                .form_urlencoded_tuple("notifiedUserId[]", "2");
            then.status(200).json_body(created_issue_json());
        });

        service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "新機能".to_string(),
                description: None,
                priority: None,
                assignee: None,
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec!["佐藤 太郎".to_string(), "yamada".to_string()],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_sends_notified_users_with_changes() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("summary", "新件名")
                .form_urlencoded_tuple("notifiedUserId[]", "3")
                .form_urlencoded_tuple("notifiedUserId[]", "2");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input_with_summary("新件名");
        input.notify = vec!["sato".to_string(), "@me".to_string()];
        service.update_issue(input).await.unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_with_only_notify_is_no_changes() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input_with_summary("");
        input.summary = None;
        input.notify = vec!["sato".to_string()];
        let err = service.update_issue(input).await.unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        mock.assert_calls(0);
    }

    fn write_attr_mocks(server: &MockServer) {
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/categories")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 5, "name": "サーバー"},
                {"id": 6, "name": "画面"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/versions")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 7, "name": "v1.2"},
                {"id": 8, "name": "v1.3"},
            ]));
        });
    }

    fn attr_update_input(attrs: IssueAttrs) -> IssueUpdateInput {
        IssueUpdateInput {
            attrs,
            ..update_input_without_changes()
        }
    }

    fn update_input_without_changes() -> IssueUpdateInput {
        IssueUpdateInput {
            summary: None,
            ..update_input_with_summary("")
        }
    }

    #[tokio::test]
    async fn update_issue_resolves_categories_versions_and_hours() {
        let server = MockServer::start();
        write_project_mocks(&server);
        write_attr_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("categoryId[]", "5")
                .form_urlencoded_tuple("categoryId[]", "6")
                .form_urlencoded_tuple("milestoneId[]", "7")
                .form_urlencoded_tuple("versionId[]", "8")
                .form_urlencoded_tuple("estimatedHours", "2.5")
                .form_urlencoded_tuple("actualHours", "");
            then.status(200).json_body(created_issue_json());
        });

        service
            .update_issue(attr_update_input(IssueAttrs {
                categories: vec!["サーバー".to_string(), "画面".to_string()],
                milestones: vec!["v1.2".to_string()],
                versions: vec!["v1.3".to_string()],
                estimated_hours: Some("2.5".to_string()),
                actual_hours: Some(String::new()),
            }))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_clears_list_attrs_with_empty_value() {
        let server = MockServer::start();
        write_project_mocks(&server);
        write_attr_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("categoryId[]", "");
            then.status(200).json_body(created_issue_json());
        });

        service
            .update_issue(attr_update_input(IssueAttrs {
                categories: vec![String::new()],
                ..Default::default()
            }))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn issue_attrs_not_found_lists_candidates() {
        let server = MockServer::start();
        write_project_mocks(&server);
        write_attr_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let err = service
            .update_issue(attr_update_input(IssueAttrs {
                categories: vec!["不明".to_string()],
                ..Default::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.message, "カテゴリーが見つかりません: 不明");
        assert_eq!(
            err.hint.as_deref(),
            Some("このプロジェクトのカテゴリー: サーバー, 画面")
        );

        let err = service
            .update_issue(attr_update_input(IssueAttrs {
                milestones: vec!["v9".to_string()],
                ..Default::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.message, "マイルストーンが見つかりません: v9");
        assert_eq!(
            err.hint.as_deref(),
            Some("このプロジェクトのマイルストーン: v1.2, v1.3")
        );
    }

    #[tokio::test]
    async fn issue_attrs_reject_empty_mixed_with_names_and_invalid_hours() {
        let server = MockServer::start();
        write_project_mocks(&server);
        write_attr_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let err = service
            .update_issue(attr_update_input(IssueAttrs {
                versions: vec![String::new(), "v1.2".to_string()],
                ..Default::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidRequest);

        let err = service
            .update_issue(attr_update_input(IssueAttrs {
                estimated_hours: Some("abc".to_string()),
                ..Default::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert_eq!(err.message, "予定時間は数値で指定してください: abc");
    }

    fn update_input_with_summary(summary: &str) -> IssueUpdateInput {
        IssueUpdateInput {
            issue_key: ik("PROJ-99"),
            summary: Some(summary.to_string()),
            description: None,
            issue_type: None,
            status: None,
            priority: None,
            assignee: None,
            resolution: None,
            parent: None,
            start_date: None,
            due_date: None,
            fields: vec![],
            attrs: Default::default(),
            attachment_paths: vec![],
            comment: None,
            notify: vec![],
            no_mention: false,
        }
    }

    #[tokio::test]
    async fn add_attachments_rejects_silent_attachment_failure() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("shot.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/attachments")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        });

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(issue_json("PROJ-123", 123));
        });

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap_err();

        assert!(
            err.message
                .contains("1 件が課題 PROJ-123 に登録されませんでした: shot.png")
        );
        assert_attach_add_hint(&err, "PROJ-123");
    }

    #[tokio::test]
    async fn add_attachments_reports_only_unregistered_files_on_partial_failure() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.png");
        let b = dir.path().join("b.png");
        std::fs::write(&a, b"png").unwrap();
        std::fs::write(&b, b"png").unwrap();

        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-123/attachments");
            then.status(200).json_body(json!([]));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .body_includes("a.png");
            then.status(200)
                .json_body(json!({"id": 998, "name": "a.png", "size": 3}));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .body_includes("b.png");
            then.status(200)
                .json_body(json!({"id": 999, "name": "b.png", "size": 3}));
        });
        let mut issue = issue_json("PROJ-123", 123);
        issue["attachments"] = json!([{"id": 501, "name": "a.png", "size": 3}]);
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-123");
            then.status(200).json_body(issue);
        });

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![a, b],
            })
            .await
            .unwrap_err();

        assert!(
            err.message
                .contains("1 件が課題 PROJ-123 に登録されませんでした: b.png")
        );
        assert!(!err.message.contains("a.png"));
    }

    #[tokio::test]
    async fn add_attachments_ignores_concurrently_added_attachment() {
        // 添付一覧の取得から更新までの間に別の利用者が添付しても、
        // 自分が送ったファイルだけを名前とサイズで見分ける
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("shot.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/attachments")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        });

        let mut issue = issue_json("PROJ-123", 123);
        issue["attachments"] = json!([
            {"id": 501, "name": "shot.png", "size": 3},
            {"id": 502, "name": "他人の資料.pdf", "size": 4096},
        ]);

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(issue);
        });

        let result = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap();

        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].id, 501);
        assert_eq!(result.files[0].name, "shot.png");
    }

    #[tokio::test]
    async fn add_attachments_detects_drop_masked_by_concurrent_addition() {
        // 自分の添付が黙って無視され、代わりに別の利用者の添付が増えた場合。
        // 件数だけを見ていると成功と誤判定するケース
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("shot.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/attachments")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        });

        let mut issue = issue_json("PROJ-123", 123);
        issue["attachments"] = json!([{"id": 502, "name": "他人の資料.pdf", "size": 4096}]);

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(issue);
        });

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap_err();

        assert!(
            err.message
                .contains("1 件が課題 PROJ-123 に登録されませんでした: shot.png")
        );
        assert_attach_add_hint(&err, "PROJ-123");
    }

    #[tokio::test]
    async fn upload_rejects_empty_file() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("empty.txt");
        std::fs::write(&file_path, b"").unwrap();

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap_err();

        assert!(err.message.contains("空のファイルは添付できません"));
    }

    #[tokio::test]
    async fn upload_rejects_oversized_file() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("large.bin");
        std::fs::write(&file_path, vec![0u8; (MAX_ATTACHMENT_SIZE + 1) as usize]).unwrap();

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap_err();

        assert!(
            err.message
                .contains("ファイルサイズが上限(50MiB)を超えています")
        );
    }

    #[test]
    fn validate_api_path_rejects_empty() {
        let err = validate_api_path("").unwrap_err();
        assert_eq!(err.message, "API のパスが空です");
        assert_eq!(err.hint.as_deref(), Some("例: baloma api /users"));

        let err = validate_api_path("/").unwrap_err();
        assert_eq!(err.message, "API のパスが空です");
    }

    struct MentionMocks<'a> {
        project: httpmock::Mock<'a>,
        users: httpmock::Mock<'a>,
        teams: httpmock::Mock<'a>,
    }

    fn mention_users() -> serde_json::Value {
        json!([
            {"id": 2, "userId": "yamada", "name": "山田太郎"},
            {"id": 3, "userId": "sato", "name": "佐藤 太郎"},
        ])
    }

    fn mention_mocks<'a>(
        server: &'a MockServer,
        rule: &str,
        users: serde_json::Value,
    ) -> MentionMocks<'a> {
        let project = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!({
                "id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": rule
            }));
        });
        let users = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/users")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(users);
        });
        let teams = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/teams")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!([{"id": 7, "name": "開発チーム", "members": []}]));
        });
        MentionMocks {
            project,
            users,
            teams,
        }
    }

    fn comment_post<'a>(server: &'a MockServer, content: &str) -> httpmock::Mock<'a> {
        let content = content.to_string();
        server.mock(move |when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments")
                .form_urlencoded_tuple("content", content.clone());
            then.status(200).json_body(comment_response(1, &content));
        })
    }

    fn comment_add_input(content: &str, no_mention: bool) -> CommentAddInput {
        CommentAddInput {
            issue_key: ik("PROJ-123"),
            content: content.to_string(),
            attachment_paths: vec![],
            notify: vec![],
            no_mention,
        }
    }

    fn not_found(fragment: &str) -> Unresolved {
        Unresolved::NotFound {
            fragment: fragment.to_string(),
        }
    }

    #[tokio::test]
    async fn comment_without_at_sign_fetches_no_candidates() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "メンションなし");
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input("メンションなし", false))
            .await
            .unwrap();

        post.assert();
        mocks.project.assert_calls(0);
        mocks.users.assert_calls(0);
        mocks.teams.assert_calls(0);
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn comment_with_only_excluded_or_email_at_sign_fetches_no_candidates() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let text = "連絡先は foo@example.com と `@sato` です";
        let post = comment_post(&server, text);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        service
            .add_comment(comment_add_input(text, false))
            .await
            .unwrap();

        post.assert();
        mocks.users.assert_calls(0);
        mocks.teams.assert_calls(0);
    }

    #[tokio::test]
    async fn comment_converts_user_and_team_mentions() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "<@U3> さん、<@T7> に共有します");
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input(
                "@佐藤太郎 さん、@開発チーム に共有します",
                false,
            ))
            .await
            .unwrap();

        post.assert();
        mocks.project.assert_calls(1);
        mocks.users.assert_calls(1);
        mocks.teams.assert_calls(1);
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn no_mention_flag_skips_conversion_and_lookups() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "@sato です");
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input("@sato です", true))
            .await
            .unwrap();

        post.assert();
        mocks.project.assert_calls(0);
        mocks.users.assert_calls(0);
        mocks.teams.assert_calls(0);
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn text_formatting_rule_selects_exclusion_syntax() {
        let backlog_server = MockServer::start();
        mention_mocks(&backlog_server, "backlog", mention_users());
        let post = comment_post(&backlog_server, "{code}@sato{/code} <@U3>");
        let (service, _home, _guard) = service_with_isolated_cache(&backlog_server).await;
        service
            .add_comment(comment_add_input("{code}@sato{/code} @sato", false))
            .await
            .unwrap();
        post.assert();
        drop(_guard);

        let markdown_server = MockServer::start();
        mention_mocks(&markdown_server, "markdown", mention_users());
        let post = comment_post(&markdown_server, "{code}<@U3>{/code} <@U3>");
        let (service, _home, _guard) = service_with_isolated_cache(&markdown_server).await;
        service
            .add_comment(comment_add_input("{code}@sato{/code} @sato", false))
            .await
            .unwrap();
        post.assert();
    }

    #[tokio::test]
    async fn unknown_mention_on_cold_cache_does_not_refetch() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "@nobody と <@U3>");
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input("@nobody と @sato", false))
            .await
            .unwrap();

        post.assert();
        mocks.users.assert_calls(1);
        mocks.teams.assert_calls(1);
        assert_eq!(result.unresolved_mentions, vec![not_found("@nobody")]);
    }

    #[tokio::test]
    async fn unknown_mention_with_cached_candidates_refreshes_once() {
        let server = MockServer::start();
        let mut mocks = mention_mocks(&server, "markdown", mention_users());
        let first = comment_post(&server, "<@U3>");
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        service
            .add_comment(comment_add_input("@sato", false))
            .await
            .unwrap();
        first.assert();
        mocks.users.assert_calls(1);

        mocks.users.delete();
        let users = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/users")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 3, "userId": "sato", "name": "佐藤 太郎"},
                {"id": 9, "userId": "tanaka", "name": "田中 花子"},
            ]));
        });
        let second = comment_post(&server, "<@U9> と @nobody と @nobody2");
        let result = service
            .add_comment(comment_add_input("@田中花子 と @nobody と @nobody2", false))
            .await
            .unwrap();

        second.assert();
        users.assert_calls(1);
        mocks.teams.assert_calls(2);
        assert_eq!(
            result.unresolved_mentions,
            vec![not_found("@nobody"), not_found("@nobody2")]
        );
    }

    #[tokio::test]
    async fn ambiguous_mention_is_reported_with_candidates() {
        let server = MockServer::start();
        mention_mocks(
            &server,
            "markdown",
            json!([
                {"id": 3, "userId": "sato1", "name": "佐藤"},
                {"id": 4, "userId": "sato2", "name": "佐藤"},
            ]),
        );
        let post = comment_post(&server, "@佐藤 さん");
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input("@佐藤 さん", false))
            .await
            .unwrap();

        post.assert();
        assert_eq!(
            result.unresolved_mentions,
            vec![Unresolved::Ambiguous {
                fragment: "@佐藤".to_string(),
                candidates: vec!["sato1".to_string(), "sato2".to_string()],
            }]
        );
    }

    #[tokio::test]
    async fn project_format_users_and_teams_are_persisted_across_services() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "<@U3>");
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        service
            .add_comment(comment_add_input("@sato", false))
            .await
            .unwrap();

        let second_service = service_for(&server);
        second_service
            .add_comment(comment_add_input("@sato", false))
            .await
            .unwrap();

        post.assert_calls(2);
        mocks.project.assert_calls(1);
        mocks.users.assert_calls(1);
        mocks.teams.assert_calls(1);
    }

    #[tokio::test]
    async fn edit_comment_converts_content_and_reports_unresolved() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", mention_users());
        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456")
                .form_urlencoded_tuple("content", "<@U3> と @x");
            then.status(200)
                .json_body(comment_response(456, "<@U3> と @x"));
        });
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mut input = edit_input(Some("@sato と @x"), &[]);
        let result = service.edit_comment(input.clone()).await.unwrap();
        patch.assert();
        assert_eq!(result.unresolved_mentions, vec![not_found("@x")]);

        input.no_mention = true;
        input.content = Some("<@U3> と @x".to_string());
        let result = service.edit_comment(input).await.unwrap();
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn create_issue_converts_description_only() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", mention_users());
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/issueTypes")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!([{"id": 1, "name": "タスク"}]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/priorities")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([{"id": 3, "name": "中"}]));
        });
        let create = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .form_urlencoded_tuple("summary", "@sato の件")
                .form_urlencoded_tuple("description", "<@U3> お願いします @unknown");
            then.status(200).json_body(created_issue_json());
        });
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let result = service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "@sato の件".to_string(),
                description: Some("@sato お願いします @unknown".to_string()),
                priority: None,
                assignee: None,
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        create.assert();
        assert_eq!(result.unresolved_mentions, vec![not_found("@unknown")]);
    }

    #[tokio::test]
    async fn update_issue_converts_description() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", mention_users());
        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("description", "<@T7> 確認");
            then.status(200).json_body(created_issue_json());
        });
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mut input = update_input_with_summary("");
        input.summary = None;
        input.description = Some("@開発チーム 確認".to_string());
        let result = service.update_issue(input).await.unwrap();

        patch.assert();
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn update_issue_converts_comment_and_separates_unresolved() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", mention_users());
        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("summary", "新件名")
                .form_urlencoded_tuple("comment", "<@T7> 確認 @unknown");
            then.status(200).json_body(created_issue_json());
        });
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mut input = update_input_with_summary("新件名");
        input.comment = Some("@開発チーム 確認 @unknown".to_string());
        let result = service.update_issue(input).await.unwrap();

        patch.assert();
        assert!(result.unresolved_mentions.is_empty());
        assert_eq!(
            result.comment_unresolved_mentions,
            vec![not_found("@unknown")]
        );
    }

    #[tokio::test]
    async fn update_issue_with_only_comment_sends_comment_and_notify() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("comment", "確認お願いします")
                .form_urlencoded_tuple("notifiedUserId[]", "3");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input_with_summary("");
        input.summary = None;
        input.comment = Some("確認お願いします".to_string());
        input.notify = vec!["sato".to_string()];
        service.update_issue(input).await.unwrap();

        mock.assert();
    }

    fn mock_upload(server: &MockServer) -> httpmock::Mock<'_> {
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        })
    }

    fn shot_file(dir: &tempfile::TempDir) -> PathBuf {
        let path = dir.path().join("shot.png");
        std::fs::write(&path, b"png").unwrap();
        path
    }

    fn create_input_with_attach(paths: Vec<PathBuf>) -> IssueCreateInput {
        IssueCreateInput {
            project: Some("PROJ".parse().unwrap()),
            issue_type: "タスク".to_string(),
            summary: "新機能".to_string(),
            description: None,
            priority: None,
            assignee: None,
            parent: None,
            start_date: None,
            due_date: None,
            fields: vec![],
            attrs: Default::default(),
            attachment_paths: paths,
            notify: vec![],
            no_mention: false,
        }
    }

    #[tokio::test]
    async fn create_issue_sends_uploaded_attachment_ids() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let upload = mock_upload(&server);

        let mut issue = created_issue_json();
        issue["attachments"] = json!([{"id": 501, "name": "shot.png", "size": 3}]);
        let create = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(issue);
        });

        service
            .create_issue(create_input_with_attach(vec![shot_file(&dir)]))
            .await
            .unwrap();

        upload.assert();
        create.assert();
    }

    #[tokio::test]
    async fn create_issue_rejects_unregistered_attachment() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        mock_upload(&server);
        server.mock(|when, then| {
            when.method(POST).path("/api/v2/issues");
            then.status(200).json_body(created_issue_json());
        });

        let err = service
            .create_issue(create_input_with_attach(vec![shot_file(&dir)]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(err.message.contains("課題 PROJ-99 は作成しましたが"));
        assert!(err.message.contains("1 件が登録されませんでした: shot.png"));
        assert_attach_add_hint(&err, "PROJ-99");
    }

    #[tokio::test]
    async fn create_issue_validates_attachment_before_any_request() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.txt");
        std::fs::write(&empty, b"").unwrap();
        let upload = mock_upload(&server);

        let err = service
            .create_issue(create_input_with_attach(vec![shot_file(&dir), empty]))
            .await
            .unwrap_err();

        assert!(err.message.contains("空のファイルは添付できません"));
        upload.assert_calls(0);
    }

    #[tokio::test]
    async fn update_issue_with_only_attach_is_a_change() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-99/attachments");
            then.status(200)
                .json_body(json!([{"id": 500, "name": "old.png", "size": 1}]));
        });
        mock_upload(&server);

        let mut issue = created_issue_json();
        issue["attachments"] = json!([
            {"id": 500, "name": "old.png", "size": 1},
            {"id": 501, "name": "shot.png", "size": 3},
        ]);
        let update = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(issue);
        });

        let mut input = update_input_with_summary("");
        input.summary = None;
        input.attachment_paths = vec![shot_file(&dir)];
        service.update_issue(input).await.unwrap();

        update.assert();
    }

    #[tokio::test]
    async fn update_issue_sends_comment_and_attachment_in_one_request() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-99/attachments");
            then.status(200).json_body(json!([]));
        });
        mock_upload(&server);

        let mut issue = created_issue_json();
        issue["attachments"] = json!([{"id": 501, "name": "shot.png", "size": 3}]);
        let update = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("summary", "新件名")
                .form_urlencoded_tuple("comment", "修正しました")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(issue);
        });

        let mut input = update_input_with_summary("新件名");
        input.comment = Some("修正しました".to_string());
        input.attachment_paths = vec![shot_file(&dir)];
        service.update_issue(input).await.unwrap();

        update.assert();
    }

    #[tokio::test]
    async fn update_issue_rejects_unregistered_attachment() {
        // 既存の添付だけが残り、送った添付が黙って無視された場合
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
        let dir = tempfile::tempdir().unwrap();
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-99/attachments");
            then.status(200)
                .json_body(json!([{"id": 500, "name": "old.png", "size": 1}]));
        });
        mock_upload(&server);

        let mut issue = created_issue_json();
        issue["attachments"] = json!([{"id": 500, "name": "old.png", "size": 1}]);
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(issue);
        });

        let mut input = update_input_with_summary("新件名");
        input.attachment_paths = vec![shot_file(&dir)];
        let err = service.update_issue(input).await.unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(err.message.contains("課題 PROJ-99 は更新しましたが"));
        assert!(err.message.contains("1 件が登録されませんでした: shot.png"));
        assert_attach_add_hint(&err, "PROJ-99");
    }

    fn assert_attach_add_hint(err: &BalomaError, issue_key: &str) {
        let hint = err.hint.as_deref().unwrap();
        assert!(hint.contains("再実行せず"));
        assert!(hint.contains(&format!("baloma issue attach add {issue_key} <ファイル>")));
    }
}
