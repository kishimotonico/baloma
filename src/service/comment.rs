use std::path::PathBuf;

use super::attachment::{AttachedFile, attachment_id_params, validate_attachment_files};
use super::{
    ATTACHMENT_WRITE, COMMENT_READ, COMMENT_WRITE, IssueKey, MAX_COUNT, PAGE_SIZE, Service,
    clamp_count, with_issue_context,
};
use crate::client::Param;
use crate::error::{AttachmentOperation, BalomaError, ErrorKind};
use crate::mention::Unresolved;
use crate::models::Comment;

/// コメント編集系 API の 403 は、他人のコメントか存在しないコメント ID のときに返る。
fn with_comment_edit_context(err: BalomaError, issue_key: &IssueKey) -> BalomaError {
    if err.kind == ErrorKind::Forbidden {
        err.with_message_and_hint(
            "コメントを編集できません",
            Some(
                "編集できるのは自分が投稿したコメントだけです。コメント ID を確認してください"
                    .to_string(),
            ),
        )
    } else {
        with_issue_context(err, issue_key)
    }
}

/// 本文の更新後にお知らせの追加が失敗したとき、本文が更新済みであることを伝える。
/// kind・終了コード・API の詳細は元のエラーのまま
fn after_body_updated(err: BalomaError) -> BalomaError {
    let message = if err.kind == ErrorKind::NetworkError {
        "本文は更新しましたが、お知らせの追加に失敗した可能性があります"
    } else {
        "本文は更新しましたが、お知らせの追加に失敗しました"
    };
    let retry = "--notify だけを指定して comment edit を再実行してください";
    let hint = if err.kind == ErrorKind::Forbidden {
        format!("お知らせを追加する権限がありません。{retry}")
    } else {
        retry.to_string()
    };
    err.with_message_and_hint(message, Some(hint))
}

#[derive(Debug, Clone)]
pub struct CommentListInput {
    pub issue_key: IssueKey,
    pub count: u32,
    pub all: bool,
}

#[derive(Debug, Clone)]
pub struct CommentListResult {
    pub comments: Vec<Comment>,
    pub count: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone)]
pub struct CommentAddInput {
    pub issue_key: IssueKey,
    pub content: String,
    pub attachment_paths: Vec<PathBuf>,
    pub notify: Vec<String>,
    pub no_mention: bool,
}

#[derive(Debug, Clone)]
pub struct CommentEditInput {
    pub issue_key: IssueKey,
    pub comment_id: u64,
    pub content: Option<String>,
    pub notify: Vec<String>,
    pub no_mention: bool,
}

#[derive(Debug, Clone)]
pub struct CommentEditResult {
    pub comment: Comment,
    pub unresolved_mentions: Vec<Unresolved>,
}

#[derive(Debug, Clone)]
pub struct CommentAddResult {
    pub comment: Comment,
    pub issue_key: String,
    pub attachments: Vec<AttachedFile>,
    pub unresolved_mentions: Vec<Unresolved>,
}

impl Service {
    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub async fn list_comments(
        &self,
        input: CommentListInput,
    ) -> Result<CommentListResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        self.permissions()
            .check_project(issue_key.project_key(), &[COMMENT_READ])?;
        let count = clamp_count(input.count);

        if input.all {
            let comments = self.fetch_all_comments(&issue_key).await?;
            let total = comments.len();
            return Ok(CommentListResult {
                comments,
                count: total,
                has_more: false,
            });
        }

        let request_count = count.saturating_add(1).min(MAX_COUNT);
        let params = vec![
            Param::new("order", "asc"),
            Param::new("count", request_count.to_string()),
        ];

        let fetched = self
            .client
            .get_issue_comments(&issue_key, &params)
            .await
            .map_err(|err| with_issue_context(err, &issue_key))?;
        let has_more = if count < MAX_COUNT {
            fetched.len() > count as usize
        } else if fetched.len() < MAX_COUNT as usize {
            false
        } else {
            let last_id = fetched[fetched.len() - 1].id;
            let probe_params = vec![
                Param::new("order", "asc"),
                Param::new("count", "2"),
                Param::new("minId", last_id.to_string()),
            ];
            self.client
                .get_issue_comments(&issue_key, &probe_params)
                .await
                .map_err(|err| with_issue_context(err, &issue_key))?
                .iter()
                .any(|comment| comment.id > last_id)
        };
        let comments: Vec<Comment> = fetched.into_iter().take(count as usize).collect();
        let displayed = comments.len();

        Ok(CommentListResult {
            comments,
            count: displayed,
            has_more,
        })
    }

    #[tracing::instrument(skip_all, fields(issue = %issue_key))]
    pub async fn fetch_all_comments(
        &self,
        issue_key: &IssueKey,
    ) -> Result<Vec<Comment>, BalomaError> {
        let mut all: Vec<Comment> = Vec::new();
        let mut min_id: Option<u64> = None;

        loop {
            let mut params = vec![
                Param::new("order", "asc"),
                Param::new("count", PAGE_SIZE.to_string()),
            ];
            if let Some(id) = min_id {
                params.push(Param::new("minId", id.to_string()));
            }

            let batch = self
                .client
                .get_issue_comments(issue_key, &params)
                .await
                .map_err(|err| with_issue_context(err, issue_key))?;
            let batch_len = batch.len();
            if batch_len == 0 {
                break;
            }

            // minId が下限を含むか含まないかは API リファレンスに明記がない。
            // 直前ページの最終 ID をそのまま渡し、取得済みの ID を落として重複と
            // 取りこぼしのどちらも防ぐ。
            let last_id = batch[batch_len - 1].id;
            match min_id {
                Some(boundary) => all.extend(batch.into_iter().filter(|c| c.id > boundary)),
                None => all.extend(batch),
            }

            if batch_len < PAGE_SIZE as usize {
                break;
            }
            // 境界が進まないなら同じページを取り続けることになるので打ち切る
            if min_id.is_some_and(|boundary| last_id <= boundary) {
                break;
            }
            min_id = Some(last_id);
        }

        tracing::debug!(total = all.len(), "fetched all comments");
        Ok(all)
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub async fn add_comment(
        &self,
        input: CommentAddInput,
    ) -> Result<CommentAddResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        let mut required = vec![COMMENT_WRITE];
        if !input.attachment_paths.is_empty() {
            required.push(ATTACHMENT_WRITE);
        }
        self.permissions()
            .check_project(issue_key.project_key(), &required)?;
        validate_attachment_files(&input.attachment_paths).await?;
        let notify_params = self
            .notified_user_params(issue_key.project_key().as_str(), &input.notify)
            .await?;

        let (content, unresolved_mentions) = self
            .convert_mentions(
                issue_key.project_key().as_str(),
                input.content,
                input.no_mention,
            )
            .await?;

        let uploaded = self.upload_files(&input.attachment_paths).await?;

        let mut params = vec![Param::new("content", content)];
        params.extend(attachment_id_params(&uploaded));
        params.extend(notify_params);

        let comment = self
            .client
            .add_comment(&issue_key, &params)
            .await
            .map_err(|err| with_issue_context(err, &issue_key))?;

        // changeLog にはサイズがないので、ファイル名で1対1に消し込む
        let attachments = attachment_change_logs(&comment);
        let mut remaining = attachments.iter().map(|a| &a.name).collect::<Vec<_>>();
        let missing: Vec<String> = uploaded
            .iter()
            .filter(
                |file| match remaining.iter().position(|name| **name == file.name) {
                    Some(index) => {
                        remaining.remove(index);
                        false
                    }
                    None => true,
                },
            )
            .map(|file| file.name.clone())
            .collect();
        if !missing.is_empty() {
            return Err(BalomaError::attachment_not_registered(
                AttachmentOperation::CommentAdded,
                &issue_key,
                &missing,
            ));
        }

        tracing::debug!(
            comment_id = comment.id,
            attachments = uploaded.len(),
            "comment added"
        );
        Ok(CommentAddResult {
            comment,
            issue_key: issue_key.to_string(),
            attachments,
            unresolved_mentions,
        })
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key, comment_id = input.comment_id))]
    pub async fn edit_comment(
        &self,
        input: CommentEditInput,
    ) -> Result<CommentEditResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        self.permissions()
            .check_project(issue_key.project_key(), &[COMMENT_WRITE])?;
        if input.content.is_none() && input.notify.is_empty() {
            return Err(BalomaError::invalid_request(
                "コメント本文または --notify が指定されていません",
                Some("--body、--body-file、--notify のいずれかを指定してください".to_string()),
            ));
        }
        let notify_ids = self
            .resolve_notify_ids(issue_key.project_key().as_str(), &input.notify)
            .await?;

        let myself = if notify_ids.is_empty() {
            None
        } else {
            Some(self.resolver.resolve_myself_id().await?)
        };

        let mut unresolved_mentions = Vec::new();
        let mut comment = None;
        let body_updated = input.content.is_some();
        if let Some(content) = input.content {
            let (content, unresolved) = self
                .convert_mentions(issue_key.project_key().as_str(), content, input.no_mention)
                .await?;
            unresolved_mentions = unresolved;
            let params = vec![Param::new("content", content)];
            comment = Some(
                self.client
                    .update_comment(&issue_key, input.comment_id, &params)
                    .await
                    .map_err(|err| with_comment_edit_context(err, &issue_key))?,
            );
        }
        let current = match comment {
            Some(comment) => comment,
            None => self
                .client
                .get_comment(&issue_key, input.comment_id)
                .await
                .map_err(|err| with_comment_edit_context(err, &issue_key))?,
        };
        let comment = if let Some(myself) = myself {
            let params: Vec<Param> = notify_ids
                .into_iter()
                .filter(|id| {
                    *id != myself && !current.notifications.iter().any(|n| n.user.id == *id)
                })
                .map(|id| Param::new("notifiedUserId[]", id.to_string()))
                .collect();
            if params.is_empty() {
                current
            } else {
                self.client
                    .add_comment_notification(&issue_key, input.comment_id, &params)
                    .await
                    .map_err(|err| {
                        if body_updated {
                            after_body_updated(err)
                        } else {
                            with_comment_edit_context(err, &issue_key)
                        }
                    })?
            }
        } else {
            current
        };

        tracing::debug!(comment_id = input.comment_id, "comment edited");
        Ok(CommentEditResult {
            comment,
            unresolved_mentions,
        })
    }
}

fn attachment_change_logs(comment: &Comment) -> Vec<AttachedFile> {
    comment
        .change_log
        .iter()
        .flatten()
        .filter(|e| e.field == "attachment")
        .filter_map(|e| e.attachment_info.as_ref())
        .map(|info| AttachedFile {
            id: info.id,
            name: info.name.clone(),
        })
        .collect()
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
    async fn fetch_all_comments_min_id_inclusive_no_duplicate() {
        // minId が下限を含む API でも境界 ID の重複が混入しない
        let server = MockServer::start();
        let service = service_for(&server);

        let page1_ids: Vec<u64> = (1..=100).collect();
        let page2_ids: Vec<u64> = (100..=199).collect();
        let page3_ids: Vec<u64> = (199..=205).collect();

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

        let page3_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "199");
            then.status(200).json_body(json!(comment_batch(&page3_ids)));
        });

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
        let ids: Vec<u64> = comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, (1..=205).collect::<Vec<u64>>());

        page1_mock.assert();
        page2_mock.assert();
        page3_mock.assert();
    }

    #[tokio::test]
    async fn fetch_all_comments_min_id_exclusive_no_gap() {
        // minId が下限を含まない API でも取りこぼしがない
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
    async fn fetch_all_comments_stops_when_boundary_does_not_advance() {
        // 境界が進まない(同じページが返り続ける)とき無限ループせず打ち切る
        let server = MockServer::start();
        let service = service_for(&server);

        let page_ids: Vec<u64> = (1..=100).collect();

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
            then.status(200).json_body(json!(comment_batch(&page_ids)));
        });

        let page2_mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100")
                .query_param("minId", "100");
            then.status(200).json_body(json!(comment_batch(&page_ids)));
        });

        let comments = service.fetch_all_comments(&ik("PROJ-123")).await.unwrap();
        let ids: Vec<u64> = comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, page_ids);

        page1_mock.assert();
        page2_mock.assert();
    }

    #[tokio::test]
    async fn list_comments_has_more_when_extra_item_returned() {
        // count+1 件返ると has_more=true で count 件に切り詰める
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=21).map(|i| comment_json(67880 + i as u64)).collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "21");
            then.status(200).json_body(json!(batch));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                count: 20,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 20);
        assert!(result.has_more);
        assert_eq!(result.comments.len(), 20);
        mock.assert();
    }

    #[tokio::test]
    async fn list_comments_has_more_false_when_within_count() {
        // count 件以下なら has_more=false
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=5).map(|i| comment_json(i as u64)).collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "21");
            then.status(200).json_body(json!(batch));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                count: 20,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 5);
        assert!(!result.has_more);
        assert_eq!(result.comments.len(), 5);
        mock.assert();
    }

    #[tokio::test]
    async fn list_comments_count_100_probes_boundary_and_detects_more() {
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=100).map(|i| comment_json(67880 + i as u64)).collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100");
            then.status(200).json_body(json!(batch));
        });
        let probe = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "2")
                .query_param("minId", "67980");
            then.status(200).json_body(json!([comment_json(67981)]));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                count: 100,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 100);
        assert!(result.has_more);
        assert_eq!(result.comments.len(), 100);
        mock.assert();
        probe.assert();
    }

    #[tokio::test]
    async fn list_comments_count_100_is_not_more_at_exact_boundary() {
        let server = MockServer::start();
        let service = service_for(&server);

        let batch: Vec<_> = (1..=100).map(|i| comment_json(67880 + i as u64)).collect();

        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "100");
            then.status(200).json_body(json!(batch));
        });
        let probe = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/comments")
                .query_param("apiKey", "test-key")
                .query_param("order", "asc")
                .query_param("count", "2")
                .query_param("minId", "67980");
            then.status(200).json_body(json!([comment_json(67980)]));
        });

        let result = service
            .list_comments(CommentListInput {
                issue_key: ik("PROJ-123"),
                count: 100,
                all: false,
            })
            .await
            .unwrap();

        assert_eq!(result.count, 100);
        assert!(!result.has_more);
        assert_eq!(result.comments.len(), 100);
        mock.assert();
        probe.assert();
    }

    #[tokio::test]
    async fn add_comment_rejects_silent_attachment_failure() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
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

        let err = service
            .add_comment(CommentAddInput {
                issue_key: ik("PROJ-123"),
                content: "添付します".to_string(),
                attachment_paths: vec![file_path],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(
            err.message
                .contains("課題 PROJ-123 へのコメントは投稿しましたが")
        );
        assert!(err.message.contains("1 件が登録されませんでした: shot.png"));
        assert_attach_add_hint(&err, "PROJ-123");
        assert!(
            err.hint
                .as_deref()
                .unwrap()
                .contains("コメントには後から添付できない")
        );
    }

    #[tokio::test]
    async fn add_comment_returns_registered_attachments_from_change_log() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;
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

        assert_eq!(result.attachments.len(), 1);
        assert_eq!(result.attachments[0].id, 501);
        assert_eq!(result.attachments[0].name, "設計書.png");
    }

    #[tokio::test]
    async fn edit_comment_body_only_patches_content() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

        let err = service
            .edit_comment(edit_input(None, &[]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
    }

    #[tokio::test]
    async fn edit_comment_forbidden_explains_own_comment_only() {
        let server = MockServer::start();
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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

        let err = service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::BacklogInternalError);
        assert_eq!(
            err.message,
            "本文は更新しましたが、お知らせの追加に失敗しました"
        );
        assert_eq!(
            err.hint.as_deref(),
            Some("--notify だけを指定して comment edit を再実行してください")
        );
        assert_eq!(err.errors.as_ref().unwrap()[0].message, "boom");
    }

    #[tokio::test]
    async fn edit_comment_notification_forbidden_after_patch_keeps_body_updated_message() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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

        let err = service
            .edit_comment(edit_input(Some("修正後"), &["sato"]))
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::Forbidden);
        assert!(err.message.starts_with("本文は更新しました"));
        assert!(err.hint.as_deref().unwrap().contains("--notify だけを指定"));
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
        let (service, _home, _guard) = service_with_isolated_cache(&server).await;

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
