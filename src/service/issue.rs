use std::collections::HashSet;
use std::path::PathBuf;

use super::attachment::{attachment_id_params, registered_attachments, validate_attachment_files};
use super::{
    ATTACHMENT_WRITE, COMMENT_WRITE, ClearableIssueKey, ISSUE_READ, ISSUE_WRITE, IssueKey,
    MAX_COUNT, PAGE_SIZE, ProjectKey, Service, clamp_count, with_issue_context,
};
use crate::client::Param;
use crate::error::{AttachmentOperation, BalomaError, ResolverKind};
use crate::mention::Unresolved;
use crate::models::{CustomFieldDefinition, Issue};
use crate::resolver::custom_field_item_id;

const DEFAULT_PRIORITY: &str = "中";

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

impl Service {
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

#[cfg(test)]
mod tests {
    use httpmock::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::error::ErrorKind;
    use crate::service::test_support::*;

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
}
