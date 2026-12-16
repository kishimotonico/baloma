//! Backlog API のレスポンス型。JSON の出力の形は output::json で決める。

use serde::{Deserialize, Serialize};

use crate::issue_key::IssueKey;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct User {
    pub id: u64,
    /// ログイン ID。Nulab アカウント統合済みスペースでは null になりうる
    #[serde(default)]
    pub user_id: Option<String>,
    pub name: String,
    /// クラシックアカウントでは null
    #[serde(default)]
    pub nulab_account: Option<NulabAccount>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NulabAccount {
    pub unique_id: String,
}

impl User {
    /// 表示用の ID。ログイン ID → nulabAccount.uniqueId の順で使い、
    /// どちらもなければ数値 ID を出す
    pub(crate) fn display_id(&self) -> String {
        self.user_id
            .clone()
            .or_else(|| self.nulab_account.as_ref().map(|a| a.unique_id.clone()))
            .unwrap_or_else(|| self.id.to_string())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Project {
    pub id: u64,
    pub project_key: String,
    pub name: String,
    pub text_formatting_rule: TextFormattingRule,
}

/// プロジェクトの文章の書式設定。resolver のキャッシュにも保存する
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TextFormattingRule {
    Markdown,
    Backlog,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Team {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct IssueType {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Priority {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Resolution {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Category {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Version {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Attachment {
    pub id: u64,
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub created: Option<String>,
}

/// 添付アップロード API が返す一時 ID。課題に紐付く前のもので、
/// 課題添付一覧の `Attachment.id` とは別物(紐付け後に消費される)。
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct UploadedAttachment {
    pub id: u64,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CustomFieldDefinition {
    pub id: u64,
    pub type_id: u64,
    pub name: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub use_issue_type: bool,
    #[serde(default)]
    pub applicable_issue_types: Vec<u64>,
    #[serde(default)]
    pub items: Vec<CustomFieldItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CustomFieldItem {
    pub id: u64,
    pub name: String,
}

/// 課題のカスタム属性の値。形は属性の種類で変わる(リスト系は `{id, name}` かその配列)
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CustomField {
    pub id: u64,
    pub name: String,
    pub value: serde_json::Value,
}

impl CustomField {
    /// リスト系の値は `{id, name, ...}`(複数ならその配列)で返るので、`{id, name}` だけにする
    pub(crate) fn trimmed_value(&self) -> serde_json::Value {
        trim_items(&self.value)
    }
}

fn trim_items(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(item) => match (item.get("id"), item.get("name")) {
            (Some(id), Some(name)) => serde_json::json!({"id": id, "name": name}),
            _ => value.clone(),
        },
        serde_json::Value::Array(items) => items.iter().map(trim_items).collect(),
        other => other.clone(),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Issue {
    pub id: u64,
    pub issue_key: IssueKey,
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

/// 課題と、その親の課題キー。Backlog の課題は親の ID しか持たないため、取り直して組にする
#[derive(Debug, Clone)]
pub(crate) struct IssueWithParent {
    pub issue: Issue,
    pub parent: Option<IssueKey>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct AttachmentInfo {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangeLogEntry {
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
pub(crate) struct Comment {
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

impl ChangeLogEntry {
    /// 説明の変更は値が長くなるため、`comment list` では値を省く
    pub(crate) fn is_description(&self) -> bool {
        self.field == "description"
    }

    /// 出力する項目名。API 独自の名前を課題の JSON と同じ名前にし、対応のない項目は API の名前のまま
    pub(crate) fn name(&self) -> &str {
        match self.field.as_str() {
            "assigner" => "assignee",
            "limitDate" => "dueDate",
            "component" => "category",
            "version" => "versions",
            other => other,
        }
    }

    /// 1行に収まる表示用の `項目: 変更前 → 変更後`
    pub(crate) fn line(&self) -> String {
        format!(
            "{}: {} → {}",
            self.name(),
            Self::value_text(self.original_value.as_ref()),
            Self::value_text(self.new_value.as_ref()),
        )
    }

    /// 値の原文。null と未設定は空文字
    pub(crate) fn raw_text(value: Option<&serde_json::Value>) -> String {
        match value {
            None | Some(serde_json::Value::Null) => String::new(),
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        }
    }

    fn value_text(value: Option<&serde_json::Value>) -> String {
        match value {
            None | Some(serde_json::Value::Null) => "-".to_string(),
            other => Self::raw_text(other),
        }
    }
}

impl Comment {
    /// 本文があるか。ないものは状態変更や添付だけの操作履歴
    pub(crate) fn has_body(&self) -> bool {
        self.content.as_deref().is_some_and(|c| !c.is_empty())
    }

    /// このコメントで添付されたファイル。changeLog の `attachment` の記録から取る
    pub(crate) fn attachments(&self) -> impl Iterator<Item = &AttachmentInfo> {
        self.change_log
            .iter()
            .flatten()
            .filter(|entry| entry.field == "attachment")
            .filter_map(|entry| entry.attachment_info.as_ref())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CommentNotification {
    pub user: NotifiedUser,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct NotifiedUser {
    pub id: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(field: &str) -> ChangeLogEntry {
        ChangeLogEntry {
            field: field.to_string(),
            new_value: None,
            original_value: None,
            attachment_info: None,
        }
    }

    #[test]
    fn change_log_name_matches_issue_json_names() {
        for (api, expected) in [
            ("assigner", "assignee"),
            ("limitDate", "dueDate"),
            ("component", "category"),
            ("version", "versions"),
            ("milestone", "milestone"),
            ("issueType", "issueType"),
            ("parentIssue", "parentIssue"),
            ("status", "status"),
            ("estimatedHours", "estimatedHours"),
            ("カスタム項目", "カスタム項目"),
            ("attachment", "attachment"),
        ] {
            assert_eq!(change(api).name(), expected, "{api}");
        }
    }

    #[test]
    fn change_log_line_uses_converted_name() {
        let mut entry = change("assigner");
        entry.original_value = Some(serde_json::json!("山田太郎"));
        entry.new_value = Some(serde_json::json!("佐藤花子"));
        assert_eq!(entry.line(), "assignee: 山田太郎 → 佐藤花子");
    }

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
}
