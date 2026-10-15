//! 課題の作成・更新で送る内容と、Backlog のフォームパラメータへの変換

use std::fmt::Display;

use super::Param;
use crate::input::{Clearable, Date, Hours};

/// 課題の作成・更新で送る値。名前は ID に解決済みで、`None` と空の項目は送らない
#[derive(Debug, Clone, Default)]
pub(crate) struct IssueWrite {
    pub project_id: Option<u64>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub issue_type_id: Option<u64>,
    pub status_id: Option<u64>,
    pub priority_id: Option<u64>,
    pub assignee_id: Option<Clearable<u64>>,
    pub resolution_id: Option<Clearable<u64>>,
    pub parent_issue_id: Option<Clearable<u64>>,
    pub start_date: Option<Clearable<Date>>,
    pub due_date: Option<Clearable<Date>>,
    pub custom_fields: Vec<CustomFieldValues>,
    pub category_ids: Option<Clearable<Vec<u64>>>,
    pub milestone_ids: Option<Clearable<Vec<u64>>>,
    pub version_ids: Option<Clearable<Vec<u64>>>,
    pub estimated_hours: Option<Clearable<Hours>>,
    pub actual_hours: Option<Clearable<Hours>>,
    pub comment: Option<String>,
    pub notified_user_ids: Vec<u64>,
    pub attachment_ids: Vec<u64>,
}

/// カスタム属性に送る値。値は API の表記(リスト項目は項目 ID)で、空文字はクリア
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CustomFieldValues {
    pub id: u64,
    pub values: Vec<String>,
}

impl IssueWrite {
    pub(super) fn to_params(&self) -> Vec<Param> {
        let mut params = Params::default();
        params.value("projectId", self.project_id);
        params.value("summary", self.summary.as_ref());
        params.value("description", self.description.as_ref());
        params.value("issueTypeId", self.issue_type_id);
        params.value("statusId", self.status_id);
        params.value("priorityId", self.priority_id);
        params.clearable("assigneeId", self.assignee_id.as_ref());
        params.clearable("resolutionId", self.resolution_id.as_ref());
        params.clearable("parentIssueId", self.parent_issue_id.as_ref());
        params.clearable("startDate", self.start_date.as_ref());
        params.clearable("dueDate", self.due_date.as_ref());
        // 複数値の型も `[]` を付けずに同じキーを繰り返す(`customField_{id}[]` では無視される)
        for field in &self.custom_fields {
            let key = format!("customField_{}", field.id);
            params.repeated(&key, &field.values);
        }
        params.clearable_list("categoryId[]", self.category_ids.as_ref());
        params.clearable_list("milestoneId[]", self.milestone_ids.as_ref());
        params.clearable_list("versionId[]", self.version_ids.as_ref());
        params.clearable("estimatedHours", self.estimated_hours.as_ref());
        params.clearable("actualHours", self.actual_hours.as_ref());
        params.value("comment", self.comment.as_ref());
        params.repeated("notifiedUserId[]", &self.notified_user_ids);
        params.repeated("attachmentId[]", &self.attachment_ids);
        params.0
    }
}

#[derive(Default)]
struct Params(Vec<Param>);

impl Params {
    fn push(&mut self, key: &str, value: impl Display) {
        self.0.push(Param::new(key, value.to_string()));
    }

    fn value(&mut self, key: &str, value: Option<impl Display>) {
        if let Some(value) = value {
            self.push(key, value);
        }
    }

    fn repeated(&mut self, key: &str, values: &[impl Display]) {
        for value in values {
            self.push(key, value);
        }
    }

    /// クリアは空文字で送る
    fn clearable(&mut self, key: &str, value: Option<&Clearable<impl Display>>) {
        match value {
            None => {}
            Some(Clearable::Clear) => self.push(key, ""),
            Some(Clearable::Set(value)) => self.push(key, value),
        }
    }

    /// 配列のクリアは空値1つで送る
    fn clearable_list(&mut self, key: &str, values: Option<&Clearable<Vec<u64>>>) {
        match values {
            None => {}
            Some(Clearable::Clear) => self.push(key, ""),
            Some(Clearable::Set(values)) => self.repeated(key, values),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(write: &IssueWrite) -> Vec<(String, String)> {
        write
            .to_params()
            .into_iter()
            .map(|p| (p.key, p.value))
            .collect()
    }

    fn pair(key: &str, value: &str) -> (String, String) {
        (key.to_string(), value.to_string())
    }

    #[test]
    fn empty_write_sends_nothing() {
        assert!(pairs(&IssueWrite::default()).is_empty());
    }

    #[test]
    fn clear_is_sent_as_empty_value() {
        let write = IssueWrite {
            assignee_id: Some(Clearable::Clear),
            resolution_id: Some(Clearable::Clear),
            parent_issue_id: Some(Clearable::Clear),
            due_date: Some(Clearable::Clear),
            category_ids: Some(Clearable::Clear),
            actual_hours: Some(Clearable::Clear),
            ..Default::default()
        };
        assert_eq!(
            pairs(&write),
            [
                pair("assigneeId", ""),
                pair("resolutionId", ""),
                pair("parentIssueId", ""),
                pair("dueDate", ""),
                pair("categoryId[]", ""),
                pair("actualHours", ""),
            ]
        );
    }

    #[test]
    fn lists_and_custom_fields_repeat_the_key() {
        let write = IssueWrite {
            resolution_id: Some(Clearable::Set(0)),
            custom_fields: vec![CustomFieldValues {
                id: 11,
                values: vec!["1".to_string(), "2".to_string()],
            }],
            milestone_ids: Some(Clearable::Set(vec![7, 8])),
            notified_user_ids: vec![3],
            attachment_ids: vec![999],
            ..Default::default()
        };
        assert_eq!(
            pairs(&write),
            [
                pair("resolutionId", "0"),
                pair("customField_11", "1"),
                pair("customField_11", "2"),
                pair("milestoneId[]", "7"),
                pair("milestoneId[]", "8"),
                pair("notifiedUserId[]", "3"),
                pair("attachmentId[]", "999"),
            ]
        );
    }
}
