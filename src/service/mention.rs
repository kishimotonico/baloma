use super::{ProjectKey, SpaceService};
use crate::error::BalomaError;
use crate::mention::{self, MentionKind, MentionTarget, Unresolved};
use crate::resolver::ProjectMembers;
use crate::resolver::ResolverKind;

impl SpaceService {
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

    /// 送った本文のメンション記法を、応答と比べられるよう `@表示名` に戻す。
    /// 対応する宛先がないとき(一覧を取得できないときも)は記法のまま残す
    pub(super) async fn revert_mentions(&self, project_key: &ProjectKey, text: &str) -> String {
        if !text.contains("<@") {
            return text.to_string();
        }
        let Ok(members) = self.resolver.project_members(project_key, false).await else {
            return text.to_string();
        };
        mention::revert(text, |kind, id| match kind {
            MentionKind::User => members
                .users
                .iter()
                .find(|user| user.id == id)
                .map(|user| user.name.as_str()),
            MentionKind::Team => members
                .teams
                .iter()
                .find(|team| team.id == id)
                .map(|team| team.name.as_str()),
        })
    }

    /// `--notify` の名前を解決し、重複を除いたユーザー ID を返す。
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
    use crate::service::{CommentAddInput, IssueFields};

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
        mock_current_issue(server);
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
        let service = service_for(&server);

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
        let service = service_for(&server);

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
        let service = service_for(&server);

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
        let service = service_for(&server);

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
        let service = service_for(&backlog_server);
        service
            .add_comment(comment_add_input("{code}@sato{/code} @sato", false))
            .await
            .unwrap();
        post.assert();

        let markdown_server = MockServer::start();
        mention_mocks(&markdown_server, "markdown", mention_users());
        let post = comment_post(&markdown_server, "{code}<@U3>{/code} <@U3>");
        let service = service_for(&markdown_server);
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
        let service = service_for(&server);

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
        let service = service_for(&server);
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
        let service = service_for(&server);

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
        let cache_dir = tempfile::tempdir().unwrap();
        let service = service_with_cache_dir(&server, cache_dir.path());
        service
            .add_comment(comment_add_input("@sato", false))
            .await
            .unwrap();
        drop(service);

        let second_service = service_with_cache_dir(&server, cache_dir.path());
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
        let service = service_for(&server);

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
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/customFields")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });
        let create = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .form_urlencoded_tuple("summary", "@sato の件")
                .form_urlencoded_tuple("description", "<@U3> お願いします @unknown");
            then.status(200).json_body(created_issue_json());
        });
        let service = service_for(&server);

        let mut input = create_input(IssueFields {
            description: Some("@sato お願いします @unknown".to_string()),
            ..Default::default()
        });
        input.summary = "@sato の件".to_string();
        let result = service.create_issue(input).await.unwrap();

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
        let service = service_for(&server);

        let input = update_input(IssueFields {
            description: Some("@開発チーム 確認".to_string()),
            ..Default::default()
        });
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
        let service = service_for(&server);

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
        mock_current_issue(&server);
        notify_user_mocks(&server);
        let service = service_for(&server);

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("comment", "確認お願いします")
                .form_urlencoded_tuple("notifiedUserId[]", "3");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input(IssueFields {
            notify: vec!["sato".to_string()],
            ..Default::default()
        });
        input.comment = Some("確認お願いします".to_string());
        service.update_issue(input).await.unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn notify_unknown_user_is_reported_as_notify_target() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let service = service_for(&server);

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
        let service = service_for(&server);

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
        let service = service_for(&server);

        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/issues")
                .form_urlencoded_tuple("notifiedUserId[]", "3")
                .form_urlencoded_tuple("notifiedUserId[]", "2");
            then.status(200).json_body(created_issue_json());
        });

        service
            .create_issue(create_input(IssueFields {
                notify: vec!["佐藤 太郎".to_string(), "yamada".to_string()],
                ..Default::default()
            }))
            .await
            .unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_sends_notified_users_with_changes() {
        let server = MockServer::start();
        mock_current_issue(&server);
        notify_user_mocks(&server);
        let service = service_for(&server);

        let mock = server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("summary", "新件名")
                .form_urlencoded_tuple("notifiedUserId[]", "3")
                .form_urlencoded_tuple("notifiedUserId[]", "2");
            then.status(200).json_body(created_issue_json());
        });

        let mut input = update_input_with_summary("新件名");
        input.fields.notify = vec!["sato".to_string(), "@me".to_string()];
        service.update_issue(input).await.unwrap();

        mock.assert();
    }

    #[tokio::test]
    async fn update_issue_with_only_notify_is_no_changes() {
        let server = MockServer::start();
        notify_user_mocks(&server);
        let service = service_for(&server);

        let mock = server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-99");
            then.status(200).json_body(created_issue_json());
        });

        let input = update_input(IssueFields {
            notify: vec!["sato".to_string()],
            ..Default::default()
        });
        let err = service.update_issue(input).await.unwrap_err();

        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        mock.assert_calls(0);
    }

    const DUMMY: &str = "だみー ゆーざー🐇";

    fn revert_users() -> serde_json::Value {
        json!([{"id": 5, "userId": "dummy", "name": DUMMY}])
    }

    fn revert_comment_post<'a>(
        server: &'a MockServer,
        sent: &str,
        returned: &str,
    ) -> httpmock::Mock<'a> {
        let sent = sent.to_string();
        let returned = returned.to_string();
        server.mock(move |when, then| {
            when.method(POST)
                .path("/api/v2/issues/PROJ-123/comments")
                .form_urlencoded_tuple("content", sent.clone());
            then.status(200).json_body(comment_response(1, &returned));
        })
    }

    #[tokio::test]
    async fn add_comment_compares_with_mentions_reverted_to_names() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", revert_users());
        let text = format!("@{DUMMY} と @開発チーム と <@U99>");
        let post = revert_comment_post(&server, "<@U5> と <@T7> と <@U99>", &text);
        let service = service_for(&server);

        let result = service
            .add_comment(comment_add_input(
                &format!("@{DUMMY} と @開発チーム と <@U99>"),
                false,
            ))
            .await
            .unwrap();
        post.assert();
        assert!(result.problems.is_empty(), "{:?}", result.problems);
    }

    #[tokio::test]
    async fn add_comment_reverts_hand_written_notation_with_no_mention() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", revert_users());
        revert_comment_post(&server, "<@U5> です", &format!("@{DUMMY} です"));
        let service = service_for(&server);

        let result = service
            .add_comment(comment_add_input("<@U5> です", true))
            .await
            .unwrap();
        assert!(result.problems.is_empty(), "{:?}", result.problems);
    }

    #[tokio::test]
    async fn add_comment_reports_different_text_with_reverted_requested() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", revert_users());
        revert_comment_post(&server, "<@U5> です", "別の本文");
        let service = service_for(&server);

        let result = service
            .add_comment(comment_add_input("<@U5> です", true))
            .await
            .unwrap();
        let [item] = result.problems.not_applied.as_slice() else {
            panic!("{:?}", result.problems);
        };
        assert_eq!(item.requested, json!(format!("@{DUMMY} です")));
        assert_eq!(item.actual, json!("別の本文"));
    }

    #[tokio::test]
    async fn edit_comment_compares_with_mentions_reverted_to_names() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", revert_users());
        let text = format!("@{DUMMY} と @開発チーム");
        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456")
                .form_urlencoded_tuple("content", "<@U5> と <@T7>");
            then.status(200).json_body(comment_response(456, &text));
        });
        let service = service_for(&server);

        let result = service
            .edit_comment(edit_input(Some(&text), &[]))
            .await
            .unwrap();
        assert!(result.problems.is_empty(), "{:?}", result.problems);

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123/comments/456")
                .form_urlencoded_tuple("content", "<@U5> 違う");
            then.status(200)
                .json_body(comment_response(456, "別の本文"));
        });
        let mut input = edit_input(Some("<@U5> 違う"), &[]);
        input.no_mention = true;
        let result = service.edit_comment(input).await.unwrap();
        assert_eq!(result.problems.not_applied.len(), 1);
    }

    #[tokio::test]
    async fn update_issue_compares_description_and_comment_with_names() {
        let server = MockServer::start();
        mention_mocks(&server, "markdown", revert_users());
        let mut issue = created_issue_json();
        issue["description"] = json!(format!("@{DUMMY} 確認"));
        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-99")
                .form_urlencoded_tuple("description", "<@U5> 確認")
                .form_urlencoded_tuple("comment", "<@T7> 共有");
            then.status(200).json_body(issue);
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-99/comments")
                .query_param("order", "desc")
                .query_param("count", "10");
            then.status(200).json_body(json!([{
                "id": 11,
                "content": "@開発チーム 共有",
                "changeLog": [{"field": "description", "originalValue": "", "newValue": "x"}],
                "createdUser": {"id": 1, "userId": "admin", "name": "admin"},
                "created": "2026-07-30T08:09:49Z",
                "updated": "2026-07-30T08:09:49Z",
            }]));
        });
        let service = service_for(&server);

        let mut input = update_input(IssueFields {
            description: Some(format!("@{DUMMY} 確認")),
            ..Default::default()
        });
        input.comment = Some("@開発チーム 共有".to_string());
        let result = service.update_issue(input).await.unwrap();
        assert!(result.problems.is_empty(), "{:?}", result.problems);
    }
}
