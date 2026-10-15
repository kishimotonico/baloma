//! 対象スペースの決定(docs/cli-design.md「スペースの決め方」)。
//! 権限の検査より前に行い、探索を省く経路は設けない。

use futures::future::try_join_all;

use super::{ProjectKey, Service, SpaceService};
use crate::error::{BalomaError, ErrorKind, Reason};
use crate::resolver::{ResolverKind, not_found};
use crate::space::SpaceHost;

/// スペースのプロジェクト一覧と、キャッシュから返したか
struct Listing {
    keys: Vec<ProjectKey>,
    cached: bool,
}

impl Service {
    /// `api` の対象スペース。プロジェクトを決めないので探索せず、
    /// 指定がなければ使えるスペースが1つのときだけそれになる。
    pub(crate) fn for_api(
        &self,
        requested: Option<&SpaceHost>,
    ) -> Result<&SpaceService, BalomaError> {
        match (requested, self.spaces.as_slice()) {
            (Some(host), _) => self.requested_space(host),
            (None, [only]) => Ok(only),
            (None, spaces) => Err(space_required(spaces)),
        }
    }

    /// プロジェクト `project` の対象スペース。指定があればそのスペース、
    /// 使えるスペースが1つならそれ、複数ならプロジェクト一覧から探す。
    pub(crate) async fn for_project(
        &self,
        project: &ProjectKey,
        requested: Option<&SpaceHost>,
    ) -> Result<&SpaceService, BalomaError> {
        let resolved = self
            .for_projects(std::slice::from_ref(project), requested)
            .await?;
        Ok(resolved[0])
    }

    /// `projects` それぞれの対象スペース(同じ順)。複数のスペースがあるときの一覧の取得は1回にまとめる。
    pub(crate) async fn for_projects(
        &self,
        projects: &[ProjectKey],
        requested: Option<&SpaceHost>,
    ) -> Result<Vec<&SpaceService>, BalomaError> {
        if let Some(host) = requested {
            let space = self.requested_space(host)?;
            return Ok(vec![space; projects.len()]);
        }
        if let [only] = self.spaces.as_slice() {
            return Ok(vec![only; projects.len()]);
        }

        let mut listings =
            try_join_all(self.spaces.iter().map(|space| space.listing(false))).await?;
        let any_missing = projects.iter().any(|project| {
            !listings
                .iter()
                .any(|listing| listing.keys.contains(project))
        });
        if any_missing {
            // 取得したばかりの一覧を取り直しても新しい情報はないので、キャッシュから返したものだけ取り直す
            listings = try_join_all(self.spaces.iter().zip(listings).map(
                |(space, listing)| async move {
                    if listing.cached {
                        space.listing(true).await
                    } else {
                        Ok(listing)
                    }
                },
            ))
            .await?;
        }

        projects
            .iter()
            .map(|project| self.pick(project, &listings))
            .collect()
    }

    /// `--space` で指定されたスペース。使えるスペースになければ `space_not_found`。
    fn requested_space(&self, host: &SpaceHost) -> Result<&SpaceService, BalomaError> {
        self.spaces
            .iter()
            .find(|space| space.host == *host)
            .ok_or_else(|| space_not_found(host, &self.spaces))
    }

    /// 一覧に `project` があるスペースを1つに絞る。
    fn pick(
        &self,
        project: &ProjectKey,
        listings: &[Listing],
    ) -> Result<&SpaceService, BalomaError> {
        let found: Vec<&SpaceService> = self
            .spaces
            .iter()
            .zip(listings)
            .filter(|(_, listing)| listing.keys.contains(project))
            .map(|(space, _)| space)
            .collect();
        match found.as_slice() {
            [only] => {
                tracing::debug!(project = %project, space = %only.host, "discovered space");
                Ok(only)
            }
            [] => Err(project_not_found(project, &self.spaces)),
            _ => Err(space_ambiguous(project, &found)),
        }
    }
}

impl SpaceService {
    /// このスペースのプロジェクト一覧。取得に失敗したら、元のエラーの種類を保ったままスペースを示す。
    async fn listing(&self, refresh: bool) -> Result<Listing, BalomaError> {
        let (keys, cached) = self.resolver.project_keys(refresh).await.map_err(|err| {
            let message = format!(
                "{} のプロジェクト一覧を取得できませんでした: {}",
                self.host, err.message
            );
            let hint = err.hint.clone();
            err.with_message_and_hint(message, hint)
                .with_reason(Reason::SpaceListFailed)
        })?;
        Ok(Listing { keys, cached })
    }
}

fn host_list<'a>(hosts: impl IntoIterator<Item = &'a SpaceService>) -> String {
    hosts
        .into_iter()
        .map(|space| space.host.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn space_required(spaces: &[SpaceService]) -> BalomaError {
    BalomaError::new(
        ErrorKind::SpaceRequired,
        format!(
            "対象のスペースを決められません: 使えるスペースが複数あります ({})",
            host_list(spaces)
        ),
        Some("対象のスペースを指定してください".to_string()),
    )
    .with_reason(Reason::SpaceRequired)
}

fn space_not_found(host: &SpaceHost, spaces: &[SpaceService]) -> BalomaError {
    BalomaError::new(
        ErrorKind::SpaceNotFound,
        format!(
            "スペースが見つかりません: {host} (使えるスペース: {})",
            host_list(spaces)
        ),
        Some("認証情報を登録したスペースを指定してください".to_string()),
    )
    .with_reason(Reason::SpaceNotFound)
}

fn space_ambiguous(project: &ProjectKey, found: &[&SpaceService]) -> BalomaError {
    let hosts: Vec<&str> = found.iter().map(|space| space.host.as_str()).collect();
    BalomaError::new(
        ErrorKind::SpaceAmbiguous,
        format!(
            "プロジェクト {project} が複数のスペースで見つかりました: {}",
            hosts.join(", ")
        ),
        Some("対象のスペースを指定してください".to_string()),
    )
    .with_details(serde_json::json!(hosts))
    .with_reason(Reason::SpaceAmbiguous {
        hosts: hosts.iter().map(ToString::to_string).collect(),
    })
}

fn project_not_found(project: &ProjectKey, spaces: &[SpaceService]) -> BalomaError {
    let err = not_found(ResolverKind::Project, project.as_str(), &[]);
    let message = format!("{} (探索したスペース: {})", err.message, host_list(spaces));
    let hint = err.hint.clone();
    err.with_message_and_hint(message, hint)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use httpmock::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::permission::{Layer, PermissionConfig, PermissionLayers, PermissionTarget};
    use crate::service::test_support::{ik, projects_json, service_of, space_for};

    fn pk(key: &str) -> ProjectKey {
        key.parse().unwrap()
    }

    fn host(host: &str) -> SpaceHost {
        SpaceHost::parse_input(host).unwrap()
    }

    fn mock_projects<'a>(server: &'a MockServer, keys: &[&str]) -> httpmock::Mock<'a> {
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(projects_json(keys));
        })
    }

    /// スペース a.backlog.jp と b.backlog.jp
    fn two_spaces(a: &MockServer, b: &MockServer, dir: &Path) -> Service {
        service_of(vec![
            space_for("a.backlog.jp", a, dir, PermissionLayers::default()),
            space_for("b.backlog.jp", b, dir, PermissionLayers::default()),
        ])
    }

    #[tokio::test]
    async fn single_space_is_used_without_listing_projects() {
        let server = MockServer::start();
        let list = mock_projects(&server, &[]);
        let dir = tempfile::tempdir().unwrap();
        let service = service_of(vec![space_for(
            "a.backlog.jp",
            &server,
            dir.path(),
            PermissionLayers::default(),
        )]);

        let space = service.for_project(&pk("PROJ"), None).await.unwrap();
        assert_eq!(space.host(), &host("a.backlog.jp"));
        list.assert_calls(0);
    }

    #[tokio::test]
    async fn project_in_one_space_picks_that_space() {
        let (a, b) = (MockServer::start(), MockServer::start());
        let list_a = mock_projects(&a, &["OTHER"]);
        let list_b = mock_projects(&b, &["案件", "PROJ"]);
        let dir = tempfile::tempdir().unwrap();
        let service = two_spaces(&a, &b, dir.path());

        let space = service.for_project(&pk("proj"), None).await.unwrap();
        assert_eq!(space.host(), &host("b.backlog.jp"));
        list_a.assert_calls(1);
        list_b.assert_calls(1);

        service.for_project(&pk("PROJ"), None).await.unwrap();
        list_a.assert_calls(1);
        list_b.assert_calls(1);
    }

    #[tokio::test]
    async fn project_in_both_spaces_is_ambiguous_with_hosts_in_details() {
        let (a, b) = (MockServer::start(), MockServer::start());
        mock_projects(&a, &["PROJ"]);
        mock_projects(&b, &["PROJ"]);
        let dir = tempfile::tempdir().unwrap();
        let service = two_spaces(&a, &b, dir.path());

        let err = service.for_project(&pk("PROJ"), None).await.err().unwrap();
        assert_eq!(err.kind, ErrorKind::SpaceAmbiguous);
        assert_eq!(
            err.reason(),
            Some(&Reason::SpaceAmbiguous {
                hosts: vec!["a.backlog.jp".to_string(), "b.backlog.jp".to_string()]
            })
        );
        assert_eq!(
            err.details.as_deref(),
            Some(&json!(["a.backlog.jp", "b.backlog.jp"]))
        );
        assert!(err.message.contains("PROJ"));
    }

    #[tokio::test]
    async fn unknown_project_is_not_found_listing_searched_spaces() {
        let (a, b) = (MockServer::start(), MockServer::start());
        let list_a = mock_projects(&a, &["OTHER"]);
        let list_b = mock_projects(&b, &["ANOTHER"]);
        let dir = tempfile::tempdir().unwrap();
        let service = two_spaces(&a, &b, dir.path());

        let err = service.for_project(&pk("PROJ"), None).await.err().unwrap();
        assert_eq!(err.kind, ErrorKind::NotFound);
        assert!(err.message.contains("PROJ"));
        assert!(err.message.contains("a.backlog.jp, b.backlog.jp"));
        // 取得したばかりの一覧は取り直さない
        list_a.assert_calls(1);
        list_b.assert_calls(1);
    }

    #[tokio::test]
    async fn stale_listings_are_refreshed_when_the_project_is_missing() {
        let (a, b) = (MockServer::start(), MockServer::start());
        let mut list_a = mock_projects(&a, &["OTHER"]);
        let list_b = mock_projects(&b, &["ANOTHER"]);
        let dir = tempfile::tempdir().unwrap();
        let service = two_spaces(&a, &b, dir.path());
        service.for_project(&pk("OTHER"), None).await.unwrap();

        list_a.delete();
        let list_a = mock_projects(&a, &["OTHER", "PROJ"]);
        let space = service.for_project(&pk("PROJ"), None).await.unwrap();
        assert_eq!(space.host(), &host("a.backlog.jp"));
        list_a.assert_calls(1);
        list_b.assert_calls(2);

        let err = service.for_project(&pk("NONE"), None).await.err().unwrap();
        assert_eq!(err.kind, ErrorKind::NotFound);
        list_a.assert_calls(2);
        list_b.assert_calls(3);
    }

    #[tokio::test]
    async fn listing_failure_fails_the_discovery_keeping_the_error_kind() {
        let (a, b) = (MockServer::start(), MockServer::start());
        mock_projects(&a, &["PROJ"]);
        b.mock(|when, then| {
            when.method(GET).path("/api/v2/projects");
            then.status(401)
                .json_body(json!({"errors": [{"message": "No", "code": 11}]}));
        });
        let dir = tempfile::tempdir().unwrap();
        let service = two_spaces(&a, &b, dir.path());

        let err = service.for_project(&pk("PROJ"), None).await.err().unwrap();
        assert_eq!(err.kind, ErrorKind::AuthenticationError);
        assert_eq!(err.reason(), Some(&Reason::SpaceListFailed));
        assert!(err.message.contains("b.backlog.jp"));
    }

    #[tokio::test]
    async fn requested_space_skips_discovery() {
        let (a, b) = (MockServer::start(), MockServer::start());
        let list_a = mock_projects(&a, &["PROJ"]);
        let list_b = mock_projects(&b, &["PROJ"]);
        let dir = tempfile::tempdir().unwrap();
        let service = two_spaces(&a, &b, dir.path());

        let requested = host("https://B.backlog.jp/");
        let space = service
            .for_project(&pk("PROJ"), Some(&requested))
            .await
            .unwrap();
        assert_eq!(space.host(), &host("b.backlog.jp"));

        let unknown = host("c.backlog.jp");
        let err = service
            .for_project(&pk("PROJ"), Some(&unknown))
            .await
            .err()
            .unwrap();
        assert_eq!(err.kind, ErrorKind::SpaceNotFound);
        assert!(err.message.contains("a.backlog.jp, b.backlog.jp"));
        list_a.assert_calls(0);
        list_b.assert_calls(0);
    }

    #[tokio::test]
    async fn for_projects_lists_each_space_once() {
        let (a, b) = (MockServer::start(), MockServer::start());
        let list_a = mock_projects(&a, &["AAA"]);
        let list_b = mock_projects(&b, &["BBB"]);
        let dir = tempfile::tempdir().unwrap();
        let service = two_spaces(&a, &b, dir.path());

        let spaces = service
            .for_projects(&[pk("AAA"), pk("BBB"), pk("AAA")], None)
            .await
            .unwrap();
        let hosts: Vec<&str> = spaces.iter().map(|space| space.host().as_str()).collect();
        assert_eq!(hosts, ["a.backlog.jp", "b.backlog.jp", "a.backlog.jp"]);
        list_a.assert_calls(1);
        list_b.assert_calls(1);
    }

    #[test]
    fn for_api_needs_a_space_when_several_are_usable() {
        let (a, b) = (MockServer::start(), MockServer::start());
        let dir = tempfile::tempdir().unwrap();
        let service = two_spaces(&a, &b, dir.path());

        let err = service.for_api(None).err().unwrap();
        assert_eq!(err.kind, ErrorKind::SpaceRequired);
        assert_eq!(err.reason(), Some(&Reason::SpaceRequired));
        assert!(err.message.contains("a.backlog.jp, b.backlog.jp"));

        let requested = host("a.backlog.jp");
        let space = service.for_api(Some(&requested)).unwrap();
        assert_eq!(space.host(), &requested);
        let unknown = host("c.backlog.jp");
        let err = service.for_api(Some(&unknown)).err().unwrap();
        assert_eq!(err.kind, ErrorKind::SpaceNotFound);
    }

    #[tokio::test]
    async fn discovery_happens_before_the_permission_check() {
        let (a, b) = (MockServer::start(), MockServer::start());
        let list_a = mock_projects(&a, &["PROJ"]);
        let list_b = mock_projects(&b, &["OTHER"]);
        let issue = a.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-1");
            then.status(200).json_body(json!({}));
        });
        let dir = tempfile::tempdir().unwrap();
        let mut config = PermissionConfig::default();
        config.set_entry(&PermissionTarget::Common, BTreeSet::new());
        let deny_all = PermissionLayers {
            global: Some(Layer {
                path: "config.toml".into(),
                permissions: config,
            }),
            local: None,
            ..PermissionLayers::default()
        };
        let service = service_of(vec![
            space_for("a.backlog.jp", &a, dir.path(), deny_all),
            space_for("b.backlog.jp", &b, dir.path(), PermissionLayers::default()),
        ]);

        let space = service.for_project(&pk("PROJ"), None).await.unwrap();
        list_a.assert_calls(1);
        list_b.assert_calls(1);

        let err = space.get_issue(&ik("PROJ-1")).await.err().unwrap();
        assert_eq!(err.kind, ErrorKind::PermissionDenied);
        issue.assert_calls(0);
    }
}
