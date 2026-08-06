use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: u64,
    pub user_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_address: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: u64,
    pub project_key: String,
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
