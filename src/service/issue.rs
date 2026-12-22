use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use jiff::Span;

use super::attachment::{
    AttachedFile, registered_attachments, validate_attachment_files, with_attachment_context,
};
use super::written::{
    self, Expected, IssueField, NotApplied, WriteFailure, WriteProblems, fill_requested_users,
    has_requested_user, text_not_applied,
};
use super::{
    ATTACHMENT_WRITE, COMMENT_WRITE, Clearable, Date, Hours, ISSUE_READ, ISSUE_WRITE, IssueKey,
    Limit, MAX_COUNT, ProjectKey, SpaceService, fetch_first,
};
use crate::client::{CommentOrder, CommentQuery, CustomFieldValues, IssueQuery, IssueWrite};
use crate::error::{BalomaError, ErrorKind, Reason};
use crate::mention::Unresolved;
use crate::models::{Comment, Issue, IssueWithParent};
use crate::resolver::{
    CustomFieldDef, CustomFieldType, ResolverKind, custom_field_item_id, format_candidates,
};

const DEFAULT_PRIORITY: &str = "中";

#[derive(Debug, Clone)]
pub(crate) struct IssueListInput {
    pub project: ProjectKey,
    pub status: StatusFilter,
    pub assignees: Vec<String>,
    pub keyword: Option<String>,
    pub due: Option<DueFilter>,
    pub parent: Option<IssueKey>,
    /// 期限の基準にする今日(ローカル日付)
    pub today: jiff::civil::Date,
    pub limit: Limit,
}

/// 期限日の上限での絞り込み
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DueFilter {
    /// 今日より前
    Overdue,
    /// 今日から指定日数後まで(期限切れを含む)
    Within(u32),
}

impl DueFilter {
    fn until(self, today: jiff::civil::Date) -> Result<jiff::civil::Date, BalomaError> {
        let days = match self {
            Self::Overdue => -1,
            Self::Within(days) => i64::from(days),
        };
        Span::new()
            .try_days(days)
            .and_then(|span| today.checked_add(span))
            .map_err(|_| {
                BalomaError::invalid_request(
                    "期限日の上限を計算できません",
                    Some("--due-within の日数を小さくしてください".to_string()),
                )
            })
    }
}

/// 状態での絞り込み
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StatusFilter {
    /// 完了扱い(設定 `done_statuses`)の状態を除く
    NotDone,
    /// 絞り込まない
    Any,
    /// 指定した状態名のいずれか
    Names(Vec<String>),
}

#[derive(Debug, Clone)]
pub(crate) struct IssueListResult {
    pub issues: Vec<IssueWithParent>,
    pub has_more: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct IssueCreateInput {
    pub project: ProjectKey,
    pub issue_type: String,
    pub summary: String,
    pub priority: Option<String>,
    pub fields: IssueFields,
}

#[derive(Debug, Clone)]
pub(crate) struct IssueUpdateInput {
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
pub(crate) struct IssueFields {
    pub description: Option<String>,
    pub assignee: Option<Clearable<String>>,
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
pub(crate) struct CustomFieldAssignment {
    pub name: String,
    pub values: Vec<String>,
}

/// 課題の作成の結果。`unresolved_mentions` は変換できずに送った `@`
#[derive(Debug)]
pub(crate) struct IssueWriteResult {
    pub issue: IssueWithParent,
    pub attachments: Vec<AttachedFile>,
    pub problems: WriteProblems,
    pub unresolved_mentions: Vec<Unresolved>,
}

/// 課題の更新の結果。直し方が違うため、変換できなかった `@` を説明とコメントで分ける
#[derive(Debug)]
pub(crate) struct IssueUpdateResult {
    pub issue: IssueWithParent,
    /// この更新で Backlog が作ったコメント。特定できなければ `None`
    pub change_comment: Option<Comment>,
    /// コメントを指定したか
    pub commented: bool,
    pub attachments: Vec<AttachedFile>,
    pub problems: WriteProblems,
    pub unresolved_mentions: Vec<Unresolved>,
    pub comment_unresolved_mentions: Vec<Unresolved>,
}

/// 更新で作られたコメントを探す範囲(新しい順の件数)
const RECENT_COMMENTS: u32 = 10;

/// 名前の一覧で指定する属性
#[derive(Debug, Clone, Copy)]
enum ListAttr {
    Category,
    Milestone,
    Version,
}

impl SpaceService {
    #[tracing::instrument(skip_all)]
    pub(crate) async fn list_issues(
        &self,
        input: IssueListInput,
    ) -> Result<IssueListResult, BalomaError> {
        let project_key = input.project;
        self.check_project(&project_key, &[ISSUE_READ])?;
        let project_id = self.resolver.resolve_project_id(&project_key).await?;

        let mut query = IssueQuery {
            project_id: Some(project_id),
            ..Default::default()
        };

        // 親の ID が要る。結果の親の解決にも使い回す
        let parent = match &input.parent {
            Some(key) => Some(self.fetch_issue(key).await?),
            None => None,
        };
        if let Some(parent) = &parent {
            query.parent_issue_ids.push(parent.id);
        }
        if let Some(due) = input.due {
            query.due_date_until = Some(due.until(input.today)?);
        }

        match &input.status {
            StatusFilter::NotDone => {
                let status_ids = self
                    .resolver
                    .status_ids_excluding(&project_key, &self.done_statuses)
                    .await?;
                if status_ids.is_empty() {
                    return Ok(IssueListResult {
                        issues: vec![],
                        has_more: false,
                    });
                }
                query.status_ids = status_ids;
            }
            StatusFilter::Any => {}
            StatusFilter::Names(names) => {
                for status_name in names {
                    let status_id = self
                        .resolver
                        .resolve_status_id(&project_key, status_name)
                        .await?;
                    query.status_ids.push(status_id);
                }
            }
        }

        for assignee in &input.assignees {
            let assignee_id = self
                .resolver
                .resolve_user_id(&project_key, assignee, ResolverKind::Assignee)
                .await?;
            query.assignee_ids.push(assignee_id);
        }

        query.keyword = input.keyword.clone();

        let count = match input.limit {
            Limit::All => {
                let issues = self.fetch_all_issues(&query, parent.as_ref()).await?;
                return Ok(IssueListResult {
                    issues,
                    has_more: false,
                });
            }
            Limit::First(count) => count.get(),
        };

        let page = |count: u32, offset: u32| IssueQuery {
            count: Some(count),
            offset: Some(offset),
            ..query.clone()
        };
        let (issues, has_more) = fetch_first(
            count,
            |request_count| {
                let query = page(request_count, 0);
                async move { self.client.get_issues(&query).await }
            },
            |_| {
                let query = page(1, count);
                async move { Ok(!self.client.get_issues(&query).await?.is_empty()) }
            },
        )
        .await?;
        let issues = self.attach_parents(issues, parent.as_ref()).await?;
        tracing::debug!(count = issues.len(), has_more, "issues listed");

        Ok(IssueListResult { issues, has_more })
    }

    /// 課題に親の課題キーを付ける。親の ID は重複を除き、結果に含まれる課題は再利用して、
    /// 残りを課題一覧 API の `id[]` でまとめて取得する。1ページ分(最大100件)を渡すこと。
    /// `known` は取得済みの課題で、親として再利用する
    async fn attach_parents(
        &self,
        issues: Vec<Issue>,
        known: Option<&Issue>,
    ) -> Result<Vec<IssueWithParent>, BalomaError> {
        let mut keys: HashMap<u64, IssueKey> = issues
            .iter()
            .chain(known)
            .map(|issue| (issue.id, issue.issue_key.clone()))
            .collect();
        let mut missing: Vec<u64> = Vec::new();
        for id in issues.iter().filter_map(|issue| issue.parent_issue_id) {
            if !keys.contains_key(&id) && !missing.contains(&id) {
                missing.push(id);
            }
        }
        if !missing.is_empty() {
            let query = IssueQuery {
                issue_ids: missing,
                count: Some(MAX_COUNT),
                ..Default::default()
            };
            for parent in self.client.get_issues(&query).await? {
                keys.insert(parent.id, parent.issue_key);
            }
        }

        issues
            .into_iter()
            .map(|issue| {
                let parent = match issue.parent_issue_id {
                    Some(id) => Some(keys.get(&id).cloned().ok_or_else(|| parent_not_found(id))?),
                    None => None,
                };
                Ok(IssueWithParent { issue, parent })
            })
            .collect()
    }

    /// 課題の親の課題キーを取得して組にする。
    /// 親は子と同じプロジェクトにあるので、子の権限検査が済んでいれば検査は要らない
    pub(super) async fn with_parent(&self, issue: Issue) -> Result<IssueWithParent, BalomaError> {
        let parent = match issue.parent_issue_id {
            Some(id) => Some(self.fetch_parent_key(id).await?),
            None => None,
        };
        Ok(IssueWithParent { issue, parent })
    }

    async fn fetch_parent_key(&self, parent_id: u64) -> Result<IssueKey, BalomaError> {
        match self.client.get_issue_by_id(parent_id).await {
            Ok(parent) => Ok(parent.issue_key),
            Err(err) if err.kind == ErrorKind::NotFound => Err(parent_not_found(parent_id)),
            Err(err) => Err(err),
        }
    }

    async fn fetch_all_issues(
        &self,
        base: &IssueQuery,
        known_parent: Option<&Issue>,
    ) -> Result<Vec<IssueWithParent>, BalomaError> {
        let mut all = Vec::new();
        let mut offset = 0u32;
        let mut pages = 0u32;

        loop {
            let query = IssueQuery {
                count: Some(MAX_COUNT),
                offset: Some(offset),
                ..base.clone()
            };

            let batch = self.client.get_issues(&query).await?;
            let batch_len = batch.len();
            all.extend(self.attach_parents(batch, known_parent).await?);
            pages += 1;

            if batch_len < MAX_COUNT as usize {
                break;
            }
            offset += MAX_COUNT;
        }

        tracing::debug!(pages, total = all.len(), "fetched all issue pages");
        Ok(all)
    }

    #[tracing::instrument(skip_all, fields(issue = %issue_key))]
    pub(crate) async fn get_issue(
        &self,
        issue_key: &IssueKey,
    ) -> Result<IssueWithParent, BalomaError> {
        self.check_project(issue_key.project_key(), &[ISSUE_READ])?;
        let issue = self.fetch_issue(issue_key).await?;
        self.with_parent(issue).await
    }

    /// 権限を検査せずに課題を取得する。`--parent` の解決など、書き込みに伴う内部の読み取りに使う。
    pub(super) async fn fetch_issue(&self, issue_key: &IssueKey) -> Result<Issue, BalomaError> {
        self.client
            .get_issue(issue_key)
            .await
            .map_err(|err| self.with_issue_context(err, issue_key))
    }

    #[tracing::instrument(skip_all)]
    pub(crate) async fn create_issue(
        &self,
        input: IssueCreateInput,
    ) -> Result<IssueWriteResult, BalomaError> {
        let project_key = input.project;
        let attachment_paths = &input.fields.attachment_paths;
        let mut required = vec![ISSUE_WRITE];
        if !attachment_paths.is_empty() {
            required.push(ATTACHMENT_WRITE);
        }
        self.check_project(&project_key, &required)?;
        validate_attachment_files(attachment_paths).await?;
        let project_id = self.resolver.resolve_project_id(&project_key).await?;

        let issue_type_id = self
            .resolver
            .resolve_issue_type_id(&project_key, &input.issue_type)
            .await?;
        self.check_required_custom_fields(&project_key, issue_type_id, &input.fields)
            .await?;

        let priority_name = input.priority.as_deref().unwrap_or(DEFAULT_PRIORITY);
        let priority_id = self.resolver.resolve_priority_id(priority_name).await?;

        let (write, unresolved_mentions, mut expected) =
            self.issue_write(&project_key, &input.fields).await?;
        expected.extend([
            Expected::text(IssueField::Summary, &input.summary),
            Expected::named(
                IssueField::IssueType,
                Some((issue_type_id, &input.issue_type)),
            ),
            Expected::named(IssueField::Priority, Some((priority_id, priority_name))),
        ]);
        let known_parent = sent_parent(&write, &input.fields);

        let uploaded = self.upload_files(attachment_paths).await?;
        let write = IssueWrite {
            project_id: Some(project_id),
            summary: Some(input.summary.clone()),
            issue_type_id: Some(issue_type_id),
            priority_id: Some(priority_id),
            attachment_ids: uploaded.iter().map(|a| a.id).collect(),
            ..write
        };

        // 作成時の not_found はプロジェクトや種別に対するものなので、
        // 課題キー向けのメッセージ(with_issue_context)には差し替えない
        let created = self
            .client
            .create_issue(&write)
            .await
            .map_err(|err| with_attachment_context(err, &uploaded))?;
        tracing::debug!(issue = %created.issue_key, "issue created");
        let (attachments, not_registered) =
            registered_attachments(&uploaded, &HashSet::new(), created.attachments.clone());
        let mut problems = WriteProblems {
            not_registered,
            ..WriteProblems::default()
        };
        let issue = self
            .with_parent_after_write(created, known_parent, &mut problems)
            .await;
        problems.not_applied = self.not_applied(&project_key, &expected, &issue).await;
        Ok(IssueWriteResult {
            issue,
            attachments,
            problems,
            unresolved_mentions,
        })
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub(crate) async fn update_issue(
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
        self.check_project(&project_key, &required)?;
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

        let (write, unresolved_mentions, mut expected) =
            self.issue_write(&project_key, &input.fields).await?;
        let known_parent = sent_parent(&write, &input.fields);
        if let Some(summary) = &input.summary {
            expected.push(Expected::text(IssueField::Summary, summary));
        }
        for (field, id, name) in [
            (IssueField::IssueType, issue_type_id, &input.issue_type),
            (IssueField::Status, status_id, &input.status),
            (IssueField::Priority, priority_id, &input.priority),
        ] {
            if let (Some(id), Some(name)) = (id, name) {
                expected.push(Expected::named(field, Some((id, name))));
            }
        }
        match (&resolution_id, &input.resolution) {
            (Some(Clearable::Set(id)), Some(Clearable::Set(name))) => {
                expected.push(Expected::named(IssueField::Resolution, Some((*id, name))));
            }
            (Some(Clearable::Clear), _) => {
                expected.push(Expected::named(IssueField::Resolution, None));
            }
            _ => {}
        }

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
            .map_err(|err| self.update_error(err, &issue_key))
            .map_err(|err| with_attachment_context(err, &uploaded))?;
        let (attachments, not_registered) =
            registered_attachments(&uploaded, &attachments_before, issue.attachments.clone());
        let mut problems = WriteProblems {
            not_registered,
            ..WriteProblems::default()
        };
        let issue = self
            .with_parent_after_write(issue, known_parent, &mut problems)
            .await;
        problems.not_applied = self.not_applied(&project_key, &expected, &issue).await;
        let change_comment = match self.find_change_comment(&issue_key, &issue.issue).await {
            Ok(comment) => Some(comment),
            Err(failure) => {
                problems.failures.push(failure);
                None
            }
        };
        if let (Some(sent), Some(comment)) = (&write.comment, &change_comment) {
            let sent = self.revert_mentions(&project_key, sent).await;
            problems.not_applied.extend(text_not_applied(
                "comment",
                &sent,
                comment.content.as_deref(),
            ));
        }
        Ok(IssueUpdateResult {
            issue,
            change_comment,
            commented: write.comment.is_some(),
            attachments,
            problems,
            unresolved_mentions,
            comment_unresolved_mentions,
        })
    }

    /// 書き込みの応答の課題に親の課題キーを付ける。送った親と同じならそのキーを使い、
    /// 同時編集などで違えば取り直す。取り直せなければ `null` にして問題に加える
    async fn with_parent_after_write(
        &self,
        issue: Issue,
        known: Option<(u64, IssueKey)>,
        problems: &mut WriteProblems,
    ) -> IssueWithParent {
        let parent = match issue.parent_issue_id {
            None => None,
            Some(id) => match known {
                Some((known_id, key)) if known_id == id => Some(key),
                _ => match self.fetch_parent_key(id).await {
                    Ok(key) => Some(key),
                    Err(err) => {
                        problems.failures.push(WriteFailure::ParentKey(err));
                        None
                    }
                },
            },
        };
        IssueWithParent { issue, parent }
    }

    async fn not_applied(
        &self,
        project_key: &ProjectKey,
        expected: &[Expected],
        issue: &IssueWithParent,
    ) -> Vec<NotApplied> {
        let mut items = written::not_applied(expected, issue);
        if has_requested_user(&items)
            && let Ok(members) = self.resolver.project_members(project_key, false).await
        {
            fill_requested_users(&mut items, &members.users);
        }
        items
    }

    /// 更新で Backlog が作ったコメント。`created` が更新の応答の `updated` と、`createdUser` が `updatedUser` と
    /// 一致するもののうち ID が最大のもの
    async fn find_change_comment(
        &self,
        issue_key: &IssueKey,
        issue: &Issue,
    ) -> Result<Comment, WriteFailure> {
        let comments = self
            .client
            .get_issue_comments(
                issue_key,
                CommentQuery {
                    order: CommentOrder::Desc,
                    count: RECENT_COMMENTS,
                    cursor: None,
                },
            )
            .await
            .map_err(WriteFailure::ChangeComment)?;
        comments
            .into_iter()
            .filter(|comment| {
                comment.created == issue.updated && comment.created_user.id == issue.updated_user.id
            })
            .max_by_key(|comment| comment.id)
            .ok_or(WriteFailure::ChangeCommentNotFound)
    }

    fn update_error(&self, err: BalomaError, issue_key: &IssueKey) -> BalomaError {
        let unchanged = err.kind == ErrorKind::InvalidRequest
            && err
                .errors
                .iter()
                .flatten()
                .any(|e| e.message == NO_CHANGE_MESSAGE);
        if unchanged {
            err.with_message_and_hint(
                format!(
                    "課題 {issue_key} は更新されず、何も書き込まれていません。指定した値がどれも今と同じか、スペースのプランで使えない項目(フリープランの開始日・予定時間・実績時間など)だけです"
                ),
                Some("今の値と、プランで使える項目かを確かめてください".to_string()),
            )
        } else {
            self.with_issue_context(err, issue_key)
        }
    }

    /// 作成と更新で共通の属性の名前を ID に解決し、送る内容と、反映を確かめる値にする。
    /// 添付はアップロードの前後で扱いが違うので呼び出し側で足す
    async fn issue_write(
        &self,
        project_key: &ProjectKey,
        fields: &IssueFields,
    ) -> Result<(IssueWrite, Vec<Unresolved>, Vec<Expected>), BalomaError> {
        let mut expected = Vec::new();
        let (description, unresolved_mentions) = match &fields.description {
            Some(description) => {
                let (description, unresolved) = self
                    .convert_mentions(project_key, description.clone(), fields.no_mention)
                    .await?;
                let sent = self.revert_mentions(project_key, &description).await;
                expected.push(Expected::text(IssueField::Description, &sent));
                (Some(description), unresolved)
            }
            None => (None, Vec::new()),
        };

        let assignee_id = match &fields.assignee {
            None => None,
            Some(Clearable::Clear) => Some(Clearable::Clear),
            Some(Clearable::Set(assignee)) => Some(Clearable::Set(
                self.resolver
                    .resolve_user_id(project_key, assignee, ResolverKind::Assignee)
                    .await?,
            )),
        };
        if let Some(id) = &assignee_id {
            expected.push(Expected::assignee(id.as_set().copied()));
        }

        // 循環や自己指定の事前検証はせず、API のエラーに任せる
        let parent_issue_id = match &fields.parent {
            None => None,
            Some(Clearable::Clear) => Some(Clearable::Clear),
            Some(Clearable::Set(key)) => Some(Clearable::Set(self.fetch_issue(key).await?.id)),
        };
        if let Some(parent) = &fields.parent {
            expected.push(Expected::parent(parent.as_set()));
        }

        for (field, date) in [
            (IssueField::StartDate, &fields.start_date),
            (IssueField::DueDate, &fields.due_date),
        ] {
            expected.extend(date.as_ref().map(|date| Expected::date(field, date)));
        }
        for (field, hours) in [
            (IssueField::EstimatedHours, &fields.estimated_hours),
            (IssueField::ActualHours, &fields.actual_hours),
        ] {
            expected.extend(hours.as_ref().map(|hours| Expected::hours(field, hours)));
        }

        let (custom_fields, custom_expected) = self
            .resolve_custom_fields(project_key, &fields.custom_fields)
            .await?;
        expected.extend(custom_expected);

        let categories = self
            .resolve_list(project_key, ListAttr::Category, fields.categories.as_ref())
            .await?;
        let milestones = self
            .resolve_list(project_key, ListAttr::Milestone, fields.milestones.as_ref())
            .await?;
        let versions = self
            .resolve_list(project_key, ListAttr::Version, fields.versions.as_ref())
            .await?;
        for (field, items) in [
            (IssueField::Category, &categories),
            (IssueField::Milestone, &milestones),
            (IssueField::Versions, &versions),
        ] {
            expected.extend(items.as_ref().map(|items| Expected::list(field, items)));
        }

        let write = IssueWrite {
            description,
            assignee_id,
            parent_issue_id,
            start_date: fields.start_date.clone(),
            due_date: fields.due_date.clone(),
            custom_fields,
            category_ids: list_ids(categories),
            milestone_ids: list_ids(milestones),
            version_ids: list_ids(versions),
            estimated_hours: fields.estimated_hours.clone(),
            actual_hours: fields.actual_hours.clone(),
            notified_user_ids: self.resolve_notify_ids(project_key, &fields.notify).await?,
            ..Default::default()
        };
        Ok((write, unresolved_mentions, expected))
    }

    /// 名前を ID に解決し、ID と名前の組にする。同じ ID は1つにまとめる。クリア指定なら解決しにいかない
    async fn resolve_list(
        &self,
        project_key: &ProjectKey,
        attr: ListAttr,
        names: Option<&Clearable<Vec<String>>>,
    ) -> Result<Option<Clearable<Vec<(u64, String)>>>, BalomaError> {
        let names = match names {
            None => return Ok(None),
            Some(Clearable::Clear) => return Ok(Some(Clearable::Clear)),
            Some(Clearable::Set(names)) => names,
        };

        let mut items: Vec<(u64, String)> = Vec::new();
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
            if !items.iter().any(|(known, _)| *known == id) {
                items.push((id, name.clone()));
            }
        }
        Ok(Some(Clearable::Set(items)))
    }

    /// 種別に当てはまる必須のカスタム属性が `--field` にないとき、API を呼ばずに止める
    async fn check_required_custom_fields(
        &self,
        project_key: &ProjectKey,
        issue_type_id: u64,
        fields: &IssueFields,
    ) -> Result<(), BalomaError> {
        let missing_in = |definitions: &[CustomFieldDef]| -> Vec<CustomFieldDef> {
            definitions
                .iter()
                .filter(|def| def.is_required_for(issue_type_id))
                .filter(|def| fields.custom_fields.iter().all(|f| f.name != def.name))
                .cloned()
                .collect()
        };
        let (definitions, cached) = self
            .resolver
            .project_custom_fields(project_key, false)
            .await?;
        let mut missing = missing_in(&definitions);
        if !missing.is_empty() && cached {
            let (definitions, _) = self
                .resolver
                .project_custom_fields(project_key, true)
                .await?;
            missing = missing_in(&definitions);
        }
        if missing.is_empty() {
            return Ok(());
        }

        let names: Vec<&str> = missing.iter().map(|def| def.name.as_str()).collect();
        let hints: Vec<String> = missing
            .iter()
            .map(|def| {
                let mut hint = format!("--field \"{}=値\"", def.name);
                if !def.items.is_empty() {
                    let items: Vec<String> = def.items.iter().map(|i| i.name.clone()).collect();
                    hint.push_str(&format!("(選べる値: {})", format_candidates(&items)));
                }
                hint
            })
            .collect();
        Err(BalomaError::invalid_request(
            format!(
                "必須のカスタム属性が指定されていません: {}",
                names.join(", ")
            ),
            Some(format!("{} の形で指定してください", hints.join(" "))),
        ))
    }

    async fn resolve_custom_fields(
        &self,
        project_key: &ProjectKey,
        assignments: &[CustomFieldAssignment],
    ) -> Result<(Vec<CustomFieldValues>, Vec<Expected>), BalomaError> {
        let mut fields = Vec::new();
        let mut expected = Vec::new();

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
            expected.push(Expected::custom(&definition, &values));
            fields.push(CustomFieldValues {
                id: definition.id,
                values,
            });
        }

        Ok((fields, expected))
    }
}

/// 変更内容が何もない更新に Backlog が返すエラーの本文(HTTP 400・コード 7)
const NO_CHANGE_MESSAGE: &str = "No comment content.";

/// `--parent` で送った親の ID と課題キー
fn sent_parent(write: &IssueWrite, fields: &IssueFields) -> Option<(u64, IssueKey)> {
    match (&write.parent_issue_id, &fields.parent) {
        (Some(Clearable::Set(id)), Some(Clearable::Set(key))) => Some((*id, key.clone())),
        _ => None,
    }
}

fn list_ids(items: Option<Clearable<Vec<(u64, String)>>>) -> Option<Clearable<Vec<u64>>> {
    items.map(|items| match items {
        Clearable::Clear => Clearable::Clear,
        Clearable::Set(items) => Clearable::Set(items.into_iter().map(|(id, _)| id).collect()),
    })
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

/// 課題が持つ親の ID から親を取得できなかったときのエラー
fn parent_not_found(parent_id: u64) -> BalomaError {
    BalomaError::new(
        ErrorKind::NotFound,
        format!("親課題を取得できません: 課題 ID {parent_id}"),
        Some(
            "親課題が削除されたか、参照できない可能性があります。Backlog の画面で確認してください"
                .to_string(),
        ),
    )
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
    use crate::service::NotAppliedKind;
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
            project: "PROJ".parse().unwrap(),
            status,
            assignees: vec![],
            keyword: None,
            due: None,
            parent: None,
            today: jiff::civil::date(2026, 10, 16),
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
            required: false,
            use_issue_type: false,
            applicable_issue_types: vec![],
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

        let issues: Vec<_> = (1..=21_u64)
            .map(|i| issue_json(&format!("PROJ-{i}"), i))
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

        let issues: Vec<_> = (1..=5_u64)
            .map(|i| issue_json(&format!("PROJ-{i}"), i))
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

        let issues: Vec<_> = (1..=100_u64)
            .map(|i| issue_json(&format!("PROJ-{i}"), i))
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

        let issues: Vec<_> = (1..=100_u64)
            .map(|i| issue_json(&format!("PROJ-{i}"), i))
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

        assert_eq!(issue.issue.issue.issue_key.to_string(), "PROJ-99");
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
            assignee: Some(Clearable::Set("@me".to_string())),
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
    async fn create_issue_checks_item_resolved_ignoring_whitespace_by_id() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);
        let mut issue = created_issue_json();
        issue["customFields"] = json!([
            {"id": 10, "fieldTypeId": 5, "name": "環境", "value": {"id": 1, "name": "本番"}},
        ]);
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .form_urlencoded_tuple("customField_10", "1");
            then.status(200).json_body(issue);
        });

        let result = service
            .create_issue(create_input(IssueFields {
                custom_fields: vec![CustomFieldAssignment {
                    name: "環境".to_string(),
                    values: vec!["本 番".to_string()],
                }],
                ..Default::default()
            }))
            .await
            .unwrap();

        assert!(result.problems.is_empty(), "{:?}", result.problems);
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

    fn mock_required_field_project(server: &MockServer) -> httpmock::Mock<'_> {
        let mut definitions = None;
        for (path, body) in [
            (
                "/api/v2/projects/PROJ",
                json!({"id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": "markdown"}),
            ),
            (
                "/api/v2/projects/PROJ/issueTypes",
                json!([{"id": 1, "name": "タスク"}, {"id": 2, "name": "バグ"}]),
            ),
            (
                "/api/v2/projects/PROJ/customFields",
                json!([
                    {"id": 10, "typeId": 5, "name": "環境", "required": true,
                     "useIssueType": false, "applicableIssueTypes": [],
                     "items": [{"id": 1, "name": "本番"}, {"id": 2, "name": "ステージング"}]},
                    {"id": 11, "typeId": 1, "name": "原因", "required": true,
                     "useIssueType": true, "applicableIssueTypes": [2], "items": []},
                    {"id": 12, "typeId": 1, "name": "メモ", "required": false,
                     "useIssueType": false, "applicableIssueTypes": [], "items": []},
                ]),
            ),
        ] {
            let mock = server.mock(|when, then| {
                when.method(GET)
                    .path(path)
                    .query_param("apiKey", "test-key");
                then.status(200).json_body(body);
            });
            if path.ends_with("customFields") {
                definitions = Some(mock);
            }
        }
        definitions.unwrap()
    }

    #[tokio::test]
    async fn create_issue_rejects_missing_required_custom_fields_without_posting() {
        let server = MockServer::start();
        let _definitions = mock_required_field_project(&server);
        let post = server.mock(|when, then| {
            when.method(POST).path("/api/v2/issues");
            then.status(200).json_body(created_issue_json());
        });
        let service = service_for(&server);

        let mut input = create_input(IssueFields::default());
        input.issue_type = "バグ".to_string();
        let err = service.create_issue(input).await.unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert_eq!(
            err.message,
            "必須のカスタム属性が指定されていません: 環境, 原因"
        );
        assert_eq!(
            err.hint.as_deref(),
            Some(
                "--field \"環境=値\"(選べる値: 本番, ステージング) --field \"原因=値\" の形で指定してください"
            )
        );
        post.assert_calls(0);
    }

    #[tokio::test]
    async fn create_issue_refreshes_stale_definitions_before_rejecting() {
        let server = MockServer::start();
        let mut definitions = mock_required_field_project(&server);
        let service = service_for(&server);
        let key = ProjectKey::parse_strict("PROJ").unwrap();
        service
            .resolver
            .project_custom_fields(&key, false)
            .await
            .unwrap();

        definitions.delete();
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/projects/PROJ/customFields");
            then.status(200).json_body(json!([]));
        });

        let mut input = create_input(IssueFields::default());
        input.issue_type = "タスク".to_string();
        let err = service.create_issue(input).await.unwrap_err();

        assert_ne!(err.kind, ErrorKind::InvalidRequest);
    }

    #[tokio::test]
    async fn create_issue_ignores_required_field_for_other_issue_type() {
        let server = MockServer::start();
        let _definitions = mock_required_field_project(&server);
        let service = service_for(&server);

        let mut input = create_input(IssueFields::default());
        input.issue_type = "タスク".to_string();
        let err = service.create_issue(input).await.unwrap_err();

        assert_eq!(err.message, "必須のカスタム属性が指定されていません: 環境");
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
    async fn update_issue_clears_assignee_without_lookup() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);
        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("assigneeId", "");
            then.status(200).json_body(created_issue_json());
        });

        service
            .update_issue(update_input(IssueFields {
                assignee: Some(Clearable::Clear),
                parent: Some(Clearable::Clear),
                ..Default::default()
            }))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_sends_empty_assignee_for_clear() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);
        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .form_urlencoded_tuple("assigneeId", "");
            then.status(200)
                .header("content-type", "application/json")
                .json_body(created_issue_json());
        });

        service
            .create_issue(create_input(IssueFields {
                assignee: Some(Clearable::Clear),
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
        mock_current_issue(&server);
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
    async fn create_issue_reports_unregistered_attachment() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        mock_upload(&server);
        server.mock(|when, then| {
            when.method(POST).path("/api/v2/issues");
            then.status(200).json_body(created_issue_json());
        });

        let result = service
            .create_issue(create_input_with_attach(vec![shot_file(&dir)]))
            .await
            .unwrap();

        assert_eq!(result.issue.issue.issue_key.to_string(), "PROJ-99");
        assert_eq!(result.problems.not_registered, ["shot.png"]);
        assert!(result.attachments.is_empty());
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
        mock_current_issue(&server);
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
        mock_current_issue(&server);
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
    async fn update_issue_reports_unregistered_attachment() {
        // 既存の添付だけが残り、送った添付が黙って無視された場合
        let server = MockServer::start();
        mock_current_issue(&server);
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
        let result = service.update_issue(input).await.unwrap();

        assert_eq!(result.problems.not_registered, ["shot.png"]);
    }

    fn date(year: i16, month: i8, day: i8) -> jiff::civil::Date {
        jiff::civil::date(year, month, day)
    }

    #[test]
    fn due_filter_computes_upper_bound_from_today() {
        let cases = [
            (DueFilter::Overdue, date(2026, 10, 16), date(2026, 10, 15)),
            (DueFilter::Within(0), date(2026, 10, 16), date(2026, 10, 16)),
            (DueFilter::Within(7), date(2026, 10, 16), date(2026, 10, 23)),
            (DueFilter::Overdue, date(2026, 11, 1), date(2026, 10, 31)),
            (DueFilter::Within(7), date(2026, 10, 28), date(2026, 11, 4)),
            (DueFilter::Overdue, date(2027, 1, 1), date(2026, 12, 31)),
            (DueFilter::Within(10), date(2026, 12, 28), date(2027, 1, 7)),
            (DueFilter::Within(1), date(2028, 2, 28), date(2028, 2, 29)),
        ];
        for (filter, today, expected) in cases {
            assert_eq!(filter.until(today).unwrap(), expected, "{filter:?} {today}");
        }
    }

    #[test]
    fn due_filter_rejects_overflowing_days() {
        let err = DueFilter::Within(u32::MAX)
            .until(date(2026, 10, 16))
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidRequest);
    }

    #[tokio::test]
    async fn list_issues_sends_due_date_until() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

        let overdue = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("projectId[]", "1")
                .query_param("dueDateUntil", "2026-10-15");
            then.status(200).json_body(json!([]));
        });
        let mut input = list_input(StatusFilter::Any, first(20));
        input.due = Some(DueFilter::Overdue);
        service.list_issues(input).await.unwrap();
        overdue.assert();

        let within = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("projectId[]", "1")
                .query_param("dueDateUntil", "2026-10-23");
            then.status(200).json_body(json!([]));
        });
        let mut input = list_input(StatusFilter::Any, first(20));
        input.due = Some(DueFilter::Within(7));
        service.list_issues(input).await.unwrap();
        within.assert();
    }

    fn with_parent_id(key: &str, id: u64, parent_id: Option<u64>) -> serde_json::Value {
        let mut issue = issue_json(key, id);
        issue["parentIssueId"] = json!(parent_id);
        issue
    }

    /// 親の取得に使う課題一覧の呼び出し(`id[]` と `count` だけを送る)
    fn parent_lookup_mock<'a>(
        server: &'a MockServer,
        ids: &[&str],
        found: serde_json::Value,
    ) -> httpmock::Mock<'a> {
        server.mock(|when, then| {
            let mut when = when
                .method(GET)
                .path("/api/v2/issues")
                .query_param("count", "100")
                .is_true(|req| {
                    let uri = req.uri();
                    let query = uri.query().unwrap_or_default();
                    !query.contains("projectId")
                        && !query.contains("statusId")
                        && !query.contains("dueDateUntil")
                        && !query.contains("parentIssueId")
                });
            for id in ids {
                when = when.query_param("id[]", *id);
            }
            then.status(200).json_body(found);
        })
    }

    #[tokio::test]
    async fn list_issues_resolves_parents_in_one_request_and_reuses_listed_issues() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

        // 課題2の親は結果内の課題1。課題3と4は同じ親7、課題5の親は8
        let issues = json!([
            with_parent_id("PROJ-1", 1, None),
            with_parent_id("PROJ-2", 2, Some(1)),
            with_parent_id("PROJ-3", 3, Some(7)),
            with_parent_id("PROJ-4", 4, Some(7)),
            with_parent_id("PROJ-5", 5, Some(8)),
        ]);
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("projectId[]", "1")
                .query_param("offset", "0");
            then.status(200).json_body(issues);
        });
        let lookup = parent_lookup_mock(
            &server,
            &["7", "8"],
            json!([issue_json("PROJ-70", 7), issue_json("PROJ-80", 8)]),
        );

        let result = service
            .list_issues(list_input(StatusFilter::Any, first(20)))
            .await
            .unwrap();

        let parents: Vec<Option<String>> = result
            .issues
            .iter()
            .map(|i| i.parent.as_ref().map(ToString::to_string))
            .collect();
        assert_eq!(
            parents,
            [
                None,
                Some("PROJ-1".to_string()),
                Some("PROJ-70".to_string()),
                Some("PROJ-70".to_string()),
                Some("PROJ-80".to_string()),
            ]
        );
        lookup.assert_calls(1);
    }

    #[tokio::test]
    async fn list_issues_skips_parent_lookup_when_all_parents_are_listed() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("projectId[]", "1");
            then.status(200).json_body(json!([
                with_parent_id("PROJ-1", 1, None),
                with_parent_id("PROJ-2", 2, Some(1)),
            ]));
        });
        let lookup = parent_lookup_mock(&server, &["1"], json!([]));

        let result = service
            .list_issues(list_input(StatusFilter::Any, first(20)))
            .await
            .unwrap();

        assert_eq!(
            result.issues[1].parent.as_ref().unwrap().to_string(),
            "PROJ-1"
        );
        lookup.assert_calls(0);
    }

    #[tokio::test]
    async fn list_issues_fails_when_parent_is_not_returned() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("projectId[]", "1");
            then.status(200)
                .json_body(json!([with_parent_id("PROJ-3", 3, Some(7))]));
        });
        parent_lookup_mock(&server, &["7"], json!([]));

        let err = service
            .list_issues(list_input(StatusFilter::Any, first(20)))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::NotFound);
        assert!(err.message.contains("親課題を取得できません"));
    }

    #[tokio::test]
    async fn list_issues_all_resolves_parents_per_page() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

        let page1: Vec<_> = (1..=100_u64)
            .map(|i| with_parent_id(&format!("PROJ-{i}"), i, Some(1000)))
            .collect();
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("projectId[]", "1")
                .query_param("offset", "0");
            then.status(200).json_body(json!(page1));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("projectId[]", "1")
                .query_param("offset", "100");
            then.status(200)
                .json_body(json!([with_parent_id("PROJ-101", 101, Some(2000))]));
        });
        let first_lookup =
            parent_lookup_mock(&server, &["1000"], json!([issue_json("PROJ-1000", 1000)]));
        let second_lookup =
            parent_lookup_mock(&server, &["2000"], json!([issue_json("PROJ-2000", 2000)]));

        let result = service
            .list_issues(list_input(StatusFilter::Any, Limit::All))
            .await
            .unwrap();

        assert_eq!(result.issues.len(), 101);
        assert_eq!(
            result.issues[0].parent.as_ref().unwrap().to_string(),
            "PROJ-1000"
        );
        assert_eq!(
            result.issues[100].parent.as_ref().unwrap().to_string(),
            "PROJ-2000"
        );
        first_lookup.assert_calls(1);
        second_lookup.assert_calls(1);
    }

    #[tokio::test]
    async fn list_issues_with_parent_filters_children_and_reuses_parent() {
        let server = MockServer::start();
        project_mocks(&server);
        let service = service_for(&server);

        let parent = server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-100");
            then.status(200).json_body(issue_json("PROJ-100", 100));
        });
        let children = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues")
                .query_param("projectId[]", "1")
                .query_param("parentIssueId[]", "100");
            then.status(200).json_body(json!([
                with_parent_id("PROJ-101", 101, Some(100)),
                with_parent_id("PROJ-102", 102, Some(100)),
            ]));
        });
        let lookup = parent_lookup_mock(&server, &["100"], json!([]));

        let mut input = list_input(StatusFilter::Any, first(20));
        input.parent = Some(ik("PROJ-100"));
        let result = service.list_issues(input).await.unwrap();

        assert_eq!(result.issues.len(), 2);
        assert!(
            result
                .issues
                .iter()
                .all(|i| i.parent.as_ref().unwrap().to_string() == "PROJ-100")
        );
        parent.assert();
        children.assert();
        lookup.assert_calls(0);
    }

    #[tokio::test]
    async fn get_issue_fetches_parent_key_by_id() {
        let server = MockServer::start();
        let service = service_for(&server);
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-101");
            then.status(200)
                .json_body(with_parent_id("PROJ-101", 101, Some(100)));
        });
        let parent = server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/100");
            then.status(200).json_body(issue_json("PROJ-100", 100));
        });

        let issue = service.get_issue(&ik("PROJ-101")).await.unwrap();

        assert_eq!(issue.parent.unwrap().to_string(), "PROJ-100");
        parent.assert();
    }

    #[tokio::test]
    async fn get_issue_without_parent_makes_no_extra_request() {
        let server = MockServer::start();
        let service = service_for(&server);
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-1");
            then.status(200).json_body(issue_json("PROJ-1", 1));
        });

        let issue = service.get_issue(&ik("PROJ-1")).await.unwrap();

        assert!(issue.parent.is_none());
    }

    #[tokio::test]
    async fn get_issue_fails_when_parent_is_not_found() {
        let server = MockServer::start();
        let service = service_for(&server);
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-101");
            then.status(200)
                .json_body(with_parent_id("PROJ-101", 101, Some(100)));
        });
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/100");
            then.status(404)
                .json_body(json!({"errors": [{"message": "No issue.", "code": 6}]}));
        });

        let err = service.get_issue(&ik("PROJ-101")).await.unwrap_err();

        assert_eq!(err.kind, ErrorKind::NotFound);
        assert!(err.message.contains("親課題を取得できません"));
    }

    #[tokio::test]
    async fn update_issue_fetches_parent_key_from_the_response() {
        let server = MockServer::start();
        let service = service_for(&server);
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/100");
            then.status(200).json_body(issue_json("PROJ-100", 100));
        });
        let patch = server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200)
                .json_body(with_parent_id("PROJ-99", 99, Some(100)));
        });

        let result = service
            .update_issue(update_input_with_summary("新件名"))
            .await
            .unwrap();

        assert_eq!(result.issue.parent.unwrap().to_string(), "PROJ-100");
        patch.assert();
    }

    #[tokio::test]
    async fn update_issue_without_parent_only_writes() {
        let server = MockServer::start();
        let service = service_for(&server);
        let get = server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(issue_json("PROJ-99", 99));
        });
        let patch = server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200)
                .json_body(with_parent_id("PROJ-99", 99, None));
        });

        let result = service
            .update_issue(update_input_with_summary("新件名"))
            .await
            .unwrap();

        assert!(result.issue.parent.is_none());
        patch.assert_calls(1);
        get.assert_calls(0);
    }

    #[tokio::test]
    async fn update_issue_reports_completed_write_when_new_parent_cannot_be_fetched() {
        let server = MockServer::start();
        let service = service_for(&server);
        let patch = server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200)
                .json_body(with_parent_id("PROJ-99", 99, Some(100)));
        });
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/100");
            then.status(404)
                .json_body(json!({"errors": [{"message": "No issue.", "code": 6}]}));
        });

        let result = service
            .update_issue(update_input_with_summary("新件名"))
            .await
            .unwrap();

        patch.assert();
        assert!(result.issue.parent.is_none());
        assert!(matches!(
            result.problems.failures.first(),
            Some(WriteFailure::ParentKey(err)) if err.message.contains("親課題を取得できません")
        ));
    }

    fn mock_recent_comments(
        server: &MockServer,
        comments: serde_json::Value,
    ) -> httpmock::Mock<'_> {
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-99/comments")
                .query_param("order", "desc")
                .query_param("count", "10");
            then.status(200).json_body(comments);
        })
    }

    fn change_comment(id: u64, created: &str, content: Option<&str>) -> serde_json::Value {
        change_comment_by(id, 1, created, content)
    }

    fn change_comment_by(
        id: u64,
        user_id: u64,
        created: &str,
        content: Option<&str>,
    ) -> serde_json::Value {
        json!({
            "id": id,
            "content": content,
            "changeLog": [
                {"field": "status", "originalValue": "未対応", "newValue": "完了"},
                {"field": "limitDate", "originalValue": "", "newValue": "2026-09-30"},
            ],
            "createdUser": {"id": user_id, "userId": "admin", "name": "admin"},
            "created": created,
            "updated": created,
        })
    }

    /// created_issue_json の updated
    const UPDATED: &str = "2026-07-30T08:09:49Z";

    #[tokio::test]
    async fn update_issue_takes_changes_from_the_comment_created_at_the_update() {
        let server = MockServer::start();
        mock_current_issue(&server);
        let service = service_for(&server);
        let mut issue = created_issue_json();
        issue["summary"] = json!("新件名");
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(issue);
        });
        let recent = mock_recent_comments(
            &server,
            json!([
                change_comment(12, "2026-07-30T09:00:00Z", Some("あとのコメント")),
                change_comment(11, UPDATED, Some("修正しました")),
                change_comment(10, "2026-07-30T08:00:00Z", None),
            ]),
        );

        let mut input = update_input_with_summary("新件名");
        input.comment = Some("修正しました".to_string());
        let result = service.update_issue(input).await.unwrap();

        recent.assert();
        assert!(result.problems.is_empty(), "{:?}", result.problems);
        assert_eq!(result.change_comment.unwrap().id, 11);
        assert!(result.commented);
    }

    #[tokio::test]
    async fn update_issue_picks_the_newest_of_change_comments_in_the_same_second() {
        let server = MockServer::start();
        mock_current_issue(&server);
        let service = service_for(&server);
        let mut issue = created_issue_json();
        issue["summary"] = json!("新件名");
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(issue);
        });
        mock_recent_comments(
            &server,
            json!([
                change_comment(10, UPDATED, None),
                change_comment(12, UPDATED, None),
                change_comment(11, UPDATED, None),
            ]),
        );

        let result = service
            .update_issue(update_input_with_summary("新件名"))
            .await
            .unwrap();

        assert!(result.problems.is_empty(), "{:?}", result.problems);
        assert_eq!(result.change_comment.unwrap().id, 12);
    }

    #[tokio::test]
    async fn update_issue_ignores_same_second_comments_by_other_users() {
        let server = MockServer::start();
        mock_current_issue(&server);
        let service = service_for(&server);
        let mut issue = created_issue_json();
        issue["summary"] = json!("新件名");
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(issue);
        });
        mock_recent_comments(
            &server,
            json!([
                change_comment_by(12, 2, UPDATED, None),
                change_comment_by(11, 1, UPDATED, None),
            ]),
        );

        let result = service
            .update_issue(update_input_with_summary("新件名"))
            .await
            .unwrap();

        assert!(result.problems.is_empty(), "{:?}", result.problems);
        assert_eq!(result.change_comment.unwrap().id, 11);
    }

    #[tokio::test]
    async fn update_issue_reports_when_no_change_comment_matches() {
        let server = MockServer::start();
        mock_current_issue(&server);
        let service = service_for(&server);
        let mut issue = created_issue_json();
        issue["summary"] = json!("新件名");
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(issue);
        });
        mock_recent_comments(
            &server,
            json!([change_comment(10, "2026-07-30T08:00:00Z", None)]),
        );

        let result = service
            .update_issue(update_input_with_summary("新件名"))
            .await
            .unwrap();

        assert!(result.change_comment.is_none());
        assert!(matches!(
            result.problems.failures.as_slice(),
            [WriteFailure::ChangeCommentNotFound]
        ));
    }

    #[tokio::test]
    async fn update_issue_reports_values_not_in_the_response() {
        let server = MockServer::start();
        mock_current_issue(&server);
        project_mocks(&server);
        let service = service_for(&server);
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/projects/PROJ/teams");
            then.status(200).json_body(json!([]));
        });
        let mut issue = created_issue_json();
        issue["assignee"] = json!(null);
        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("startDate", "2026-08-01")
                .form_urlencoded_tuple("assigneeId", "2");
            then.status(200).json_body(issue);
        });
        mock_recent_comments(&server, json!([change_comment(11, UPDATED, None)]));

        let result = service
            .update_issue(update_input(IssueFields {
                start_date: Some(Clearable::Set("2026-08-01".parse().unwrap())),
                assignee: Some(Clearable::Set("yamada".to_string())),
                ..Default::default()
            }))
            .await
            .unwrap();

        assert_eq!(
            result.problems.not_applied,
            [
                NotApplied {
                    kind: NotAppliedKind::Issue,
                    field: "assignee".to_string(),
                    requested: json!({"id": 2, "userId": "yamada", "uniqueId": null, "name": "山田太郎"}),
                    actual: json!(null),
                },
                NotApplied {
                    kind: NotAppliedKind::Issue,
                    field: "startDate".to_string(),
                    requested: json!("2026-08-01T00:00:00Z"),
                    actual: json!(null),
                },
            ]
        );
    }

    #[tokio::test]
    async fn update_issue_without_changes_says_nothing_was_written() {
        let server = MockServer::start();
        mock_current_issue(&server);
        let service = service_for(&server);
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(400).json_body(json!({
                "errors": [{"message": "No comment content.", "code": 7, "moreInfo": ""}]
            }));
        });

        let err = service
            .update_issue(update_input_with_summary("件名99"))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(err.message.contains("何も書き込まれていません"));
        assert!(err.message.contains("今と同じ"));
        assert!(err.message.contains("プランで使えない項目"));
    }

    #[tokio::test]
    async fn update_issue_with_parent_option_skips_current_issue_fetch() {
        let server = MockServer::start();
        let service = service_for(&server);
        let current = server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(created_issue_json());
        });
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-50");
            then.status(200).json_body(issue_json("PROJ-50", 50));
        });
        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("parentIssueId", "50");
            then.status(200)
                .json_body(with_parent_id("PROJ-99", 99, Some(50)));
        });

        let set = service
            .update_issue(update_input(IssueFields {
                parent: Some(Clearable::Set(ik("PROJ-50"))),
                ..Default::default()
            }))
            .await
            .unwrap();
        assert_eq!(set.issue.parent.unwrap().to_string(), "PROJ-50");

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("parentIssueId", "");
            then.status(200).json_body(created_issue_json());
        });
        let cleared = service
            .update_issue(update_input(IssueFields {
                parent: Some(Clearable::Clear),
                ..Default::default()
            }))
            .await
            .unwrap();
        assert!(cleared.issue.parent.is_none());

        current.assert_calls(0);
    }

    #[tokio::test]
    async fn create_issue_returns_input_parent_key() {
        let server = MockServer::start();
        write_project_mocks(&server);
        let service = service_for(&server);
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-100");
            then.status(200).json_body(issue_json("PROJ-100", 100));
        });
        server.mock(|when, then| {
            when.method(POST).path("/api/v2/issues");
            then.status(200)
                .json_body(with_parent_id("PROJ-99", 99, Some(100)));
        });

        let result = service
            .create_issue(create_input(IssueFields {
                parent: Some(Clearable::Set(ik("PROJ-100"))),
                ..Default::default()
            }))
            .await
            .unwrap();
        assert_eq!(result.issue.parent.unwrap().to_string(), "PROJ-100");

        let result = service
            .create_issue(create_input(IssueFields::default()))
            .await
            .unwrap();
        assert!(result.issue.parent.is_none());
    }
}
