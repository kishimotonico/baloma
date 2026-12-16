//! JSON の `data` に入れる型。項目名と形は Backlog API に合わせ、使わない項目は省く。
//! 値がないときもキーは省かず、`null` か空の配列を入れる。

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::SpaceStatus;
use crate::config::ConfigSource;
use crate::error::BalomaError;
use crate::issue_key::IssueKey;
use crate::models::{
    Attachment, AttachmentInfo, ChangeLogEntry, Comment, CustomField, IssueWithParent, User,
};
use crate::permission::{
    LayerPermissions, Permission, PermissionBreakdown, PermissionLayers, PermissionTarget,
};
use crate::service::{
    AttachedFile, DownloadedAttachment, ExportedIssue, IssueUpdateResult, IssueWriteResult,
    WriteProblems,
};
use crate::space::SpaceHost;
use crate::stats::StatsResult;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UserJson {
    id: u64,
    user_id: Option<String>,
    unique_id: Option<String>,
    name: String,
}

impl From<&User> for UserJson {
    fn from(user: &User) -> Self {
        Self {
            id: user.id,
            user_id: user.user_id.clone(),
            unique_id: user.nulab_account.as_ref().map(|a| a.unique_id.clone()),
            name: user.name.clone(),
        }
    }
}

/// 名前を持つ項目(種別・状態・優先度・カテゴリーなど)
#[derive(Serialize)]
pub(crate) struct NamedJson {
    id: u64,
    name: String,
}

impl NamedJson {
    fn new(id: u64, name: &str) -> Self {
        Self {
            id,
            name: name.to_string(),
        }
    }
}

/// 一覧の1課題(本文などは含めない)
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IssueSummaryJson {
    id: u64,
    issue_key: String,
    summary: String,
    issue_type: NamedJson,
    status: NamedJson,
    priority: NamedJson,
    assignee: Option<UserJson>,
    start_date: Option<String>,
    due_date: Option<String>,
    parent_issue_id: Option<u64>,
    parent_issue_key: Option<String>,
    created: String,
    updated: String,
    url: String,
}

impl IssueSummaryJson {
    pub(crate) fn new(issue_with_parent: &IssueWithParent, space_url: &str) -> Self {
        let IssueWithParent { issue, parent } = issue_with_parent;
        Self {
            id: issue.id,
            issue_key: issue.issue_key.to_string(),
            summary: issue.summary.clone(),
            issue_type: NamedJson::new(issue.issue_type.id, &issue.issue_type.name),
            status: NamedJson::new(issue.status.id, &issue.status.name),
            priority: NamedJson::new(issue.priority.id, &issue.priority.name),
            assignee: issue.assignee.as_ref().map(UserJson::from),
            start_date: issue.start_date.clone(),
            due_date: issue.due_date.clone(),
            parent_issue_id: issue.parent_issue_id,
            parent_issue_key: parent.as_ref().map(ToString::to_string),
            created: issue.created.clone(),
            updated: issue.updated.clone(),
            url: issue.issue_key.url(space_url),
        }
    }
}

/// [`IssueSummaryJson`] の項目名。書き込みの応答を読めず、値がすべて分からないときに使う
pub(crate) const ISSUE_SUMMARY_KEYS: [&str; 14] = [
    "id",
    "issueKey",
    "summary",
    "issueType",
    "status",
    "priority",
    "assignee",
    "startDate",
    "dueDate",
    "parentIssueId",
    "parentIssueKey",
    "created",
    "updated",
    "url",
];

/// `create` の結果
#[derive(Serialize)]
pub(crate) struct IssueCreatedJson {
    #[serde(flatten)]
    issue: IssueSummaryJson,
    attachments: Vec<AttachedFileJson>,
}

impl IssueCreatedJson {
    pub(crate) fn new(result: &IssueWriteResult, space_url: &str) -> Self {
        Self {
            issue: IssueSummaryJson::new(&result.issue, space_url),
            attachments: result
                .attachments
                .iter()
                .map(AttachedFileJson::from)
                .collect(),
        }
    }
}

/// `update` の結果。`changes` は更新で作られたコメントの変更履歴で、特定できなければ `null`
#[derive(Serialize)]
pub(crate) struct IssueUpdatedJson {
    #[serde(flatten)]
    issue: IssueSummaryJson,
    changes: Option<Vec<ChangeLogJson>>,
    comment: Option<CommentRefJson>,
    attachments: Vec<AttachedFileJson>,
}

impl IssueUpdatedJson {
    pub(crate) fn new(result: &IssueUpdateResult, space_url: &str) -> Self {
        let issue_key = &result.issue.issue.issue_key;
        let comment = result.change_comment.as_ref();
        Self {
            issue: IssueSummaryJson::new(&result.issue, space_url),
            changes: comment.map(|c| {
                c.change_log
                    .iter()
                    .flatten()
                    .map(ChangeLogJson::from)
                    .collect()
            }),
            comment: comment
                .filter(|_| result.commented)
                .map(|c| CommentRefJson::new(c, space_url, issue_key)),
            attachments: result
                .attachments
                .iter()
                .map(AttachedFileJson::from)
                .collect(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct CommentRefJson {
    id: u64,
    permalink: String,
}

impl CommentRefJson {
    fn new(comment: &Comment, space_url: &str, issue_key: &IssueKey) -> Self {
        Self {
            id: comment.id,
            permalink: issue_key.comment_url(space_url, comment.id),
        }
    }
}

/// `comment add` / `edit` の結果。本文は返さない
#[derive(Serialize)]
pub(crate) struct CommentWrittenJson {
    #[serde(flatten)]
    comment: CommentRefJson,
    attachments: Vec<AttachedFileJson>,
}

impl CommentWrittenJson {
    pub(crate) fn new(comment: &Comment, space_url: &str, issue_key: &IssueKey) -> Self {
        Self {
            comment: CommentRefJson::new(comment, space_url, issue_key),
            attachments: comment.attachments().map(AttachedFileJson::from).collect(),
        }
    }
}

#[derive(Serialize)]
struct NotAppliedJson<'a> {
    field: &'a str,
    requested: &'a serde_json::Value,
    actual: &'a serde_json::Value,
}

/// `already_written` の `details`。成功したときの `data` に、反映されなかった項目と登録されなかった添付を足す。
/// `data` が配列(`attach add`)なら `{attachments, notRegistered}` にする
pub(crate) fn written_details(
    data: &impl Serialize,
    problems: &WriteProblems,
) -> Result<serde_json::Value, BalomaError> {
    let data = serde_json::to_value(data)
        .map_err(|e| BalomaError::internal_error(format!("JSON の生成に失敗しました: {e}")))?;
    let not_registered = serde_json::json!(problems.not_registered);
    Ok(match data {
        serde_json::Value::Object(mut map) => {
            let not_applied: Vec<NotAppliedJson> = problems
                .not_applied
                .iter()
                .map(|item| NotAppliedJson {
                    field: &item.field,
                    requested: &item.requested,
                    actual: &item.actual,
                })
                .collect();
            map.insert("notApplied".to_string(), serde_json::json!(not_applied));
            map.insert("notRegistered".to_string(), not_registered);
            serde_json::Value::Object(map)
        }
        other => serde_json::json!({"attachments": other, "notRegistered": not_registered}),
    })
}

/// 書き込みの応答を読めなかったときの `details`。`keys` の値はすべて `null`
pub(crate) fn unknown_written_details(keys: &[&str]) -> serde_json::Value {
    let mut map: serde_json::Map<String, serde_json::Value> = keys
        .iter()
        .map(|key| ((*key).to_string(), serde_json::Value::Null))
        .collect();
    map.insert("notApplied".to_string(), serde_json::json!([]));
    map.insert("notRegistered".to_string(), serde_json::json!([]));
    serde_json::Value::Object(map)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IssueJson {
    #[serde(flatten)]
    summary: IssueSummaryJson,
    description: String,
    category: Vec<NamedJson>,
    milestone: Vec<NamedJson>,
    versions: Vec<NamedJson>,
    resolution: Option<NamedJson>,
    estimated_hours: Option<f64>,
    actual_hours: Option<f64>,
    created_user: UserJson,
    updated_user: UserJson,
    attachments: Vec<AttachmentJson>,
    custom_fields: Vec<CustomFieldJson>,
}

impl IssueJson {
    pub(crate) fn new(issue_with_parent: &IssueWithParent, space_url: &str) -> Self {
        let issue = &issue_with_parent.issue;
        Self {
            summary: IssueSummaryJson::new(issue_with_parent, space_url),
            description: issue.description.clone(),
            category: issue
                .category
                .iter()
                .map(|c| NamedJson::new(c.id, &c.name))
                .collect(),
            milestone: issue
                .milestone
                .iter()
                .map(|v| NamedJson::new(v.id, &v.name))
                .collect(),
            versions: issue
                .versions
                .iter()
                .map(|v| NamedJson::new(v.id, &v.name))
                .collect(),
            resolution: issue
                .resolution
                .as_ref()
                .map(|r| NamedJson::new(r.id, &r.name)),
            estimated_hours: issue.estimated_hours,
            actual_hours: issue.actual_hours,
            created_user: (&issue.created_user).into(),
            updated_user: (&issue.updated_user).into(),
            attachments: issue.attachments.iter().map(AttachmentJson::from).collect(),
            custom_fields: issue
                .custom_fields
                .iter()
                .map(CustomFieldJson::from)
                .collect(),
        }
    }
}

/// カスタム属性。値の形は API のまま
#[derive(Serialize)]
pub(crate) struct CustomFieldJson {
    id: u64,
    name: String,
    value: serde_json::Value,
}

impl From<&CustomField> for CustomFieldJson {
    fn from(field: &CustomField) -> Self {
        Self {
            id: field.id,
            name: field.name.clone(),
            value: field.trimmed_value(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct AttachmentJson {
    id: u64,
    name: String,
    size: u64,
    created: Option<String>,
}

impl From<&Attachment> for AttachmentJson {
    fn from(attachment: &Attachment) -> Self {
        Self {
            id: attachment.id,
            name: attachment.name.clone(),
            size: attachment.size,
            created: attachment.created.clone(),
        }
    }
}

/// 登録した添付(`attach add` とコメントの添付)
#[derive(Serialize)]
pub(crate) struct AttachedFileJson {
    id: u64,
    name: String,
}

impl From<&AttachedFile> for AttachedFileJson {
    fn from(file: &AttachedFile) -> Self {
        Self {
            id: file.id,
            name: file.name.clone(),
        }
    }
}

impl From<&AttachmentInfo> for AttachedFileJson {
    fn from(info: &AttachmentInfo) -> Self {
        Self {
            id: info.id,
            name: info.name.clone(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct DownloadedFileJson {
    id: u64,
    name: String,
    path: String,
    size: u64,
}

impl From<&DownloadedAttachment> for DownloadedFileJson {
    fn from(file: &DownloadedAttachment) -> Self {
        Self {
            id: file.id,
            name: file.name.clone(),
            path: file.path.display().to_string(),
            size: file.size,
        }
    }
}

/// コメント(一覧・追加・編集で共通)
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommentJson {
    id: u64,
    content: Option<String>,
    created_user: UserJson,
    created: String,
    updated: String,
    permalink: String,
    attachments: Vec<AttachedFileJson>,
    change_log: Option<Vec<ChangeLogJson>>,
}

/// コメントでの変更。説明は値が長いため省き、`values_omitted` で示す
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangeLogJson {
    field: String,
    original_value: Option<serde_json::Value>,
    new_value: Option<serde_json::Value>,
    values_omitted: bool,
}

impl From<&ChangeLogEntry> for ChangeLogJson {
    fn from(entry: &ChangeLogEntry) -> Self {
        let omitted = entry.is_description();
        // API は値がない側を項目によって null と空文字で返すので、null にそろえる
        let value = |value: &Option<serde_json::Value>| match value {
            _ if omitted => None,
            Some(serde_json::Value::String(s)) if s.is_empty() => None,
            other => other.clone(),
        };
        Self {
            field: entry.name().to_string(),
            original_value: value(&entry.original_value),
            new_value: value(&entry.new_value),
            values_omitted: omitted,
        }
    }
}

impl CommentJson {
    /// 変更内容(`changeLog`)は `null`。付けるときは [`Self::with_change_log`]
    pub(crate) fn new(comment: &Comment, space_url: &str, issue_key: &IssueKey) -> Self {
        Self {
            change_log: None,
            id: comment.id,
            content: comment.content.clone(),
            created_user: (&comment.created_user).into(),
            created: comment.created.clone(),
            updated: comment.updated.clone(),
            permalink: issue_key.comment_url(space_url, comment.id),
            attachments: comment.attachments().map(AttachedFileJson::from).collect(),
        }
    }

    pub(crate) fn with_change_log(self, comment: &Comment) -> Self {
        let entries = comment.change_log.as_deref().unwrap_or(&[]);
        Self {
            change_log: Some(entries.iter().map(ChangeLogJson::from).collect()),
            ..self
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportJson {
    issue_key: String,
    space: String,
    dir: String,
    files: Vec<String>,
}

impl From<&ExportedIssue> for ExportJson {
    fn from(exported: &ExportedIssue) -> Self {
        Self {
            issue_key: exported.key.clone(),
            space: exported.space.to_string(),
            dir: exported.dir.display().to_string(),
            files: exported.files.clone(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LoginJson {
    space: String,
    user: UserJson,
}

impl LoginJson {
    pub(crate) fn new(host: &SpaceHost, user: &User) -> Self {
        Self {
            space: host.to_string(),
            user: user.into(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct LogoutJson {
    removed: bool,
    space: Option<String>,
    message: String,
}

impl LogoutJson {
    pub(crate) fn new(removed: Option<&SpaceHost>, message: &str) -> Self {
        Self {
            removed: removed.is_some(),
            space: removed.map(ToString::to_string),
            message: message.to_string(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuthStatusJson {
    space: String,
    api_key_source: &'static str,
    usable_in: Option<Vec<String>>,
    usable_here: bool,
    user: Option<UserJson>,
    error: Option<ErrorJson>,
}

#[derive(Serialize)]
struct ErrorJson {
    code: &'static str,
    message: String,
}

impl From<&SpaceStatus> for AuthStatusJson {
    fn from(status: &SpaceStatus) -> Self {
        Self {
            space: status.host.to_string(),
            api_key_source: match status.source {
                ConfigSource::Env => "env",
                ConfigSource::File => "file",
            },
            usable_in: status.usable_in.as_ref().map(|places| {
                places
                    .iter()
                    .map(|place| place.display().to_string())
                    .collect()
            }),
            usable_here: status.usable_here,
            user: status.user.as_ref().ok().map(UserJson::from),
            error: status.user.as_ref().err().map(|error| ErrorJson {
                code: error.code(),
                message: error.message.clone(),
            }),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PermissionShowJson {
    global_config_path: Option<String>,
    local_config_path: Option<String>,
    targets: Vec<PermissionTargetJson>,
}

impl PermissionShowJson {
    pub(crate) fn new(layers: &PermissionLayers, targets: &[PermissionTarget]) -> Self {
        let path = |path: Option<&std::path::Path>| path.map(|p| p.display().to_string());
        Self {
            global_config_path: path(layers.global_config_path()),
            local_config_path: path(layers.local_config_path()),
            targets: targets
                .iter()
                .map(|target| PermissionTargetJson::new(target, layers.breakdown(target)))
                .collect(),
        }
    }
}

/// スペースとプロジェクトは、全体の既定なら両方 `null`、スペースの既定ならプロジェクトが `null`。
#[derive(Serialize)]
struct PermissionTargetJson {
    space: Option<String>,
    project: Option<String>,
    global: PermissionLayerJson,
    local: Option<PermissionLayerJson>,
    effective: Vec<String>,
}

impl PermissionTargetJson {
    fn new(target: &PermissionTarget, breakdown: PermissionBreakdown) -> Self {
        Self {
            space: target.space().map(ToString::to_string),
            project: target.project().map(ToString::to_string),
            global: PermissionLayerJson::from(&breakdown.global),
            local: breakdown.local.as_ref().map(PermissionLayerJson::from),
            effective: permission_strings(&breakdown.effective),
        }
    }
}

#[derive(Serialize)]
struct PermissionLayerJson {
    permissions: Vec<String>,
    source: &'static str,
}

impl From<&LayerPermissions> for PermissionLayerJson {
    fn from(layer: &LayerPermissions) -> Self {
        Self {
            permissions: permission_strings(&layer.permissions),
            source: layer.source.as_str(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatsJson<'a> {
    spaces: Vec<SpaceStatsJson<'a>>,
}

/// `space` はスペースを記録していない古いログ行の集計で `null`
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SpaceStatsJson<'a> {
    space: Option<&'a str>,
    total_requests: u64,
    by_command: &'a BTreeMap<String, u64>,
    by_status: &'a BTreeMap<String, u64>,
}

impl<'a> From<&'a StatsResult> for StatsJson<'a> {
    fn from(stats: &'a StatsResult) -> Self {
        Self {
            spaces: stats
                .spaces
                .iter()
                .map(|s| SpaceStatsJson {
                    space: s.space.as_deref(),
                    total_requests: s.total_requests,
                    by_command: &s.by_command,
                    by_status: &s.by_status,
                })
                .collect(),
        }
    }
}

fn permission_strings(permissions: &BTreeSet<Permission>) -> Vec<String> {
    permissions.iter().map(Permission::to_string).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::models::{
        Category, ChangeLogEntry, Issue, IssueType, NulabAccount, Priority, Resolution, Status,
        Version,
    };

    fn with_parent(mut issue: Issue, parent: Option<&str>) -> IssueWithParent {
        issue.parent_issue_id = parent.map(|_| 10);
        IssueWithParent {
            issue,
            parent: parent.map(|key| key.parse().unwrap()),
        }
    }

    fn user(id: u64, user_id: Option<&str>, name: &str) -> User {
        User {
            id,
            user_id: user_id.map(str::to_string),
            name: name.to_string(),
            nulab_account: None,
        }
    }

    fn sample_issue() -> Issue {
        Issue {
            id: 42,
            issue_key: "PROJ-123".parse().unwrap(),
            summary: "ログイン画面のエラー".to_string(),
            description: "本番環境で 500 エラー".to_string(),
            issue_type: IssueType {
                id: 1,
                name: "バグ".to_string(),
            },
            status: Status {
                id: 1,
                name: "未対応".to_string(),
            },
            priority: Priority {
                id: 2,
                name: "高".to_string(),
            },
            assignee: Some(user(2, Some("yamada"), "山田太郎")),
            category: vec![Category {
                id: 1,
                name: "UI".to_string(),
            }],
            versions: vec![Version {
                id: 1,
                name: "v1.0".to_string(),
            }],
            milestone: vec![Version {
                id: 2,
                name: "M1".to_string(),
            }],
            start_date: Some("2026-08-01".to_string()),
            due_date: Some("2026-09-30".to_string()),
            estimated_hours: Some(4.0),
            actual_hours: None,
            parent_issue_id: Some(10),
            resolution: Some(Resolution {
                id: 1,
                name: "対応済み".to_string(),
            }),
            created_user: user(1, Some("admin"), "admin"),
            created: "2026-07-23T06:10:15Z".to_string(),
            updated_user: user(1, Some("admin"), "admin"),
            updated: "2026-07-30T08:09:49Z".to_string(),
            custom_fields: vec![],
            attachments: vec![Attachment {
                id: 1,
                name: "画面設計.png".to_string(),
                size: 100,
                created: None,
            }],
        }
    }

    const SPACE: &str = "https://example.backlog.com";

    #[test]
    fn user_flattens_unique_id_and_keeps_null_keys() {
        let mut nulab = user(100, None, "山田太郎");
        nulab.nulab_account = Some(NulabAccount {
            unique_id: "taro_yamada".to_string(),
        });

        assert_eq!(
            serde_json::to_value(UserJson::from(&nulab)).unwrap(),
            json!({"id": 100, "userId": null, "uniqueId": "taro_yamada", "name": "山田太郎"})
        );
    }

    #[test]
    fn issue_summary_has_user_assignee_and_url() {
        let value = serde_json::to_value(IssueSummaryJson::new(
            &with_parent(sample_issue(), Some("PROJ-10")),
            SPACE,
        ))
        .unwrap();

        assert_eq!(
            value,
            json!({
                "id": 42,
                "issueKey": "PROJ-123",
                "summary": "ログイン画面のエラー",
                "issueType": {"id": 1, "name": "バグ"},
                "status": {"id": 1, "name": "未対応"},
                "priority": {"id": 2, "name": "高"},
                "assignee": {"id": 2, "userId": "yamada", "uniqueId": null, "name": "山田太郎"},
                "startDate": "2026-08-01",
                "dueDate": "2026-09-30",
                "parentIssueId": 10,
                "parentIssueKey": "PROJ-10",
                "created": "2026-07-23T06:10:15Z",
                "updated": "2026-07-30T08:09:49Z",
                "url": "https://example.backlog.com/view/PROJ-123",
            })
        );
    }

    #[test]
    fn issue_summary_keys_match_the_json() {
        let value = serde_json::to_value(IssueSummaryJson::new(
            &with_parent(sample_issue(), None),
            SPACE,
        ))
        .unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut expected = ISSUE_SUMMARY_KEYS.to_vec();
        keys.sort_unstable();
        expected.sort_unstable();
        assert_eq!(keys, expected);
    }

    #[test]
    fn written_details_add_problems_to_data() {
        let problems = WriteProblems {
            not_applied: vec![crate::service::NotApplied {
                kind: crate::service::NotAppliedKind::Issue,
                field: "startDate".to_string(),
                requested: json!("2026-08-01T00:00:00Z"),
                actual: json!(null),
            }],
            not_registered: vec!["a.png".to_string()],
            failures: vec![],
        };
        assert_eq!(
            written_details(&json!({"id": 1}), &problems).unwrap(),
            json!({
                "id": 1,
                "notApplied": [{"field": "startDate", "requested": "2026-08-01T00:00:00Z", "actual": null}],
                "notRegistered": ["a.png"],
            })
        );
        assert_eq!(
            written_details(&json!([{"id": 2, "name": "b.png"}]), &problems).unwrap(),
            json!({"attachments": [{"id": 2, "name": "b.png"}], "notRegistered": ["a.png"]})
        );
    }

    #[test]
    fn issue_detail_maps_names_and_keeps_empty_values() {
        let value = serde_json::to_value(IssueJson::new(
            &with_parent(sample_issue(), Some("PROJ-10")),
            SPACE,
        ))
        .unwrap();
        assert_eq!(value["issueKey"], "PROJ-123");
        assert!(value.get("key").is_none());
        assert_eq!(value["description"], "本番環境で 500 エラー");
        assert_eq!(value["category"], json!([{"id": 1, "name": "UI"}]));
        assert_eq!(value["milestone"], json!([{"id": 2, "name": "M1"}]));
        assert_eq!(value["versions"], json!([{"id": 1, "name": "v1.0"}]));
        assert_eq!(value["resolution"], json!({"id": 1, "name": "対応済み"}));
        assert_eq!(value["parentIssueKey"], "PROJ-10");
        assert_eq!(value["parentIssueId"], 10);
        assert_eq!(value["createdUser"]["userId"], "admin");
        assert_eq!(
            value["attachments"],
            json!([{"id": 1, "name": "画面設計.png", "size": 100, "created": null}])
        );

        let mut issue = sample_issue();
        issue.assignee = None;
        issue.category.clear();
        issue.resolution = None;
        issue.attachments.clear();
        let value = serde_json::to_value(IssueJson::new(&with_parent(issue, None), SPACE)).unwrap();
        assert_eq!(value["assignee"], json!(null));
        assert_eq!(value["parentIssueId"], json!(null));
        assert_eq!(value["parentIssueKey"], json!(null));
        assert_eq!(value["category"], json!([]));
        assert_eq!(value["resolution"], json!(null));
        assert_eq!(value["attachments"], json!([]));
        assert_eq!(value["customFields"], json!([]));
    }

    #[test]
    fn custom_fields_keep_id_name_value_and_trim_list_items() {
        let mut issue = sample_issue();
        issue.custom_fields = [
            ("環境", json!({"id": 3, "name": "本番", "displayOrder": 0})),
            (
                "影響範囲",
                json!([{"id": 1, "name": "全体"}, {"id": 2, "name": "一部"}]),
            ),
            ("メモ", json!("テキスト")),
            ("見積", json!(42)),
            ("期日", json!(null)),
        ]
        .into_iter()
        .zip(10..)
        .map(|((name, value), id)| CustomField {
            id,
            name: name.to_string(),
            value,
        })
        .collect();

        let value = serde_json::to_value(IssueJson::new(&with_parent(issue, None), SPACE)).unwrap();
        assert_eq!(
            value["customFields"],
            json!([
                {"id": 10, "name": "環境", "value": {"id": 3, "name": "本番"}},
                {"id": 11, "name": "影響範囲", "value": [{"id": 1, "name": "全体"}, {"id": 2, "name": "一部"}]},
                {"id": 12, "name": "メモ", "value": "テキスト"},
                {"id": 13, "name": "見積", "value": 42},
                {"id": 14, "name": "期日", "value": null},
            ])
        );
    }

    #[test]
    fn change_log_empty_string_values_become_null() {
        let entry = |field: &str, from: Option<&str>, to: Option<&str>| ChangeLogEntry {
            field: field.to_string(),
            original_value: from.map(|v| json!(v)),
            new_value: to.map(|v| json!(v)),
            attachment_info: None,
        };
        let value =
            |entry: ChangeLogEntry| serde_json::to_value(ChangeLogJson::from(&entry)).unwrap();

        assert_eq!(
            value(entry("component", Some(""), Some("UI"))),
            json!({"field": "category", "originalValue": null, "newValue": "UI", "valuesOmitted": false})
        );
        assert_eq!(
            value(entry("limitDate", Some("2026-10-01"), None)),
            json!({"field": "dueDate", "originalValue": "2026-10-01", "newValue": null, "valuesOmitted": false})
        );
    }

    #[test]
    fn export_uses_issue_key() {
        let exported = ExportedIssue {
            key: "PROJ-123".to_string(),
            space: SpaceHost::parse_input("example.backlog.com").unwrap(),
            dir: "/tmp/PROJ-123".into(),
            files: vec!["issue.md".to_string()],
        };
        assert_eq!(
            serde_json::to_value(ExportJson::from(&exported)).unwrap(),
            json!({
                "issueKey": "PROJ-123",
                "space": "example.backlog.com",
                "dir": "/tmp/PROJ-123",
                "files": ["issue.md"],
            })
        );
    }

    #[test]
    fn comment_has_permalink_and_attachments_from_change_log() {
        let comment = Comment {
            id: 67890,
            content: None,
            change_log: Some(vec![
                ChangeLogEntry {
                    field: "status".to_string(),
                    new_value: Some(json!("処理中")),
                    original_value: Some(json!("未対応")),
                    attachment_info: None,
                },
                ChangeLogEntry {
                    field: "attachment".to_string(),
                    new_value: Some(json!("設計書.png")),
                    original_value: None,
                    attachment_info: Some(AttachmentInfo {
                        id: 501,
                        name: "設計書.png".to_string(),
                    }),
                },
            ]),
            created_user: user(2, Some("sato"), "佐藤花子"),
            created: "2026-07-29T10:15:06Z".to_string(),
            updated: "2026-07-29T10:15:06Z".to_string(),
            notifications: vec![],
        };

        assert_eq!(
            serde_json::to_value(CommentJson::new(
                &comment,
                SPACE,
                &"PROJ-123".parse().unwrap()
            ))
            .unwrap(),
            json!({
                "id": 67890,
                "content": null,
                "createdUser": {"id": 2, "userId": "sato", "uniqueId": null, "name": "佐藤花子"},
                "created": "2026-07-29T10:15:06Z",
                "updated": "2026-07-29T10:15:06Z",
                "permalink": "https://example.backlog.com/view/PROJ-123#comment-67890",
                "attachments": [{"id": 501, "name": "設計書.png"}],
                "changeLog": null,
            })
        );
    }

    #[test]
    fn comment_change_log_uses_converted_field_names() {
        let entry = |field: &str, from: &str, to: &str| ChangeLogEntry {
            field: field.to_string(),
            new_value: Some(json!(to)),
            original_value: Some(json!(from)),
            attachment_info: None,
        };
        let comment = Comment {
            id: 67892,
            content: None,
            change_log: Some(vec![
                entry("assigner", "山田太郎", "佐藤花子"),
                entry("limitDate", "2026-10-01", "2026-10-31"),
            ]),
            created_user: user(2, Some("sato"), "佐藤花子"),
            created: "2026-07-29T10:15:06Z".to_string(),
            updated: "2026-07-29T10:15:06Z".to_string(),
            notifications: vec![],
        };
        let issue_key = "PROJ-123".parse().unwrap();
        let value = serde_json::to_value(
            CommentJson::new(&comment, SPACE, &issue_key).with_change_log(&comment),
        )
        .unwrap();
        assert_eq!(
            value["changeLog"],
            json!([
                {"field": "assignee", "originalValue": "山田太郎", "newValue": "佐藤花子", "valuesOmitted": false},
                {"field": "dueDate", "originalValue": "2026-10-01", "newValue": "2026-10-31", "valuesOmitted": false},
            ])
        );
    }

    #[test]
    fn comment_change_log_omits_description_values_only() {
        let comment = Comment {
            id: 67891,
            content: None,
            change_log: Some(vec![
                ChangeLogEntry {
                    field: "description".to_string(),
                    new_value: Some(json!("本番環境で 500 エラー\n再現率 100%")),
                    original_value: Some(json!("本番環境で 500 エラー")),
                    attachment_info: None,
                },
                ChangeLogEntry {
                    field: "status".to_string(),
                    new_value: Some(json!("処理済み")),
                    original_value: Some(json!("処理中")),
                    attachment_info: None,
                },
            ]),
            created_user: user(2, Some("sato"), "佐藤花子"),
            created: "2026-07-29T10:15:06Z".to_string(),
            updated: "2026-07-29T10:15:06Z".to_string(),
            notifications: vec![],
        };

        let issue_key = "PROJ-123".parse().unwrap();
        let value = serde_json::to_value(
            CommentJson::new(&comment, SPACE, &issue_key).with_change_log(&comment),
        )
        .unwrap();
        assert_eq!(
            value["changeLog"],
            json!([
                {"field": "description", "originalValue": null, "newValue": null, "valuesOmitted": true},
                {"field": "status", "originalValue": "処理中", "newValue": "処理済み", "valuesOmitted": false},
            ])
        );

        let none = Comment {
            change_log: None,
            ..comment
        };
        let value =
            serde_json::to_value(CommentJson::new(&none, SPACE, &issue_key).with_change_log(&none))
                .unwrap();
        assert_eq!(value["changeLog"], json!([]));
    }
}
