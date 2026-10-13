use super::{ProjectKey, Service};
use crate::client::Param;
use crate::error::{BalomaError, ResolverKind};
use crate::mention::{self, MentionKind, MentionTarget, Unresolved};
use crate::resolver::ProjectMembers;

impl Service {
    /// 本文の `@名前` をメンション記法に変換する。変換できなかった `@` は本文のまま残して返す。
    /// 候補はまずキャッシュで試し、見つからない `@` があればユーザーとチームを1回だけ更新して変換し直す
    pub(super) async fn convert_mentions(
        &self,
        project_key: &ProjectKey,
        text: String,
        no_mention: bool,
    ) -> Result<(String, Vec<Unresolved>), BalomaError> {
        if no_mention || !text.contains('@') {
            return Ok((text, Vec::new()));
        }
        let format = self
            .resolver
            .resolve_text_formatting_rule(project_key)
            .await?;
        if !mention::has_mention_candidates(&text, format) {
            return Ok((text, Vec::new()));
        }

        let members = self.resolver.project_members(project_key, false).await?;
        let mut converted = mention::convert(&text, format, &mention_targets(&members));
        if !converted.unresolved.is_empty() && members.cached {
            let members = self.resolver.project_members(project_key, true).await?;
            converted = mention::convert(&text, format, &mention_targets(&members));
        }
        Ok((converted.text, converted.unresolved))
    }

    /// `--notify` の名前を解決し、重複を除いた `notifiedUserId[]` を返す。
    pub(super) async fn notified_user_params(
        &self,
        project_key: &ProjectKey,
        names: &[String],
    ) -> Result<Vec<Param>, BalomaError> {
        let ids = self.resolve_notify_ids(project_key, names).await?;
        Ok(ids
            .into_iter()
            .map(|id| Param::new("notifiedUserId[]", id.to_string()))
            .collect())
    }

    pub(super) async fn resolve_notify_ids(
        &self,
        project_key: &ProjectKey,
        names: &[String],
    ) -> Result<Vec<u64>, BalomaError> {
        let mut ids: Vec<u64> = Vec::new();
        for name in names {
            let id = self
                .resolver
                .resolve_user_id(project_key, name, ResolverKind::NotifyTarget)
                .await?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}

fn mention_targets(members: &ProjectMembers) -> Vec<MentionTarget> {
    let users = members.users.iter().map(|user| MentionTarget {
        kind: MentionKind::User,
        id: user.id,
        label: user.display_id(),
        names: user.names().map(String::from).collect(),
    });
    let teams = members.teams.iter().map(|team| MentionTarget {
        kind: MentionKind::Team,
        id: team.id,
        label: team.name.clone(),
        names: vec![team.name.clone()],
    });
    users.chain(teams).collect()
}

#[cfg(test)]
mod tests {
    use httpmock::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::error::ErrorKind;
    use crate::service::test_support::*;
    use crate::service::{CommentAddInput, IssueCreateInput};

    struct MentionMocks<'a> {
        project: httpmock::Mock<'a>,
        users: httpmock::Mock<'a>,
        teams: httpmock::Mock<'a>,
    }

    fn mention_users() -> serde_json::Value {
        json!([
            {"id": 2, "userId": "yamada", "name": "山田太郎"},
            {"id": 3, "userId": "sato", "name": "佐藤 太郎"},
        ])
    }

    fn mention_mocks<'a>(
        server: &'a MockServer,
        rule: &str,
        users: serde_json::Value,
    ) -> MentionMocks<'a> {
        let project = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!({
                "id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": rule
            }));
        });
        let users = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/users")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(users);
        });
        let teams = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/teams")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!([{"id": 7, "name": "開発チーム", "members": []}]));
        });
        MentionMocks {
            project,
            users,
            teams,
        }
    }

    fn comment_post<'a>(server: &'a MockServer, content: &str) -> httpmock::Mock<'a> {
        let content = content.to_string();
        server.mock(move |when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments")
                .form_urlencoded_tuple("content", content.clone());
            then.status(200).json_body(comment_response(1, &content));
        })
    }

    fn comment_add_input(content: &str, no_mention: bool) -> CommentAddInput {
        CommentAddInput {
            issue_key: ik("PROJ-123"),
            content: content.to_string(),
            attachment_paths: vec![],
            notify: vec![],
            no_mention,
        }
    }

    fn not_found(fragment: &str) -> Unresolved {
        Unresolved::NotFound {
            fragment: fragment.to_string(),
        }
    }

    #[tokio::test]
    async fn comment_without_at_sign_fetches_no_candidates() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "メンションなし");
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input("メンションなし", false))
            .await
            .unwrap();

        post.assert();
        mocks.project.assert_calls(0);
        mocks.users.assert_calls(0);
        mocks.teams.assert_calls(0);
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn comment_with_only_excluded_or_email_at_sign_fetches_no_candidates() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let text = "連絡先は foo@example.com と `@sato` です";
        let post = comment_post(&server, text);
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        service
            .add_comment(comment_add_input(text, false))
            .await
            .unwrap();

        post.assert();
        mocks.users.assert_calls(0);
        mocks.teams.assert_calls(0);
    }

    #[tokio::test]
    async fn comment_converts_user_and_team_mentions() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "<@U3> さん、<@T7> に共有します");
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input(
                "@佐藤太郎 さん、@開発チーム に共有します",
                false,
            ))
            .await
            .unwrap();

        post.assert();
        mocks.project.assert_calls(1);
        mocks.users.assert_calls(1);
        mocks.teams.assert_calls(1);
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn no_mention_flag_skips_conversion_and_lookups() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "@sato です");
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input("@sato です", true))
            .await
            .unwrap();

        post.assert();
        mocks.project.assert_calls(0);
        mocks.users.assert_calls(0);
        mocks.teams.assert_calls(0);
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn text_formatting_rule_selects_exclusion_syntax() {
        let backlog_server = MockServer::start();
        mention_mocks(&backlog_server, "backlog", mention_users());
        let post = comment_post(&backlog_server, "{code}@sato{/code} <@U3>");
        let (_guard, _home, service) = service_with_isolated_cache(&backlog_server).await;
        service
            .add_comment(comment_add_input("{code}@sato{/code} @sato", false))
            .await
            .unwrap();
        post.assert();
        drop(_guard);

        let markdown_server = MockServer::start();
        mention_mocks(&markdown_server, "markdown", mention_users());
        let post = comment_post(&markdown_server, "{code}<@U3>{/code} <@U3>");
        let (_guard, _home, service) = service_with_isolated_cache(&markdown_server).await;
        service
            .add_comment(comment_add_input("{code}@sato{/code} @sato", false))
            .await
            .unwrap();
        post.assert();
    }

    #[tokio::test]
    async fn unknown_mention_on_cold_cache_does_not_refetch() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "@nobody と <@U3>");
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input("@nobody と @sato", false))
            .await
            .unwrap();

        post.assert();
        mocks.users.assert_calls(1);
        mocks.teams.assert_calls(1);
        assert_eq!(result.unresolved_mentions, vec![not_found("@nobody")]);
    }

    #[tokio::test]
    async fn unknown_mention_with_cached_candidates_refreshes_once() {
        let server = MockServer::start();
        let mut mocks = mention_mocks(&server, "markdown", mention_users());
        let first = comment_post(&server, "<@U3>");
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;
        service
            .add_comment(comment_add_input("@sato", false))
            .await
            .unwrap();
        first.assert();
        mocks.users.assert_calls(1);

        mocks.users.delete();
        let users = server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/users")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 3, "userId": "sato", "name": "佐藤 太郎"},
                {"id": 9, "userId": "tanaka", "name": "田中 花子"},
            ]));
        });
        let second = comment_post(&server, "<@U9> と @nobody と @nobody2");
        let result = service
            .add_comment(comment_add_input("@田中花子 と @nobody と @nobody2", false))
            .await
            .unwrap();

        second.assert();
        users.assert_calls(1);
        mocks.teams.assert_calls(2);
        assert_eq!(
            result.unresolved_mentions,
            vec![not_found("@nobody"), not_found("@nobody2")]
        );
    }

    #[tokio::test]
    async fn ambiguous_mention_is_reported_with_candidates() {
        let server = MockServer::start();
        mention_mocks(
            &server,
            "markdown",
            json!([
                {"id": 3, "userId": "sato1", "name": "佐藤"},
                {"id": 4, "userId": "sato2", "name": "佐藤"},
            ]),
        );
        let post = comment_post(&server, "@佐藤 さん");
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let result = service
            .add_comment(comment_add_input("@佐藤 さん", false))
            .await
            .unwrap();

        post.assert();
        assert_eq!(
            result.unresolved_mentions,
            vec![Unresolved::Ambiguous {
                fragment: "@佐藤".to_string(),
                candidates: vec!["sato1".to_string(), "sato2".to_string()],
            }]
        );
    }

    #[tokio::test]
    async fn project_format_users_and_teams_are_persisted_across_services() {
        let server = MockServer::start();
        let mocks = mention_mocks(&server, "markdown", mention_users());
        let post = comment_post(&server, "<@U3>");
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;
        service
            .add_comment(comment_add_input("@sato", false))
            .await
            .unwrap();
        drop(service);

        let second_service = service_for(&server);
        second_service
            .add_comment(comment_add_input("@sato", false))
            .await
            .unwrap();

        post.assert_calls(2);
        mocks.project.assert_calls(1);
        mocks.users.assert_calls(1);
        mocks.teams.assert_calls(1);
    }

    #[tokio::test]
    async fn edit_comment_converts_content_and_reports_unresolved() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", mention_users());
        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456")
                .form_urlencoded_tuple("content", "<@U3> と @x");
            then.status(200)
                .json_body(comment_response(456, "<@U3> と @x"));
        });
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let mut input = edit_input(Some("@sato と @x"), &[]);
        let result = service.edit_comment(input.clone()).await.unwrap();
        patch.assert();
        assert_eq!(result.unresolved_mentions, vec![not_found("@x")]);

        input.no_mention = true;
        input.content = Some("<@U3> と @x".to_string());
        let result = service.edit_comment(input).await.unwrap();
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn create_issue_converts_description_only() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", mention_users());
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/issueTypes")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!([{"id": 1, "name": "タスク"}]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/priorities")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([{"id": 3, "name": "中"}]));
        });
        let create = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .form_urlencoded_tuple("summary", "@sato の件")
                .form_urlencoded_tuple("description", "<@U3> お願いします @unknown");
            then.status(200).json_body(created_issue_json());
        });
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let result = service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "@sato の件".to_string(),
                description: Some("@sato お願いします @unknown".to_string()),
                priority: None,
                assignee: None,
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec![],
                no_mention: false,
            })
            .await
            .unwrap();

        create.assert();
        assert_eq!(result.unresolved_mentions, vec![not_found("@unknown")]);
    }

    #[tokio::test]
    async fn update_issue_converts_description() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", mention_users());
        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("description", "<@T7> 確認");
            then.status(200).json_body(created_issue_json());
        });
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let mut input = update_input_with_summary("");
        input.summary = None;
        input.description = Some("@開発チーム 確認".to_string());
        let result = service.update_issue(input).await.unwrap();

        patch.assert();
        assert!(result.unresolved_mentions.is_empty());
    }

    #[tokio::test]
    async fn update_issue_converts_comment_and_separates_unresolved() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", mention_users());
        let patch = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("summary", "新件名")
                .form_urlencoded_tuple("comment", "<@T7> 確認 @unknown");
            then.status(200).json_body(created_issue_json());
        });
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let mut input = update_input_with_summary("新件名");
        input.comment = Some("@開発チーム 確認 @unknown".to_string());
        let result = service.update_issue(input).await.unwrap();

        patch.assert();
        assert!(result.unresolved_mentions.is_empty());
        assert_eq!(
            result.comment_unresolved_mentions,
            vec![not_found("@unknown")]
        );
    }

    #[tokio::test]
    async fn update_issue_with_only_comment_sends_comment_and_notify() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("comment", "確認お願いします")
                .form_urlencoded_tuple("notifiedUserId[]", "3");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input_with_summary("");
        input.summary = None;
        input.comment = Some("確認お願いします".to_string());
        input.notify = vec!["sato".to_string()];
        service.update_issue(input).await.unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn notify_unknown_user_is_reported_as_notify_target() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let err = service
            .edit_comment(edit_input(None, &["存在しない"]))
            .await
            .unwrap_err();

        assert_eq!(err.message, "通知先が見つかりません: 存在しない");
    }

    #[tokio::test]
    async fn add_comment_sends_deduplicated_notified_users() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments")
                .form_urlencoded_tuple("content", "お願いします")
                .form_urlencoded_tuple("notifiedUserId[]", "3")
                .form_urlencoded_tuple("notifiedUserId[]", "2");
            then.status(200)
                .json_body(comment_response(1, "お願いします"));
        });

        service
            .add_comment(CommentAddInput {
                issue_key: ik("PROJ-123"),
                content: "お願いします".to_string(),
                attachment_paths: vec![],
                notify: vec![
                    "佐藤 太郎".to_string(),
                    "yamada".to_string(),
                    "sato".to_string(),
                ],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn create_issue_sends_multiple_notified_users() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        write_project_mocks(&server);
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .form_urlencoded_tuple("notifiedUserId[]", "3")
                .form_urlencoded_tuple("notifiedUserId[]", "2");
            then.status(200).json_body(created_issue_json());
        });

        service
            .create_issue(IssueCreateInput {
                project: Some("PROJ".parse().unwrap()),
                issue_type: "タスク".to_string(),
                summary: "新機能".to_string(),
                description: None,
                priority: None,
                assignee: None,
                parent: None,
                start_date: None,
                due_date: None,
                fields: vec![],
                attrs: Default::default(),
                attachment_paths: vec![],
                notify: vec!["佐藤 太郎".to_string(), "yamada".to_string()],
                no_mention: false,
            })
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_sends_notified_users_with_changes() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("summary", "新件名")
                .form_urlencoded_tuple("notifiedUserId[]", "3")
                .form_urlencoded_tuple("notifiedUserId[]", "2");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input_with_summary("新件名");
        input.notify = vec!["sato".to_string(), "@me".to_string()];
        service.update_issue(input).await.unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_with_only_notify_is_no_changes() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let (_guard, _home, service) = service_with_isolated_cache(&server).await;

        let mock = server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input_with_summary("");
        input.summary = None;
        input.notify = vec!["sato".to_string()];
        let err = service.update_issue(input).await.unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        mock.assert_calls(0);
    }
}
