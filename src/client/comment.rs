//! コメントの追加と一覧で送る内容と、Backlog のパラメータへの変換

use super::Param;

/// コメント追加で送る値。名前は ID に解決済み
#[derive(Debug, Clone, Default)]
pub(crate) struct CommentWrite {
    pub content: String,
    pub attachment_ids: Vec<u64>,
    pub notified_user_ids: Vec<u64>,
}

impl CommentWrite {
    pub(super) fn to_params(&self) -> Vec<Param> {
        let mut params = vec![Param::new("content", &self.content)];
        params.extend(repeated("attachmentId[]", &self.attachment_ids));
        params.extend(repeated("notifiedUserId[]", &self.notified_user_ids));
        params
    }
}

/// コメント一覧の条件。`cursor` は含まない境界の ID で、昇順なら `minId`、降順なら `maxId` で送る
#[derive(Debug, Clone, Copy)]
pub(crate) struct CommentQuery {
    pub order: CommentOrder,
    pub count: u32,
    pub cursor: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommentOrder {
    Asc,
    Desc,
}

impl CommentQuery {
    pub(super) fn to_params(self) -> Vec<Param> {
        let (order, cursor_key) = match self.order {
            CommentOrder::Asc => ("asc", "minId"),
            CommentOrder::Desc => ("desc", "maxId"),
        };
        let mut params = vec![
            Param::new("order", order),
            Param::new("count", self.count.to_string()),
        ];
        if let Some(cursor) = self.cursor {
            params.push(Param::new(cursor_key, cursor.to_string()));
        }
        params
    }
}

pub(super) fn content_params(content: &str) -> Vec<Param> {
    vec![Param::new("content", content)]
}

pub(super) fn notified_user_params(user_ids: &[u64]) -> Vec<Param> {
    repeated("notifiedUserId[]", user_ids)
}

fn repeated(key: &str, ids: &[u64]) -> Vec<Param> {
    ids.iter()
        .map(|id| Param::new(key, id.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(params: Vec<Param>) -> Vec<(String, String)> {
        params.into_iter().map(|p| (p.key, p.value)).collect()
    }

    fn pair(key: &str, value: &str) -> (String, String) {
        (key.to_string(), value.to_string())
    }

    #[test]
    fn comment_write_orders_content_attachments_notified() {
        let write = CommentWrite {
            content: "確認お願いします @佐藤".to_string(),
            attachment_ids: vec![11, 12],
            notified_user_ids: vec![3],
        };
        assert_eq!(
            pairs(write.to_params()),
            [
                pair("content", "確認お願いします @佐藤"),
                pair("attachmentId[]", "11"),
                pair("attachmentId[]", "12"),
                pair("notifiedUserId[]", "3"),
            ]
        );
    }

    #[test]
    fn content_only_comment_sends_just_content() {
        assert_eq!(pairs(content_params("本文")), [pair("content", "本文")]);
    }

    #[test]
    fn notified_users_repeat_the_key() {
        assert_eq!(
            pairs(notified_user_params(&[3, 5])),
            [pair("notifiedUserId[]", "3"), pair("notifiedUserId[]", "5")]
        );
    }

    #[test]
    fn comment_query_sends_cursor_as_min_or_max_id() {
        let query = |order, cursor| CommentQuery {
            order,
            count: 20,
            cursor,
        };
        assert_eq!(
            pairs(query(CommentOrder::Asc, None).to_params()),
            [pair("order", "asc"), pair("count", "20")]
        );
        assert_eq!(
            pairs(query(CommentOrder::Asc, Some(42)).to_params()),
            [
                pair("order", "asc"),
                pair("count", "20"),
                pair("minId", "42")
            ]
        );
        assert_eq!(
            pairs(query(CommentOrder::Desc, Some(42)).to_params()),
            [
                pair("order", "desc"),
                pair("count", "20"),
                pair("maxId", "42")
            ]
        );
    }
}
