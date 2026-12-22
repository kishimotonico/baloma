use std::path::PathBuf;

use super::attachment::{
    missing_comment_attachments, validate_attachment_files, with_attachment_context,
};
use super::written::{WriteFailure, WriteProblems, text_not_applied};
use super::{
    ATTACHMENT_WRITE, COMMENT_READ, COMMENT_WRITE, IssueKey, Limit, MAX_COUNT, SpaceService,
    fetch_first,
};
use crate::client::{CommentOrder, CommentQuery, CommentWrite};
use crate::error::{BalomaError, ErrorKind, Reason};
use crate::mention::Unresolved;
use crate::models::Comment;

impl SpaceService {
    /// コメント編集系 API の 403 は、他人のコメントか存在しないコメント ID のときに返る。
    fn with_comment_edit_context(&self, err: BalomaError, issue_key: &IssueKey) -> BalomaError {
        if err.kind == ErrorKind::Forbidden {
            err.with_message_and_hint(
                "コメントを編集できません",
                Some(
                    "編集できるのは自分が投稿したコメントだけです。コメント ID を確認してください"
                        .to_string(),
                ),
            )
        } else {
            self.with_issue_context(err, issue_key)
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CommentListInput {
    pub issue_key: IssueKey,
    pub limit: Limit,
    /// 本文のないコメント(操作履歴)も残す
    pub full: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CommentListResult {
    pub comments: Vec<Comment>,
    pub has_more: bool,
    /// 本文がないため省いたコメントの件数
    pub omitted: usize,
}

impl CommentListResult {
    /// ページングの単位は取得したコメント。本文のないものはその後で省く
    fn new(mut comments: Vec<Comment>, has_more: bool, full: bool) -> Self {
        let fetched = comments.len();
        if !full {
            comments.retain(Comment::has_body);
        }
        Self {
            omitted: fetched - comments.len(),
            comments,
            has_more,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CommentAddInput {
    pub issue_key: IssueKey,
    pub content: String,
    pub attachment_paths: Vec<PathBuf>,
    pub notify: Vec<String>,
    pub no_mention: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CommentEditInput {
    pub issue_key: IssueKey,
    pub comment_id: u64,
    pub content: Option<String>,
    pub notify: Vec<String>,
    pub no_mention: bool,
}

#[derive(Debug)]
pub(crate) struct CommentEditResult {
    pub comment: Comment,
    pub unresolved_mentions: Vec<Unresolved>,
    pub problems: WriteProblems,
}

#[derive(Debug)]
pub(crate) struct CommentAddResult {
    pub comment: Comment,
    pub issue_key: IssueKey,
    pub unresolved_mentions: Vec<Unresolved>,
    pub problems: WriteProblems,
}

impl SpaceService {
    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub(crate) async fn list_comments(
        &self,
        input: CommentListInput,
    ) -> Result<CommentListResult, BalomaError> {
        let issue_key = &input.issue_key;
        self.check_project(issue_key.project_key(), &[COMMENT_READ])?;

        let count = match input.limit {
            Limit::All => {
                let comments = self.fetch_all_comments(issue_key).await?;
                return Ok(CommentListResult::new(comments, false, input.full));
            }
            Limit::First(count) => count.get(),
        };

        let (mut comments, has_more) = fetch_first(
            count,
            |request_count| {
                let query = CommentQuery {
                    order: CommentOrder::Desc,
                    count: request_count,
                    cursor: None,
                };
                async move { self.get_comments(issue_key, query).await }
            },
            |fetched| {
                let query = CommentQuery {
                    order: CommentOrder::Desc,
                    count: 1,
                    cursor: Some(fetched[fetched.len() - 1].id),
                };
                async move { Ok(!self.get_comments(issue_key, query).await?.is_empty()) }
            },
        )
        .await?;

        comments.reverse();
        Ok(CommentListResult::new(comments, has_more, input.full))
    }

    async fn get_comments(
        &self,
        issue_key: &IssueKey,
        query: CommentQuery,
    ) -> Result<Vec<Comment>, BalomaError> {
        self.client
            .get_issue_comments(issue_key, query)
            .await
            .map_err(|err| self.with_issue_context(err, issue_key))
    }

    #[tracing::instrument(skip_all, fields(issue = %issue_key))]
    pub(super) async fn fetch_all_comments(
        &self,
        issue_key: &IssueKey,
    ) -> Result<Vec<Comment>, BalomaError> {
        let mut all: Vec<Comment> = Vec::new();
        let mut min_id: Option<u64> = None;

        loop {
            let query = CommentQuery {
                order: CommentOrder::Asc,
                count: MAX_COUNT,
                cursor: min_id,
            };
            let batch = self.get_comments(issue_key, query).await?;
            let Some(last) = batch.last() else {
                break;
            };
            min_id = Some(last.id);
            let full_page = batch.len() >= MAX_COUNT as usize;
            all.extend(batch);
            if !full_page {
                break;
            }
        }

        tracing::debug!(total = all.len(), "fetched all comments");
        Ok(all)
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub(crate) async fn add_comment(
        &self,
        input: CommentAddInput,
    ) -> Result<CommentAddResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        let mut required = vec![COMMENT_WRITE];
        if !input.attachment_paths.is_empty() {
            required.push(ATTACHMENT_WRITE);
        }
        self.check_project(issue_key.project_key(), &required)?;
        validate_attachment_files(&input.attachment_paths).await?;
        let notified_user_ids = self
            .resolve_notify_ids(issue_key.project_key(), &input.notify)
            .await?;

        let (content, unresolved_mentions) = self
            .convert_mentions(issue_key.project_key(), input.content, input.no_mention)
            .await?;

        let uploaded = self.upload_files(&input.attachment_paths).await?;

        let write = CommentWrite {
            content,
            attachment_ids: uploaded.iter().map(|a| a.id).collect(),
            notified_user_ids,
        };

        let comment = self
            .client
            .add_comment(&issue_key, &write)
            .await
            .map_err(|err| self.with_issue_context(err, &issue_key))
            .map_err(|err| with_attachment_context(err, &uploaded))?;

        let sent = self
            .revert_mentions(issue_key.project_key(), &write.content)
            .await;
        let problems = WriteProblems {
            not_applied: text_not_applied("content", &sent, comment.content.as_deref())
                .into_iter()
                .collect(),
            not_registered: missing_comment_attachments(&uploaded, &comment),
            failures: Vec::new(),
        };

        tracing::debug!(
            comment_id = comment.id,
            attachments = uploaded.len(),
            "comment added"
        );
        Ok(CommentAddResult {
            comment,
            issue_key,
            unresolved_mentions,
            problems,
        })
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key, comment_id = input.comment_id))]
    pub(crate) async fn edit_comment(
        &self,
        input: CommentEditInput,
    ) -> Result<CommentEditResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        self.check_project(issue_key.project_key(), &[COMMENT_WRITE])?;
        if input.content.is_none() && input.notify.is_empty() {
            return Err(BalomaError::invalid_request(
                "コメント本文も通知先も指定されていません",
                Some("新しい本文か、追加する通知先を指定してください".to_string()),
            )
            .with_reason(Reason::NoCommentEdit));
        }
        // 名前と自分の ID は本文を更新する前に解決し、失敗しても本文を変えずに終わらせる
        let notify_ids = self
            .resolve_notify_ids(issue_key.project_key(), &input.notify)
            .await?;
        let myself = if notify_ids.is_empty() {
            None
        } else {
            Some(self.resolver.resolve_myself_id().await?)
        };

        let body_updated = input.content.is_some();
        let mut problems = WriteProblems::default();
        let (comment, unresolved_mentions) = match input.content {
            Some(content) => {
                let (content, unresolved) = self
                    .convert_mentions(issue_key.project_key(), content, input.no_mention)
                    .await?;
                let comment = self
                    .client
                    .update_comment_content(&issue_key, input.comment_id, &content)
                    .await
                    .map_err(|err| self.with_comment_edit_context(err, &issue_key))?;
                let sent = self
                    .revert_mentions(issue_key.project_key(), &content)
                    .await;
                problems.not_applied.extend(text_not_applied(
                    "content",
                    &sent,
                    comment.content.as_deref(),
                ));
                (comment, unresolved)
            }
            None => {
                let comment = self
                    .client
                    .get_comment(&issue_key, input.comment_id)
                    .await
                    .map_err(|err| self.with_comment_edit_context(err, &issue_key))?;
                (comment, Vec::new())
            }
        };

        // 自分と既存のお知らせ先を含めると API がエラーにするので除く
        let new_notify_ids: Vec<u64> = notify_ids
            .into_iter()
            .filter(|id| Some(*id) != myself)
            .filter(|id| !comment.notifications.iter().any(|n| n.user.id == *id))
            .collect();
        let comment = if new_notify_ids.is_empty() {
            comment
        } else {
            match self
                .client
                .add_comment_notification(&issue_key, input.comment_id, &new_notify_ids)
                .await
            {
                Ok(notified) => notified,
                Err(err) if body_updated => {
                    problems.failures.push(WriteFailure::Notify(err));
                    comment
                }
                Err(err) => return Err(self.with_comment_edit_context(err, &issue_key)),
            }
        };

        tracing::debug!(comment_id = input.comment_id, "comment edited");
        Ok(CommentEditResult {
            comment,
            unresolved_mentions,
            problems,
        })
    }
}

#[cfg(test)]
mod tests {
    use httpmock::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::service::test_support::*;

    fn comment_json(id: u64) -> serde_json::Value {
        json!({
            "id": id,
            "content": format!("本文{id}"),
            "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
            "created": "2026-07-29T10:15:06Z",
            "updated": "2026-07-29T10:15:06Z",
        })
    }

    fn comment_batch(ids: &[u64]) -> Vec<serde_json::Value> {
        ids.iter().map(|id| comment_json(*id)).collect()
    }

    fn comment_with_notified(id: u64, content: &str, user_ids: &[u64]) -> serde_json::Value {
        let mut value = comment_response(id, content);
        value["notifications"] = user_ids
            .iter()
            .map(|uid| {
                json!({
                    "id": 900 + uid,
                    "alreadyRead": false,
                    "reason": 2,
                    "user": {"id": uid, "userId": "u", "name": "n"},
                    "resourceAlreadyRead": false,
                })
            })
            .collect();
        value
    }

    #[tokio::test]
    async fn fetch_all_comments_follows_pages_by_min_id() {
        let server = MockServer::start();
        let service = service_for(&server);

        let page1_ids: Vec<u64> = (1..=100).collect();
        let page2_ids: Vec<u64> = (101..=200).collect();
        let page3_ids: Vec<u64> = (201..=250).collect();

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .is_false(|req| {
                    req.uri()
                        .query()
                        .is_some_and(|q| q.split('&').any(|p| p.starts_with("minId=")))
                });
            then.status(200).json_body(json!(comment_batch(&page1_ids)));
        });

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "100");
            then.status(200).json_body(json!(comment_batch(&page2_ids)));
        });

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "200");
            then.status(200).json_body(json!(comment_batch(&page3_ids)));
        });

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
        let ids: Vec<u64> = comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, (1..=250).collect::<Vec<u64>>());
    }

    #[tokio::test]
    async fn fetch_all_comments_stops_when_second_page_under_page_size() {
        // 2ページ目が 100 件未満なら打ち切る
        let server = MockServer::start();
        let service = service_for(&server);

        let page1_ids: Vec<u64> = (1..=100).collect();
        let page2_ids: Vec<u64> = (101..=130).collect();

        let page1_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .is_false(|req| {
                    req.uri()
                        .query()
                        .is_some_and(|q| q.split('&').any(|p| p.starts_with("minId=")))
                });
            then.status(200).json_body(json!(comment_batch(&page1_ids)));
        });

        let page2_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "100");
            then.status(200).json_body(json!(comment_batch(&page2_ids)));
        });

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
        assert_eq!(comments.len(), 130);

        page1_mock.assert();
        page2_mock.assert();
    }

    #[tokio::test]
    async fn fetch_all_comments_stops_on_empty_page() {
        // 0 件の応答なら即終了する
        let server = MockServer::start();
        let service = service_for(&server);

        let empty_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100");
            then.status(200).json_body(json!([]));
        });

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
        assert!(comments.is_empty());
        empty_mock.assert();
    }

    #[tokio::test]
    async fn list_comments_has_more_when_extra_item_returned() {
        // count+1 件返ると has_more=true で count 件に切り詰める
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=21_u64)
            .rev()
            .map(|i| comment_json(67880 + i))
            .collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "desc")
                .query_param("count", "21");
            then.status(200).json_body(json!(batch));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                limit: first(20),
                full: false,
            })
            .await
            .unwrap();

        assert!(result.has_more);
        let ids: Vec<u64> = result.comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, (67882..=67901).collect::<Vec<u64>>());
        mock.assert();
    }

    #[tokio::test]
    async fn list_comments_has_more_false_when_within_count() {
        // count 件以下なら has_more=false
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=5_u64).map(comment_json).collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "desc")
                .query_param("count", "21");
            then.status(200).json_body(json!(batch));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                limit: first(20),
                full: false,
            })
            .await
            .unwrap();

        assert!(!result.has_more);
        assert_eq!(result.comments.len(), 5);
        mock.assert();
    }

    #[tokio::test]
    async fn list_comments_count_100_probes_boundary_and_detects_more() {
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=100_u64)
            .rev()
            .map(|i| comment_json(67880 + i))
            .collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "desc")
                .query_param("count", "100");
            then.status(200).json_body(json!(batch));
        });
        let probe = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "desc")
                .query_param("count", "1")
                .query_param("maxId", "67881");
            then.status(200).json_body(json!([comment_json(67981)]));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                limit: first(100),
                full: false,
            })
            .await
            .unwrap();

        assert!(result.has_more);
        assert_eq!(result.comments.len(), 100);
        mock.assert();
        probe.assert();
    }

    #[tokio::test]
    async fn list_comments_count_100_is_not_more_at_exact_boundary() {
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=100_u64)
            .rev()
            .map(|i| comment_json(67880 + i))
            .collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "desc")
                .query_param("count", "100");
            then.status(200).json_body(json!(batch));
        });
        let probe = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "desc")
                .query_param("count", "1")
                .query_param("maxId", "67881");
            then.status(200).json_body(json!([]));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                limit: first(100),
                full: false,
            })
            .await
            .unwrap();

        assert!(!result.has_more);
        assert_eq!(result.comments.len(), 100);
        mock.assert();
        probe.assert();
    }

    fn history_only_json(id: u64) -> serde_json::Value {
        json!({
            "id": id,
            "content": null,
            "changeLog": [{"field": "status", "originalValue": "未対応", "newValue": "処理中"}],
            "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
            "created": "2026-07-29T10:15:06Z",
            "updated": "2026-07-29T10:15:06Z",
        })
    }

    async fn list_with_history(full: bool, limit: Limit) -> (CommentListResult, usize) {
        let server = MockServer::start();
        let service = service_for(&server);
        let mut batch = vec![
            comment_json(1),
            history_only_json(2),
            json!({"id": 3, "content": "", "createdUser": {"id": 2, "name": "佐藤花子"},
                   "created": "2026-07-29T10:15:06Z", "updated": "2026-07-29T10:15:06Z"}),
            comment_json(4),
        ];
        let order = if limit == Limit::All { "asc" } else { "desc" };
        if order == "desc" {
            batch.reverse();
        }
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("order", order);
            then.status(200).json_body(json!(batch));
        });
        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                limit,
                full,
            })
            .await
            .unwrap();
        let fetched = result.comments.len() + result.omitted;
        (result, fetched)
    }

    #[tokio::test]
    async fn list_comments_omits_comments_without_body_and_counts_them() {
        let (result, fetched) = list_with_history(false, first(20)).await;
        let ids: Vec<u64> = result.comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![1, 4]);
        assert_eq!(result.omitted, 2);
        assert_eq!(fetched, 4);
        assert!(!result.has_more);
    }

    #[tokio::test]
    async fn list_comments_full_keeps_all_and_omits_none() {
        let (result, _) = list_with_history(true, first(20)).await;
        assert_eq!(result.comments.len(), 4);
        assert_eq!(result.omitted, 0);
    }

    #[tokio::test]
    async fn list_comments_all_omits_after_fetching_everything() {
        let (result, _) = list_with_history(false, Limit::All).await;
        assert_eq!(result.comments.len(), 2);
        assert_eq!(result.omitted, 2);
        assert!(!result.has_more);
    }

    #[tokio::test]
    async fn list_comments_paging_unit_is_fetched_comments() {
        // 2件取得して両方が操作履歴でも、続きがあれば has_more=true で data は空になる
        let server = MockServer::start();
        let service = service_for(&server);
        let batch = vec![history_only_json(3), history_only_json(2), comment_json(1)];
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("order", "desc")
                .query_param("count", "3");
            then.status(200).json_body(json!(batch));
        });
        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                limit: first(2),
                full: false,
            })
            .await
            .unwrap();
        assert!(result.comments.is_empty());
        assert_eq!(result.omitted, 2);
        assert!(result.has_more);
    }

    #[tokio::test]
    async fn add_comment_reports_silent_attachment_failure() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("shot.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("content", "添付します")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(json!({
                "id": 67890,
                "content": "添付します",
                "changeLog": [],
                "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
                "created": "2026-07-29T10:15:06Z",
                "updated": "2026-07-29T10:15:06Z",
            }));
        });

        let result = service
            .add_comment(CommentAddInput {
                issue_key: ik("PROJ-123"),
                content: "添付します".to_string(),
                attachment_paths: vec![file_path],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        assert_eq!(result.comment.id, 67890);
        assert_eq!(result.problems.not_registered, ["shot.png"]);
        assert!(result.problems.not_applied.is_empty());
    }

    #[tokio::test]
    async fn add_comment_reports_content_not_applied() {
        let server = MockServer::start();
        let service = service_for(&server);
        server.mock(|when, then| {
            when.method(POST).path("/api/v2/issues/PROJ-123/comments");
            then.status(200).json_body(comment_response(1, "別の本文"));
        });

        let result = service
            .add_comment(CommentAddInput {
                issue_key: ik("PROJ-123"),
                content: "送った本文".to_string(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: true,
            })
            .await
            .unwrap();

        let item = &result.problems.not_applied[0];
        assert_eq!(item.field, "content");
        assert_eq!(item.requested, json!("送った本文"));
        assert_eq!(item.actual, json!("別の本文"));
    }

    #[tokio::test]
    async fn add_comment_returns_registered_attachments_from_change_log() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("設計書.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "設計書.png", "size": 3}));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(json!({
                "id": 67890,
                "content": "添付します",
                "changeLog": [
                    {
                        "field": "attachment",
                        "newValue": "設計書.png",
                        "originalValue": null,
                        "attachmentInfo": { "id": 501, "name": "設計書.png" }
                    }
                ],
                "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
                "created": "2026-07-29T10:15:06Z",
                "updated": "2026-07-29T10:15:06Z",
            }));
        });

        let result = service
            .add_comment(CommentAddInput {
                issue_key: ik("PROJ-123"),
                content: "添付します".to_string(),
                attachment_paths: vec![file_path],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        let attachments: Vec<_> = result.comment.attachments().collect();
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].id, 501);
        assert_eq!(attachments[0].name, "設計書.png");
    }

    #[tokio::test]
    async fn edit_comment_body_only_patches_content() {
        let server = MockServer::start();
        let service = service_for(&server);

        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("content", "修正後");
            then.status(200).json_body(comment_response(456, "修正後"));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(200).json_body(comment_response(456, "修正後"));
        });

        let comment = service
            .edit_comment(edit_input(Some("修正後"), &[]))
            .await
            .unwrap();

        assert_eq!(comment.comment.id, 456);
        patch.assert();
        notification.assert_calls(0);
    }

    #[tokio::test]
    async fn edit_comment_notify_only_does_not_patch() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let service = service_for(&server);

        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "x"));
        });
        let get = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200)
                .json_body(comment_with_notified(456, "元の本文", &[4]));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("notifiedUserId[]", "3");
            then.status(200)
                .json_body(comment_response(456, "元の本文"));
        });

        let comment = service
            .edit_comment(edit_input(None, &["佐藤 太郎"]))
            .await
            .unwrap();

        assert_eq!(comment.comment.content.as_deref(), Some("元の本文"));
        notification.assert();
        get.assert();
        patch.assert_calls(0);
    }

    #[tokio::test]
    async fn edit_comment_notify_without_body_skips_already_notified_and_myself() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let service = service_for(&server);

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200)
                .json_body(comment_with_notified(456, "元の本文", &[3]));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(200).json_body(comment_response(456, "通知後"));
        });

        let result = service
            .edit_comment(edit_input(None, &["sato", "@me"]))
            .await
            .unwrap();

        notification.assert_calls(0);
        assert_eq!(result.comment.content.as_deref(), Some("元の本文"));
    }

    #[tokio::test]
    async fn edit_comment_with_body_and_notify_patches_then_notifies() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let service = service_for(&server);

        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456")
                .form_urlencoded_tuple("content", "修正後");
            then.status(200)
                .json_body(comment_with_notified(456, "修正後", &[4]));
        });
        let get = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "x"));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications")
                .form_urlencoded_tuple("notifiedUserId[]", "3");
            then.status(200).json_body(comment_response(456, "通知後"));
        });

        let comment = service
            .edit_comment(edit_input(Some("修正後"), &["sato", "@me", "佐藤 太郎"]))
            .await
            .unwrap();

        assert_eq!(comment.comment.content.as_deref(), Some("通知後"));
        patch.assert();
        notification.assert();
        get.assert_calls(0);
    }

    #[tokio::test]
    async fn edit_comment_with_body_skips_users_mentioned_by_patch() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let service = service_for(&server);

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200)
                .json_body(comment_with_notified(456, "修正後", &[3]));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(200).json_body(comment_response(456, "通知後"));
        });

        let result = service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap();

        notification.assert_calls(0);
        assert_eq!(result.comment.content.as_deref(), Some("修正後"));
    }

    #[tokio::test]
    async fn edit_comment_notify_resolves_name_with_emoji_and_space() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/projects/PROJ/users");
            then.status(200).json_body(json!([
                {"id": 2, "userId": "yamada", "name": "山田太郎"},
                {"id": 5, "userId": "dummy", "name": "だみー ゆーざー🐇"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/users/myself");
            then.status(200)
                .json_body(json!({"id": 2, "userId": "yamada", "name": "山田太郎"}));
        });
        let service = service_for(&server);

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "本文"));
        });
        let notification = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications")
                .form_urlencoded_tuple("notifiedUserId[]", "5");
            then.status(200).json_body(comment_response(456, "本文"));
        });

        service
            .edit_comment(edit_input(None, &["だみー ゆーざー🐇"]))
            .await
            .unwrap();

        notification.assert();
    }

    #[tokio::test]
    async fn edit_comment_without_body_and_notify_is_invalid() {
        let server = MockServer::start();
        let service = service_for(&server);

        let err = service
            .edit_comment(edit_input(None, &[]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
    }

    #[tokio::test]
    async fn edit_comment_forbidden_explains_own_comment_only() {
        let server = MockServer::start();
        let service = service_for(&server);

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(403).json_body(json!({
                "errors": [{"message": "It's not my own comment.(commentId:456)", "code": 5, "errorInfo": "", "moreInfo": ""}]
            }));
        });

        let err = service
            .edit_comment(edit_input(Some("修正後"), &[]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::Forbidden);
        assert_eq!(err.message, "コメントを編集できません");
        assert_eq!(
            err.hint.as_deref(),
            Some("編集できるのは自分が投稿したコメントだけです。コメント ID を確認してください")
        );
        assert_eq!(
            err.errors.as_ref().unwrap()[0].message,
            "It's not my own comment.(commentId:456)"
        );
    }

    #[tokio::test]
    async fn edit_comment_notification_failure_after_patch_reports_body_updated() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let service = service_for(&server);

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "修正後"));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(500).json_body(json!({
                "errors": [{"message": "boom", "code": 1, "errorInfo": "", "moreInfo": ""}]
            }));
        });

        let result = service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap();

        assert_eq!(result.comment.content.as_deref(), Some("修正後"));
        match result.problems.failures.as_slice() {
            [WriteFailure::Notify(err)] => {
                assert_eq!(err.kind, ErrorKind::BacklogInternalError);
                assert_eq!(err.errors.as_ref().unwrap()[0].message, "boom");
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn edit_comment_notification_forbidden_after_patch_keeps_body_updated_message() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let service = service_for(&server);

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "修正後"));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(403).json_body(json!({
                "errors": [{"message": "no permission", "code": 5, "errorInfo": "", "moreInfo": ""}]
            }));
        });

        let result = service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap();

        assert!(matches!(
            result.problems.failures.as_slice(),
            [WriteFailure::Notify(err)] if err.kind == ErrorKind::Forbidden
        ));
    }

    #[tokio::test]
    async fn edit_comment_notification_failure_without_body_is_plain_error() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let service = service_for(&server);

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "本文"));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments/456/notifications");
            then.status(500).json_body(json!({
                "errors": [{"message": "boom", "code": 1, "errorInfo": "", "moreInfo": ""}]
            }));
        });

        let err = service
            .edit_comment(edit_input(None, &["sato"]))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::BacklogInternalError);
    }

    #[tokio::test]
    async fn edit_comment_resolves_myself_before_patch() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/projects/PROJ/users");
            then.status(200)
                .json_body(json!([{"id": 3, "userId": "sato", "name": "佐藤 太郎"}]));
        });
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/users/myself");
            then.status(500).json_body(json!({
                "errors": [{"message": "boom", "code": 1, "errorInfo": "", "moreInfo": ""}]
            }));
        });
        let service = service_for(&server);

        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456");
            then.status(200).json_body(comment_response(456, "修正後"));
        });

        service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap_err();

        patch.assert_calls(0);
    }
}
