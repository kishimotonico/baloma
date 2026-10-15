//! 課題一覧の検索条件と、Backlog のクエリパラメータへの変換

use super::Param;

/// 課題一覧の検索条件。名前は ID に解決済みで、`None` と空の項目は送らない
#[derive(Debug, Clone, Default)]
pub(crate) struct IssueQuery {
    pub project_id: Option<u64>,
    pub issue_ids: Vec<u64>,
    pub parent_issue_ids: Vec<u64>,
    pub status_ids: Vec<u64>,
    pub assignee_ids: Vec<u64>,
    pub keyword: Option<String>,
    pub due_date_until: Option<jiff::civil::Date>,
    pub count: Option<u32>,
    pub offset: Option<u32>,
}

impl IssueQuery {
    pub(super) fn to_params(&self) -> Vec<Param> {
        let mut params = Vec::new();
        if let Some(project_id) = self.project_id {
            params.push(Param::new("projectId[]", project_id.to_string()));
        }
        params.extend(
            self.issue_ids
                .iter()
                .map(|id| Param::new("id[]", id.to_string())),
        );
        params.extend(
            self.parent_issue_ids
                .iter()
                .map(|id| Param::new("parentIssueId[]", id.to_string())),
        );
        params.extend(
            self.status_ids
                .iter()
                .map(|id| Param::new("statusId[]", id.to_string())),
        );
        params.extend(
            self.assignee_ids
                .iter()
                .map(|id| Param::new("assigneeId[]", id.to_string())),
        );
        if let Some(keyword) = &self.keyword {
            params.push(Param::new("keyword", keyword));
        }
        if let Some(date) = self.due_date_until {
            params.push(Param::new("dueDateUntil", date.to_string()));
        }
        if let Some(count) = self.count {
            params.push(Param::new("count", count.to_string()));
        }
        if let Some(offset) = self.offset {
            params.push(Param::new("offset", offset.to_string()));
        }
        params
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(query: &IssueQuery) -> Vec<(String, String)> {
        query
            .to_params()
            .into_iter()
            .map(|p| (p.key, p.value))
            .collect()
    }

    fn pair(key: &str, value: &str) -> (String, String) {
        (key.to_string(), value.to_string())
    }

    #[test]
    fn project_only_query_sends_project_id() {
        let query = IssueQuery {
            project_id: Some(10),
            ..Default::default()
        };
        assert_eq!(pairs(&query), [pair("projectId[]", "10")]);
    }

    #[test]
    fn ids_only_query_omits_project_id() {
        let query = IssueQuery {
            issue_ids: vec![3, 5],
            count: Some(100),
            ..Default::default()
        };
        assert_eq!(
            pairs(&query),
            [pair("id[]", "3"), pair("id[]", "5"), pair("count", "100")]
        );
    }

    #[test]
    fn parent_and_due_date_are_sent() {
        let query = IssueQuery {
            project_id: Some(10),
            parent_issue_ids: vec![42],
            due_date_until: Some(jiff::civil::date(2026, 9, 30)),
            ..Default::default()
        };
        assert_eq!(
            pairs(&query),
            [
                pair("projectId[]", "10"),
                pair("parentIssueId[]", "42"),
                pair("dueDateUntil", "2026-09-30"),
            ]
        );
    }

    #[test]
    fn full_query_keeps_order_and_repeats_keys() {
        let query = IssueQuery {
            project_id: Some(10),
            issue_ids: vec![],
            parent_issue_ids: vec![],
            due_date_until: None,
            status_ids: vec![1, 2],
            assignee_ids: vec![7],
            keyword: Some("ログイン 不具合".to_string()),
            count: Some(20),
            offset: Some(40),
        };
        assert_eq!(
            pairs(&query),
            [
                pair("projectId[]", "10"),
                pair("statusId[]", "1"),
                pair("statusId[]", "2"),
                pair("assigneeId[]", "7"),
                pair("keyword", "ログイン 不具合"),
                pair("count", "20"),
                pair("offset", "40"),
            ]
        );
    }
}
