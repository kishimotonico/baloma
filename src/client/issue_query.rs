//! 課題一覧の検索条件と、Backlog のクエリパラメータへの変換

use super::Param;

/// 課題一覧の検索条件。名前は ID に解決済みで、`None` と空の項目は送らない
#[derive(Debug, Clone, Default)]
pub(crate) struct IssueQuery {
    pub project_id: u64,
    pub status_ids: Vec<u64>,
    pub assignee_ids: Vec<u64>,
    pub keyword: Option<String>,
    pub count: Option<u32>,
    pub offset: Option<u32>,
}

impl IssueQuery {
    pub(super) fn to_params(&self) -> Vec<Param> {
        let mut params = vec![Param::new("projectId[]", self.project_id.to_string())];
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
            project_id: 10,
            ..Default::default()
        };
        assert_eq!(pairs(&query), [pair("projectId[]", "10")]);
    }

    #[test]
    fn full_query_keeps_order_and_repeats_keys() {
        let query = IssueQuery {
            project_id: 10,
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
