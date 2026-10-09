use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: u64,
    /// ログイン ID。Nulab アカウント統合済みスペースでは null になりうる
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_address: Option<String>,
    /// クラシックアカウントでは null
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nulab_account: Option<NulabAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NulabAccount {
    pub unique_id: String,
}

impl User {
    /// 表示用の ID。ログイン ID → nulabAccount.uniqueId の順で使い、
    /// どちらもなければ数値 ID を出す
    pub fn display_id(&self) -> String {
        self.user_id
            .clone()
            .or_else(|| self.nulab_account.as_ref().map(|a| a.unique_id.clone()))
            .unwrap_or_else(|| self.id.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: u64,
    pub project_key: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_formatting_rule: Option<TextFormattingRule>,
}

/// プロジェクトの文章の書式設定
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextFormattingRule {
    Markdown,
    Backlog,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Team {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub id: u64,
    pub project_id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueType {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Priority {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resolution {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: u64,
    pub name: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
}

/// 添付アップロード API が返す一時 ID。課題に紐付く前のもので、
/// 課題添付一覧の `Attachment.id` とは別物(紐付け後に消費される)。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedAttachment {
    pub id: u64,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldDefinition {
    pub id: u64,
    pub type_id: u64,
    pub name: String,
    #[serde(default)]
    pub items: Vec<CustomFieldItem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldItem {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomField {
    pub id: u64,
    pub name: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub id: u64,
    pub project_id: u64,
    pub issue_key: String,
    pub summary: String,
    #[serde(default)]
    pub description: String,
    pub issue_type: IssueType,
    pub status: Status,
    pub priority: Priority,
    #[serde(default)]
    pub assignee: Option<User>,
    #[serde(default)]
    pub category: Vec<Category>,
    #[serde(default)]
    pub versions: Vec<Version>,
    #[serde(default)]
    pub milestone: Vec<Version>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub estimated_hours: Option<f64>,
    #[serde(default)]
    pub actual_hours: Option<f64>,
    #[serde(default)]
    pub parent_issue_id: Option<u64>,
    #[serde(default)]
    pub resolution: Option<Resolution>,
    pub created_user: User,
    pub created: String,
    pub updated_user: User,
    pub updated: String,
    #[serde(default)]
    pub custom_fields: Vec<CustomField>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentInfo {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeLogEntry {
    pub field: String,
    #[serde(default)]
    pub new_value: Option<serde_json::Value>,
    #[serde(default)]
    pub original_value: Option<serde_json::Value>,
    #[serde(default)]
    pub attachment_info: Option<AttachmentInfo>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: u64,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub change_log: Option<Vec<ChangeLogEntry>>,
    pub created_user: User,
    pub created: String,
    pub updated: String,
    #[serde(default)]
    pub notifications: Vec<CommentNotification>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommentNotification {
    pub user: NotifiedUser,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NotifiedUser {
    pub id: u64,
}

/// 一覧用 JSON 出力(本文 description は含めない)
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueListItem {
    pub id: u64,
    pub key: String,
    pub summary: String,
    pub issue_type: String,
    pub status: String,
    pub priority: String,
    pub assignee: Option<String>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub created: String,
    pub updated: String,
    pub url: String,
}

/// 詳細用 JSON 出力
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueDetail {
    pub id: u64,
    pub key: String,
    pub summary: String,
    pub description: String,
    pub issue_type: String,
    pub status: String,
    pub priority: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub milestone: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub versions: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_issue_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_hours: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_hours: Option<f64>,
    pub created: String,
    pub updated: String,
    pub url: String,
    pub created_user: User,
    pub updated_user: User,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub custom_fields: Vec<CustomField>,
}

/// コメント一覧用 JSON 出力(changeLog は含めない)
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentItem {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    pub created_user: User,
    pub created: String,
    pub updated: String,
}

pub fn issue_url(space_url: &str, issue_key: &str) -> String {
    format!("{}/view/{}", space_url.trim_end_matches('/'), issue_key)
}

pub fn comment_url(space_url: &str, issue_key: &str, comment_id: u64) -> String {
    format!(
        "{}/view/{}#comment-{}",
        space_url.trim_end_matches('/'),
        issue_key,
        comment_id
    )
}

/// コメント追加の JSON 出力
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentAddedItem {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    pub created_user: User,
    pub created: String,
    pub updated: String,
    pub permalink: String,
    pub attachments: Vec<AttachedFileItem>,
}

/// 課題への添付追加の JSON 出力
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedFileItem {
    pub id: u64,
    pub name: String,
}

pub fn comment_added_item(
    comment: &Comment,
    space_url: &str,
    issue_key: &str,
    attachments: Vec<AttachedFileItem>,
) -> CommentAddedItem {
    CommentAddedItem {
        id: comment.id,
        content: comment.content.clone(),
        created_user: comment.created_user.clone(),
        created: comment.created.clone(),
        updated: comment.updated.clone(),
        permalink: comment_url(space_url, issue_key, comment.id),
        attachments,
    }
}

/// コメント編集の JSON 出力
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentEditedItem {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    pub created_user: User,
    pub created: String,
    pub updated: String,
    pub permalink: String,
}

pub fn comment_edited_item(
    comment: &Comment,
    space_url: &str,
    issue_key: &str,
) -> CommentEditedItem {
    CommentEditedItem {
        id: comment.id,
        content: comment.content.clone(),
        created_user: comment.created_user.clone(),
        created: comment.created.clone(),
        updated: comment.updated.clone(),
        permalink: comment_url(space_url, issue_key, comment.id),
    }
}

pub fn issue_list_item(issue: &Issue, space_url: &str) -> IssueListItem {
    IssueListItem {
        id: issue.id,
        key: issue.issue_key.clone(),
        summary: issue.summary.clone(),
        issue_type: issue.issue_type.name.clone(),
        status: issue.status.name.clone(),
        priority: issue.priority.name.clone(),
        assignee: issue.assignee.as_ref().map(|u| u.name.clone()),
        start_date: issue.start_date.clone(),
        due_date: issue.due_date.clone(),
        created: issue.created.clone(),
        updated: issue.updated.clone(),
        url: issue_url(space_url, &issue.issue_key),
    }
}

pub fn issue_detail(issue: &Issue, space_url: &str) -> IssueDetail {
    IssueDetail {
        id: issue.id,
        key: issue.issue_key.clone(),
        summary: issue.summary.clone(),
        description: issue.description.clone(),
        issue_type: issue.issue_type.name.clone(),
        status: issue.status.name.clone(),
        priority: issue.priority.name.clone(),
        assignee: issue.assignee.as_ref().map(|u| u.name.clone()),
        start_date: issue.start_date.clone(),
        due_date: issue.due_date.clone(),
        category: if issue.category.is_empty() {
            None
        } else {
            Some(issue.category.iter().map(|c| c.name.clone()).collect())
        },
        milestone: if issue.milestone.is_empty() {
            None
        } else {
            Some(issue.milestone.iter().map(|m| m.name.clone()).collect())
        },
        versions: if issue.versions.is_empty() {
            None
        } else {
            Some(issue.versions.iter().map(|v| v.name.clone()).collect())
        },
        resolution: issue.resolution.as_ref().map(|r| r.name.clone()),
        parent_issue_id: issue.parent_issue_id,
        estimated_hours: issue.estimated_hours,
        actual_hours: issue.actual_hours,
        created: issue.created.clone(),
        updated: issue.updated.clone(),
        url: issue_url(space_url, &issue.issue_key),
        created_user: issue.created_user.clone(),
        updated_user: issue.updated_user.clone(),
        attachments: issue.attachments.clone(),
        custom_fields: issue.custom_fields.clone(),
    }
}

pub fn comment_item(comment: &Comment) -> CommentItem {
    CommentItem {
        id: comment.id,
        content: comment.content.clone(),
        created_user: comment.created_user.clone(),
        created: comment.created.clone(),
        updated: comment.updated.clone(),
    }
}

/// タブ・改行を含む件名を1行表示用に正規化する。
/// 1行1課題の構造を壊す文字だけを置き換え、それ以外は原文のまま残す。
pub fn sanitize_single_line(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\t' | '\n' | '\r' => ' ',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nulab アカウント統合済みスペースでは userId が null で返る(実測)
    #[test]
    fn user_deserializes_with_null_user_id_and_nulab_account() {
        let json = r#"{
            "id": 100,
            "userId": null,
            "name": "山田太郎",
            "mailAddress": null,
            "nulabAccount": {
                "nulabId": "abc123",
                "name": "山田太郎",
                "uniqueId": "taro_yamada"
            }
        }"#;
        let user: User = serde_json::from_str(json).unwrap();
        assert_eq!(user.user_id, None);
        assert_eq!(
            user.nulab_account.as_ref().map(|a| a.unique_id.as_str()),
            Some("taro_yamada")
        );
        assert_eq!(user.display_id(), "taro_yamada");
    }

    #[test]
    fn user_display_id_prefers_user_id_then_unique_id_then_numeric() {
        let mut user = User {
            id: 100,
            user_id: Some("yamada".to_string()),
            name: "山田太郎".to_string(),
            mail_address: None,
            nulab_account: Some(NulabAccount {
                unique_id: "taro_yamada".to_string(),
            }),
        };
        assert_eq!(user.display_id(), "yamada");
        user.user_id = None;
        assert_eq!(user.display_id(), "taro_yamada");
        user.nulab_account = None;
        assert_eq!(user.display_id(), "100");
    }

    fn sample_user(id: u64, user_id: &str, name: &str) -> User {
        User {
            id,
            user_id: Some(user_id.to_string()),
            name: name.to_string(),
            mail_address: None,
            nulab_account: None,
        }
    }

    fn sample_issue() -> Issue {
        Issue {
            id: 42,
            project_id: 1,
            issue_key: "PROJ-123".to_string(),
            summary: "ログイン画面のエラー".to_string(),
            description: "本番環境で 500 エラー".to_string(),
            issue_type: IssueType {
                id: 1,
                name: "バグ".to_string(),
            },
            status: Status {
                id: 1,
                project_id: 1,
                name: "未対応".to_string(),
            },
            priority: Priority {
                id: 2,
                name: "高".to_string(),
            },
            assignee: Some(sample_user(2, "yamada", "山田太郎")),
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
            created_user: sample_user(1, "admin", "admin"),
            created: "2026-07-23T06:10:15Z".to_string(),
            updated_user: sample_user(1, "admin", "admin"),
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

    #[test]
    fn issue_list_item_maps_fields_and_url() {
        let issue = sample_issue();
        let item = issue_list_item(&issue, "https://example.backlog.com");

        assert_eq!(item.id, 42);
        assert_eq!(item.key, "PROJ-123");
        assert_eq!(item.summary, "ログイン画面のエラー");
        assert_eq!(item.issue_type, "バグ");
        assert_eq!(item.status, "未対応");
        assert_eq!(item.priority, "高");
        assert_eq!(item.assignee.as_deref(), Some("山田太郎"));
        assert_eq!(item.start_date.as_deref(), Some("2026-08-01"));
        assert_eq!(item.due_date.as_deref(), Some("2026-09-30"));
        assert_eq!(item.created, "2026-07-23T06:10:15Z");
        assert_eq!(item.updated, "2026-07-30T08:09:49Z");
        assert_eq!(item.url, "https://example.backlog.com/view/PROJ-123");
    }

    #[test]
    fn issue_list_item_assignee_none() {
        let mut issue = sample_issue();
        issue.assignee = None;

        let item = issue_list_item(&issue, "https://example.backlog.com");
        assert!(item.assignee.is_none());
    }

    #[test]
    fn issue_detail_maps_fields_and_empty_collections_to_none() {
        let issue = sample_issue();
        let detail = issue_detail(&issue, "https://example.backlog.com");

        assert_eq!(detail.id, 42);
        assert_eq!(detail.key, "PROJ-123");
        assert_eq!(detail.summary, "ログイン画面のエラー");
        assert_eq!(detail.description, "本番環境で 500 エラー");
        assert_eq!(detail.issue_type, "バグ");
        assert_eq!(detail.status, "未対応");
        assert_eq!(detail.priority, "高");
        assert_eq!(detail.assignee.as_deref(), Some("山田太郎"));
        assert_eq!(detail.category, Some(vec!["UI".to_string()]));
        assert_eq!(detail.milestone, Some(vec!["M1".to_string()]));
        assert_eq!(detail.versions, Some(vec!["v1.0".to_string()]));
        assert_eq!(detail.resolution.as_deref(), Some("対応済み"));
        assert_eq!(detail.parent_issue_id, Some(10));
        assert_eq!(detail.estimated_hours, Some(4.0));
        assert_eq!(detail.url, "https://example.backlog.com/view/PROJ-123");
        assert_eq!(detail.attachments.len(), 1);
    }

    #[test]
    fn issue_detail_omits_absent_optional_fields() {
        let mut issue = sample_issue();
        issue.assignee = None;
        issue.category.clear();
        issue.versions.clear();
        issue.milestone.clear();
        issue.resolution = None;

        let detail = issue_detail(&issue, "https://example.backlog.com");
        assert!(detail.assignee.is_none());
        assert!(detail.category.is_none());
        assert!(detail.milestone.is_none());
        assert!(detail.versions.is_none());
        assert!(detail.resolution.is_none());
    }

    #[test]
    fn comment_item_maps_fields_without_change_log() {
        let comment = Comment {
            id: 67889,
            content: Some("ログを確認しました。".to_string()),
            change_log: Some(vec![ChangeLogEntry {
                field: "status".to_string(),
                new_value: Some(serde_json::json!("処理中")),
                original_value: Some(serde_json::json!("未対応")),
                attachment_info: None,
            }]),
            created_user: sample_user(2, "sato", "佐藤花子"),
            created: "2026-07-29T10:15:06Z".to_string(),
            updated: "2026-07-30T14:02:31Z".to_string(),
            notifications: vec![],
        };

        let item = comment_item(&comment);
        assert_eq!(item.id, 67889);
        assert_eq!(item.content.as_deref(), Some("ログを確認しました。"));
        assert_eq!(item.created_user.name, "佐藤花子");
        assert_eq!(item.created, "2026-07-29T10:15:06Z");
        assert_eq!(item.updated, "2026-07-30T14:02:31Z");
    }

    #[test]
    fn comment_added_item_serializes_attachments() {
        let comment = Comment {
            id: 67890,
            content: Some("添付します".to_string()),
            change_log: None,
            created_user: sample_user(2, "sato", "佐藤花子"),
            created: "2026-07-29T10:15:06Z".to_string(),
            updated: "2026-07-29T10:15:06Z".to_string(),
            notifications: vec![],
        };
        let attachments = vec![AttachedFileItem {
            id: 501,
            name: "設計書.png".to_string(),
        }];

        let item = comment_added_item(
            &comment,
            "https://example.backlog.com",
            "PROJ-123",
            attachments,
        );
        let value = serde_json::to_value(&item).unwrap();
        assert_eq!(
            value["attachments"],
            serde_json::json!([{"id": 501, "name": "設計書.png"}])
        );

        let empty = comment_added_item(&comment, "https://example.backlog.com", "PROJ-123", vec![]);
        let value = serde_json::to_value(&empty).unwrap();
        assert_eq!(value["attachments"], serde_json::json!([]));
    }

    #[test]
    fn issue_url_strips_trailing_slash_from_space_url() {
        assert_eq!(
            issue_url("https://example.backlog.com/", "PROJ-123"),
            "https://example.backlog.com/view/PROJ-123"
        );
    }
}
