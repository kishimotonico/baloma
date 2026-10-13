use std::collections::HashSet;
use std::path::PathBuf;

use super::attachment::AttachmentOperation;
use super::attachment::{registered_attachments, validate_attachment_files};
use super::{
    ATTACHMENT_WRITE, COMMENT_WRITE, Clearable, Date, Hours, ISSUE_READ, ISSUE_WRITE, IssueKey,
    Limit, MAX_COUNT, PAGE_SIZE, ProjectKey, Service, with_issue_context,
};
use crate::client::{CustomFieldValues, IssueWrite, Param};
use crate::error::{BalomaError, Reason};
use crate::mention::Unresolved;
use crate::models::Issue;
use crate::resolver::{CustomFieldDef, CustomFieldType, ResolverKind, custom_field_item_id};

const DEFAULT_PRIORITY: &str = "中";

#[derive(Debug, Clone)]
pub struct IssueListInput {
    pub project: Option<ProjectKey>,
    pub status: StatusFilter,
    pub assignees: Vec<String>,
    pub keyword: Option<String>,
    pub limit: Limit,
}

/// 状態での絞り込み
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusFilter {
    /// 完了扱い(設定 `done_statuses`)の状態を除く
    NotDone,
    /// 絞り込まない
    Any,
    /// 指定した状態名のいずれか
    Names(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct IssueListResult {
    pub issues: Vec<Issue>,
    pub has_more: bool,
}

#[derive(Debug, Clone)]
pub struct IssueCreateInput {
    pub project: Option<ProjectKey>,
    pub issue_type: String,
    pub summary: String,
    pub priority: Option<String>,
    pub fields: IssueFields,
}

#[derive(Debug, Clone)]
pub struct IssueUpdateInput {
    pub issue_key: IssueKey,
    pub summary: Option<String>,
    pub issue_type: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub resolution: Option<Clearable<String>>,
    pub comment: Option<String>,
    pub fields: IssueFields,
}

/// 課題の作成と更新で共通の属性。`None` と空の項目は指定なし
#[derive(Debug, Clone, Default)]
pub struct IssueFields {
    pub description: Option<String>,
    pub assignee: Option<String>,
    pub parent: Option<Clearable<IssueKey>>,
    pub start_date: Option<Clearable<Date>>,
    pub due_date: Option<Clearable<Date>>,
    pub custom_fields: Vec<CustomFieldAssignment>,
    pub categories: Option<Clearable<Vec<String>>>,
    pub milestones: Option<Clearable<Vec<String>>>,
    pub versions: Option<Clearable<Vec<String>>>,
    pub estimated_hours: Option<Clearable<Hours>>,
    pub actual_hours: Option<Clearable<Hours>>,
    pub attachment_paths: Vec<PathBuf>,
    pub notify: Vec<String>,
    /// 本文(更新ではコメントも)の `@名前` をメンションに変換しない
    pub no_mention: bool,
}

impl IssueFields {
    /// 課題を変える指定があるか。通知先とメンション変換の有無は変更に付随するもので含めない
    fn has_changes(&self) -> bool {
        let Self {
            description,
            assignee,
            parent,
            start_date,
            due_date,
            custom_fields,
            categories,
            milestones,
            versions,
            estimated_hours,
            actual_hours,
            attachment_paths,
            notify: _,
            no_mention: _,
        } = self;
        description.is_some()
            || assignee.is_some()
            || parent.is_some()
            || start_date.is_some()
            || due_date.is_some()
            || !custom_fields.is_empty()
            || categories.is_some()
            || milestones.is_some()
            || versions.is_some()
            || estimated_hours.is_some()
            || actual_hours.is_some()
            || !attachment_paths.is_empty()
    }
}

impl IssueUpdateInput {
    fn has_changes(&self) -> bool {
        self.summary.is_some()
            || self.issue_type.is_some()
            || self.status.is_some()
            || self.priority.is_some()
            || self.resolution.is_some()
            || self.comment.is_some()
            || self.fields.has_changes()
    }
}

/// 課題のカスタム属性に設定する値。
///
/// `values` は属性の型に応じて単一または複数の値を持つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomFieldAssignment {
    pub name: String,
    pub values: Vec<String>,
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

/// 名前の一覧で指定する属性
#[derive(Debug, Clone, Copy)]
enum ListAttr {
    Category,
    Milestone,
    Version,
}

impl Service {
    #[tracing::instrument(skip_all)]
    pub async fn list_issues(&self, input: IssueListInput) -> Result<IssueListResult, BalomaError> {
        let project_key = self.resolve_project_key(input.project)?;
        self.permissions()
            .check_project(&project_key, &[ISSUE_READ])?;
        let project_id = self.resolver.resolve_project_id(&project_key).await?;

        let mut params: Vec<Param> = vec![Param::new("projectId[]", project_id.to_string())];

        match &input.status {
            StatusFilter::NotDone => {
                let status_ids = self
                    .resolver
                    .status_ids_excluding(&project_key, &self.resolved.done_statuses)
                    .await?;
                if status_ids.is_empty() {
                    return Ok(IssueListResult {
                        issues: vec![],
                        has_more: false,
                    });
                }
                for status_id in status_ids {
                    params.push(Param::new("statusId[]", status_id.to_string()));
                }
            }
            StatusFilter::Any => {}
            StatusFilter::Names(names) => {
                for status_name in names {
                    let status_id = self
                        .resolver
                        .resolve_status_id(&project_key, status_name)
                        .await?;
                    params.push(Param::new("statusId[]", status_id.to_string()));
                }
            }
        }

        for assignee in &input.assignees {
            let assignee_id = self
                .resolver
                .resolve_user_id(&project_key, assignee, ResolverKind::Assignee)
                .await?;
            params.push(Param::new("assigneeId[]", assignee_id.to_string()));
        }

        if let Some(keyword) = &input.keyword {
            params.push(Param::new("keyword", keyword.clone()));
        }

        let count = match input.limit {
            Limit::All => {
                let issues = self.fetch_all_issues(&params).await?;
                return Ok(IssueListResult {
                    issues,
                    has_more: false,
                });
            }
            Limit::First(count) => count.get(),
        };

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
        tracing::debug!(count = issues.len(), has_more, "issues listed");

        Ok(IssueListResult { issues, has_more })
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
    pub(super) async fn fetch_issue(&self, issue_key: &IssueKey) -> Result<Issue, BalomaError> {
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
        let attachment_paths = &input.fields.attachment_paths;
        let mut required = vec![ISSUE_WRITE];
        if !attachment_paths.is_empty() {
            required.push(ATTACHMENT_WRITE);
        }
        self.permissions().check_project(&project_key, &required)?;
        validate_attachment_files(attachment_paths).await?;
        let project_id = self.resolver.resolve_project_id(&project_key).await?;

        let issue_type_id = self
            .resolver
            .resolve_issue_type_id(&project_key, &input.issue_type)
            .await?;

        let priority_name = input.priority.as_deref().unwrap_or(DEFAULT_PRIORITY);
        let priority_id = self.resolver.resolve_priority_id(priority_name).await?;

        let (write, unresolved_mentions) = self.issue_write(&project_key, &input.fields).await?;

        let uploaded = self.upload_files(attachment_paths).await?;
        let write = IssueWrite {
            project_id: Some(project_id),
            summary: Some(input.summary),
            issue_type_id: Some(issue_type_id),
            priority_id: Some(priority_id),
            attachment_ids: uploaded.iter().map(|a| a.id).collect(),
            ..write
        };

        // 作成時の not_found はプロジェクトや種別に対するものなので、
        // 課題キー向けのメッセージ(with_issue_context)には差し替えない
        let created = self.client.create_issue(&write).await?;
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
        if !input.has_changes() {
            return Err(no_changes_error());
        }
        let issue_key = input.issue_key.clone();
        let project_key = issue_key.project_key().clone();
        let attachment_paths = &input.fields.attachment_paths;
        let mut required = vec![ISSUE_WRITE];
        if input.comment.is_some() {
            required.push(COMMENT_WRITE);
        }
        if !attachment_paths.is_empty() {
            required.push(ATTACHMENT_WRITE);
        }
        self.permissions().check_project(&project_key, &required)?;
        validate_attachment_files(attachment_paths).await?;

        let issue_type_id = match &input.issue_type {
            Some(name) => Some(
                self.resolver
                    .resolve_issue_type_id(&project_key, name)
                    .await?,
            ),
            None => None,
        };
        let status_id = match &input.status {
            Some(name) => Some(self.resolver.resolve_status_id(&project_key, name).await?),
            None => None,
        };
        let priority_id = match &input.priority {
            Some(name) => Some(self.resolver.resolve_priority_id(name).await?),
            None => None,
        };
        let resolution_id = match &input.resolution {
            None => None,
            Some(Clearable::Clear) => Some(Clearable::Clear),
            Some(Clearable::Set(name)) => Some(Clearable::Set(
                self.resolver.resolve_resolution_id(name).await?,
            )),
        };

        let (write, unresolved_mentions) = self.issue_write(&project_key, &input.fields).await?;

        let (comment, comment_unresolved_mentions) = match input.comment {
            Some(comment) => {
                let (comment, unresolved) = self
                    .convert_mentions(&project_key, comment, input.fields.no_mention)
                    .await?;
                (Some(comment), unresolved)
            }
            None => (None, Vec::new()),
        };

        let attachments_before = if attachment_paths.is_empty() {
            HashSet::new()
        } else {
            self.fetch_issue_attachments(&issue_key)
                .await?
                .iter()
                .map(|a| a.id)
                .collect()
        };
        let uploaded = self.upload_files(attachment_paths).await?;
        let write = IssueWrite {
            summary: input.summary,
            issue_type_id,
            status_id,
            priority_id,
            resolution_id,
            comment,
            attachment_ids: uploaded.iter().map(|a| a.id).collect(),
            ..write
        };

        tracing::debug!("updating issue");
        let issue = self
            .client
            .update_issue(&issue_key, &write)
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

    /// 作成と更新で共通の属性の名前を ID に解決し、送る内容にする。
    /// 添付はアップロードの前後で扱いが違うので呼び出し側で足す
    async fn issue_write(
        &self,
        project_key: &ProjectKey,
        fields: &IssueFields,
    ) -> Result<(IssueWrite, Vec<Unresolved>), BalomaError> {
        let (description, unresolved_mentions) = match &fields.description {
            Some(description) => {
                let (description, unresolved) = self
                    .convert_mentions(project_key, description.clone(), fields.no_mention)
                    .await?;
                (Some(description), unresolved)
            }
            None => (None, Vec::new()),
        };

        let assignee_id = match &fields.assignee {
            Some(assignee) => Some(
                self.resolver
                    .resolve_user_id(project_key, assignee, ResolverKind::Assignee)
                    .await?,
            ),
            None => None,
        };

        // 循環や自己指定の事前検証はせず、API のエラーに任せる
        let parent_issue_id = match &fields.parent {
            None => None,
            Some(Clearable::Clear) => Some(Clearable::Clear),
            Some(Clearable::Set(key)) => Some(Clearable::Set(self.fetch_issue(key).await?.id)),
        };

        let write = IssueWrite {
            description,
            assignee_id,
            parent_issue_id,
            start_date: fields.start_date.clone(),
            due_date: fields.due_date.clone(),
            custom_fields: self
                .resolve_custom_fields(project_key, &fields.custom_fields)
                .await?,
            category_ids: self
                .resolve_list(project_key, ListAttr::Category, fields.categories.as_ref())
                .await?,
            milestone_ids: self
                .resolve_list(project_key, ListAttr::Milestone, fields.milestones.as_ref())
                .await?,
            version_ids: self
                .resolve_list(project_key, ListAttr::Version, fields.versions.as_ref())
                .await?,
            estimated_hours: fields.estimated_hours.clone(),
            actual_hours: fields.actual_hours.clone(),
            notified_user_ids: self.resolve_notify_ids(project_key, &fields.notify).await?,
            ..Default::default()
        };
        Ok((write, unresolved_mentions))
    }

    /// 名前を ID に解決する。同じ ID は1つにまとめる。クリア指定なら解決しにいかない
    async fn resolve_list(
        &self,
        project_key: &ProjectKey,
        attr: ListAttr,
        names: Option<&Clearable<Vec<String>>>,
    ) -> Result<Option<Clearable<Vec<u64>>>, BalomaError> {
        let names = match names {
            None => return Ok(None),
            Some(Clearable::Clear) => return Ok(Some(Clearable::Clear)),
            Some(Clearable::Set(names)) => names,
        };

        let mut ids: Vec<u64> = Vec::new();
        for name in names {
            let id = match attr {
                ListAttr::Category => self.resolver.resolve_category_id(project_key, name).await?,
                ListAttr::Milestone => {
                    self.resolver
                        .resolve_version_id(project_key, name, ResolverKind::Milestone)
                        .await?
                }
                ListAttr::Version => {
                    self.resolver
                        .resolve_version_id(project_key, name, ResolverKind::Version)
                        .await?
                }
            };
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(Some(Clearable::Set(ids)))
    }

    async fn resolve_custom_fields(
        &self,
        project_key: &ProjectKey,
        assignments: &[CustomFieldAssignment],
    ) -> Result<Vec<CustomFieldValues>, BalomaError> {
        let mut fields = Vec::new();

        for assignment in assignments {
            let definition = self
                .resolver
                .resolve_custom_field(project_key, &assignment.name)
                .await?;
            if !definition.field_type().allows_multiple() && assignment.values.len() > 1 {
                return Err(BalomaError::invalid_request(
                    format!("カスタム属性「{}」は複数の値を持てません", assignment.name),
                    None,
                ));
            }

            let values = assignment
                .values
                .iter()
                .map(|value| custom_field_value(&definition, value))
                .collect::<Result<Vec<_>, _>>()?;
            fields.push(CustomFieldValues {
                id: definition.id,
                values,
            });
        }

        Ok(fields)
    }
}

/// カスタム属性の値を API の表記にする。空文字はクリア指定なのでそのまま送る
fn custom_field_value(field: &CustomFieldDef, value: &str) -> Result<String, BalomaError> {
    if value.is_empty() {
        return Ok(String::new());
    }

    let name = &field.name;
    match field.field_type() {
        CustomFieldType::Text | CustomFieldType::TextArea => Ok(value.to_string()),
        CustomFieldType::Numeric => {
            if value.parse::<f64>().is_err() {
                return Err(BalomaError::invalid_request(
                    format!("カスタム属性「{name}」の値が数値ではありません: {value}"),
                    Some("整数または小数(例: 42、42.5)で指定してください".to_string()),
                ));
            }
            Ok(value.to_string())
        }
        CustomFieldType::Date => {
            if value.parse::<Date>().is_err() {
                return Err(BalomaError::invalid_request(
                    format!("カスタム属性「{name}」の日付の書式が不正です: {value}"),
                    Some("yyyy-MM-dd 形式で指定してください(例: 2026-09-30)".to_string()),
                ));
            }
            Ok(value.to_string())
        }
        CustomFieldType::SingleList
        | CustomFieldType::MultipleList
        | CustomFieldType::Checkbox
        | CustomFieldType::Radio => Ok(custom_field_item_id(field, value)?.to_string()),
        // 値の書式が分からないまま送ると読めない英語のエラーになるので、
        // ここで止めて汎用の API 呼び出しに逃がす
        CustomFieldType::Unknown(type_id) => Err(BalomaError::invalid_request(
            format!("カスタム属性「{name}」の型に対応していません (typeId: {type_id})"),
            Some("この属性は Backlog API を直接呼び出して更新してください".to_string()),
        )
        .with_reason(Reason::UnsupportedCustomField)),
    }
}

/// 課題の更新で、変更する属性が1つもないときのエラー
fn no_changes_error() -> BalomaError {
    BalomaError::invalid_request(
        "変更する属性が指定されていません",
        Some("更新したい属性を1つ以上指定してください".to_string()),
    )
    .with_reason(Reason::NoIssueChanges)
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

    fn list_input(status: StatusFilter, limit: Limit) -> IssueListInput {
        IssueListInput {
            project: Some("PROJ".parse().unwrap()),
            status,
            assignees: vec![],
            keyword: None,
            limit,
        }
    }

    fn names(values: &[&str]) -> Option<Clearable<Vec<String>>> {
        Some(Clearable::Set(
            values.iter().map(|v| v.to_string()).collect(),
        ))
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
        create_input(IssueFields {
            attachment_paths: paths,
            ..Default::default()
        })
    }

    #[test]
    fn notify_and_no_mention_alone_are_not_changes() {
        let mut input = update_input(IssueFields::default());
        assert!(!input.has_changes());
        input.fields.notify = vec!["sato".to_string()];
        input.fields.no_mention = true;
        assert!(!input.has_changes());
    }

    #[test]
    fn clearing_or_attaching_is_a_change() {
        let changes = [
            IssueFields {
                categories: Some(Clearable::Clear),
                ..Default::default()
            },
            IssueFields {
                actual_hours: Some(Clearable::Clear),
                ..Default::default()
            },
            IssueFields {
                attachment_paths: vec![PathBuf::from("a.png")],
                ..Default::default()
            },
        ];
        for fields in changes {
            assert!(update_input(fields.clone()).has_changes(), "{fields:?}");
        }
        let mut input = update_input(IssueFields::default());
        input.resolution = Some(Clearable::Clear);
        assert!(input.has_changes());
    }

    #[test]
    fn custom_field_of_unknown_type_is_rejected() {
        let field = CustomFieldDef {
            id: 1,
            type_id: 99,
            name: "新しい型".to_string(),
            items: vec![],
        };
        let err = custom_field_value(&field, "値").unwrap_err();
        assert_eq!(err.reason(), Some(&Reason::UnsupportedCustomField));
        assert_eq!(custom_field_value(&field, "").unwrap(), "");
    }

    #[tokio::test]
    async fn list_issues_has_more_when_extra_item_returned() {
        // count+1 件返ると has_more=true で count 件に切り詰める
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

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
            .list_issues(list_input(StatusFilter::NotDone, first(20)))
            .await
            .unwrap();

        assert!(result.has_more);
        assert_eq!(result.issues.len(), 20);
        mock.assert();
    }

    #[tokio::test]
    async fn list_issues_has_more_false_when_within_count() {
        // count 件以下なら has_more=false
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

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
            .list_issues(list_input(StatusFilter::NotDone, first(20)))
            .await
            .unwrap();

        assert!(!result.has_more);
        assert_eq!(result.issues.len(), 5);
        mock.assert();
    }

    #[tokio::test]
    async fn list_issues_count_100_probes_next_page_and_detects_more() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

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
            .list_issues(list_input(StatusFilter::NotDone, first(100)))
            .await
            .unwrap();

        assert!(result.has_more);
        assert_eq!(result.issues.len(), 100);
        mock.assert();
        probe.assert();
    }

    #[tokio::test]
    async fn list_issues_count_100_is_not_more_at_exact_boundary() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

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
            .list_issues(list_input(StatusFilter::NotDone, first(100)))
            .await
            .unwrap();

        assert!(!result.has_more);
        assert_eq!(result.issues.len(), 100);
        mock.assert();
        probe.assert();
    }

    #[tokio::test]
    async fn list_issues_include_done_does_not_filter_by_status() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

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
            .list_issues(list_input(StatusFilter::Any, first(20)))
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

        let service = service_for(&server);

        let result = service
            .list_issues(list_input(StatusFilter::NotDone, first(20)))
            .await
            .unwrap();

        assert!(!result.has_more);
        assert!(result.issues.is_empty());
    }

    #[tokio::test]
    async fn list_issues_explicit_status_ignores_done_filter() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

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
            .list_issues(list_input(
                StatusFilter::Names(vec!["完了".to_string()]),
                first(20),
            ))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_defaults_priority_to_medium() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);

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
            .create_issue(create_input(IssueFields::default()))
            .await
            .unwrap();

        assert_eq!(issue.issue.issue_key, "PROJ-99");
        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_resolves_type_priority_and_assignee() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);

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

        let mut input = create_input(IssueFields {
            assignee: Some("@me".to_string()),
            ..Default::default()
        });
        input.priority = Some("高".to_string());
        service.create_issue(input).await.unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_sends_custom_fields_by_type() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);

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
            .create_issue(create_input(IssueFields {
                custom_fields: vec![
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
                ..Default::default()
            }))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_rejects_multiple_values_for_single_field() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);

        let err = service
            .create_issue(create_input(IssueFields {
                custom_fields: vec![CustomFieldAssignment {
                    name: "環境".to_string(),
                    values: vec!["本番".to_string(), "ステージング".to_string()],
                }],
                ..Default::default()
            }))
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
        let service = service_for(&server);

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
            .create_issue(create_input(IssueFields {
                parent: Some(Clearable::Set(ik("PROJ-100"))),
                start_date: Some("2026-08-01".parse().unwrap()),
                due_date: Some("2026-09-30".parse().unwrap()),
                ..Default::default()
            }))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_clears_parent_and_dates() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);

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
            .create_issue(create_input(IssueFields {
                parent: Some(Clearable::Clear),
                start_date: Some(Clearable::Clear),
                due_date: Some(Clearable::Clear),
                ..Default::default()
            }))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_resolves_resolution_and_sends_id_zero() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("resolutionId", "0");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input(IssueFields::default());
        input.resolution = Some(Clearable::Set("対応済み".to_string()));
        service.update_issue(input).await.unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_resolution_not_found_lists_candidates() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);

        let mut input = update_input(IssueFields::default());
        input.resolution = Some(Clearable::Set("不明".to_string()));
        let err = service.update_issue(input).await.unwrap_err();

        assert_eq!(err.message, "完了理由が見つかりません: 不明");
        assert_eq!(
            err.hint.as_deref(),
            Some("完了理由: 対応済み, 対応しない, 無効, 重複, 再現しない")
        );
    }

    #[tokio::test]
    async fn update_issue_clears_resolution() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("resolutionId", "");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input(IssueFields::default());
        input.resolution = Some(Clearable::Clear);
        service.update_issue(input).await.unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_resolves_categories_versions_and_hours() {
        let server = MockServer::start();
        write_project_mocks(&server);
        write_attr_mocks(&server);
        let service = service_for(&server);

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
            .update_issue(update_input(IssueFields {
                categories: names(&["サーバー", "画面", "サーバー"]),
                milestones: names(&["v1.2"]),
                versions: names(&["v1.3"]),
                estimated_hours: Some("2.5".parse().unwrap()),
                actual_hours: Some(Clearable::Clear),
                ..Default::default()
            }))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_clears_list_attrs_without_lookup() {
        let server = MockServer::start();
        let service = service_for(&server);

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("categoryId[]", "");
            then.status(200).json_body(created_issue_json());
        });

        service
            .update_issue(update_input(IssueFields {
                categories: Some(Clearable::Clear),
                ..Default::default()
            }))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn issue_list_attrs_not_found_lists_candidates() {
        let server = MockServer::start();
        write_project_mocks(&server);
        write_attr_mocks(&server);
        let service = service_for(&server);

        let err = service
            .update_issue(update_input(IssueFields {
                categories: names(&["不明"]),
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
            .update_issue(update_input(IssueFields {
                milestones: names(&["v9"]),
                ..Default::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.message, "マイルストーンが見つかりません: v9");
        assert_eq!(
            err.hint.as_deref(),
            Some("このプロジェクトのマイルストーン: v1.2, v1.3")
        );

        let err = service
            .update_issue(update_input(IssueFields {
                versions: names(&["v9"]),
                ..Default::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.message, "発生バージョンが見つかりません: v9");
    }

    #[tokio::test]
    async fn update_issue_without_changes_fails_before_any_request() {
        let server = MockServer::start();
        let service = service_for(&server);

        let mut input = update_input(IssueFields::default());
        input.fields.notify = vec!["sato".to_string()];
        let err = service.update_issue(input).await.unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert_eq!(err.reason(), Some(&Reason::NoIssueChanges));
    }

    #[tokio::test]
    async fn create_issue_sends_uploaded_attachment_ids() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);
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
        let service = service_for(&server);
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
        assert_attach_retry_hint(&err, "PROJ-99");
    }

    #[tokio::test]
    async fn create_issue_validates_attachment_before_any_request() {
        let server = MockServer::start();
        let service = service_for(&server);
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
        let service = service_for(&server);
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

        let input = update_input(IssueFields {
            attachment_paths: vec![shot_file(&dir)],
            ..Default::default()
        });
        service.update_issue(input).await.unwrap();

        update.assert();
    }

    #[tokio::test]
    async fn update_issue_sends_comment_and_attachment_in_one_request() {
        let server = MockServer::start();
        let service = service_for(&server);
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
        input.fields.attachment_paths = vec![shot_file(&dir)];
        service.update_issue(input).await.unwrap();

        update.assert();
    }

    #[tokio::test]
    async fn update_issue_rejects_unregistered_attachment() {
        // 既存の添付だけが残り、送った添付が黙って無視された場合
        let server = MockServer::start();
        let service = service_for(&server);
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
        input.fields.attachment_paths = vec![shot_file(&dir)];
        let err = service.update_issue(input).await.unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(err.message.contains("課題 PROJ-99 は更新しましたが"));
        assert!(err.message.contains("1 件が登録されませんでした: shot.png"));
        assert_attach_retry_hint(&err, "PROJ-99");
    }
}
