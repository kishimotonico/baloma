use std::ops::Deref;

use httpmock::prelude::*;
use serde_json::json;

use super::*;
use crate::error::{BalomaError, Reason};

/// テスト用の課題キー(必ず妥当な形式なので unwrap してよい)。
pub(super) fn ik(s: &str) -> IssueKey {
    s.parse().unwrap()
}

pub(super) fn first(count: u32) -> Limit {
    Limit::First(count.to_string().parse().unwrap())
}

/// resolver キャッシュを専用の一時ディレクトリに置く SpaceService。
/// フィールドは宣言順に破棄されるので、SpaceService(Drop でキャッシュを保存する)が先に破棄される
pub(super) struct TestService {
    service: SpaceService,
    _cache_dir: tempfile::TempDir,
}

impl Deref for TestService {
    type Target = SpaceService;

    fn deref(&self) -> &SpaceService {
        &self.service
    }
}

pub(super) fn service_for(server: &MockServer) -> TestService {
    let cache_dir = tempfile::tempdir().unwrap();
    TestService {
        service: service_with_cache_dir(server, cache_dir.path()),
        _cache_dir: cache_dir,
    }
}

/// 権限は既定(組み込みの初期値)のまま。接続先はモックサーバー(平文 http)
pub(super) fn service_with_cache_dir(server: &MockServer, cache_dir: &Path) -> SpaceService {
    let api_key = ApiKey::new("test-key");
    let client = BacklogClient::new(&crate::test_util::http_base_url(server), &api_key).unwrap();
    SpaceService::with_client(
        SpaceHost::parse_input("test.backlog.jp").unwrap(),
        client,
        &api_key,
        config::default_done_statuses(),
        PermissionLayers::default(),
        Some(cache_dir),
    )
}

/// ホスト `host` として扱う、接続先がモックサーバーのスペース
pub(super) fn space_for(
    host: &str,
    server: &MockServer,
    cache_dir: &Path,
    permissions: PermissionLayers,
) -> SpaceService {
    let api_key = ApiKey::new("test-key");
    let client = BacklogClient::new(&crate::test_util::http_base_url(server), &api_key).unwrap();
    SpaceService::with_client(
        SpaceHost::parse_input(host).unwrap(),
        client,
        &api_key,
        config::default_done_statuses(),
        permissions,
        Some(cache_dir),
    )
}

pub(super) fn service_of(spaces: Vec<SpaceService>) -> Service {
    Service {
        spaces,
        default_project: None,
    }
}

pub(super) fn projects_json(keys: &[&str]) -> serde_json::Value {
    let projects: Vec<_> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            json!({"id": i + 1, "projectKey": key, "name": format!("案件{key}"), "textFormattingRule": "markdown"})
        })
        .collect();
    json!(projects)
}

pub(super) fn issue_json(key: &str, id: u64) -> serde_json::Value {
    json!({
        "id": id,
        "projectId": 1,
        "issueKey": key,
        "summary": format!("件名{id}"),
        "description": "",
        "issueType": { "id": 1, "name": "タスク" },
        "status": { "id": 1, "projectId": 1, "name": "未対応" },
        "priority": { "id": 3, "name": "中" },
        "assignee": null,
        "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        "created": "2026-07-23T06:10:15Z",
        "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
        "updated": "2026-07-30T08:09:49Z",
    })
}

pub(super) fn write_project_mocks(server: &MockServer) {
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!({"id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": "markdown"}));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ/statuses")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            {"id": 1, "projectId": 1, "name": "未対応"},
            {"id": 2, "projectId": 1, "name": "完了"},
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ/users")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            {"id": 2, "userId": "yamada", "name": "山田太郎"},
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ/issueTypes")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            {"id": 1, "name": "タスク"},
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ/customFields")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            {
                "id": 10,
                "typeId": 5,
                "name": "環境",
                "items": [
                    {"id": 1, "name": "本番"},
                    {"id": 2, "name": "ステージング"},
                ]
            },
            {
                "id": 11,
                "typeId": 6,
                "name": "影響範囲",
                "items": [
                    {"id": 1, "name": "全体"},
                    {"id": 2, "name": "一部"},
                ]
            },
            {
                "id": 12,
                "typeId": 1,
                "name": "メモ",
                "items": [],
            },
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/priorities")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            {"id": 2, "name": "高"},
            {"id": 3, "name": "中"},
            {"id": 4, "name": "低"},
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/resolutions")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            {"id": 0, "name": "対応済み"},
            {"id": 1, "name": "対応しない"},
            {"id": 2, "name": "無効"},
            {"id": 3, "name": "重複"},
            {"id": 4, "name": "再現しない"},
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users/myself")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!({
            "id": 2, "userId": "yamada", "name": "山田太郎"
        }));
    });
}

pub(super) fn created_issue_json() -> serde_json::Value {
    json!({
        "id": 99,
        "projectId": 1,
        "issueKey": "PROJ-99",
        "summary": "新機能",
        "description": "本文",
        "issueType": { "id": 1, "name": "タスク" },
        "status": { "id": 1, "projectId": 1, "name": "未対応" },
        "priority": { "id": 3, "name": "中" },
        "assignee": { "id": 2, "userId": "yamada", "name": "山田太郎" },
        "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        "created": "2026-07-23T06:10:15Z",
        "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
        "updated": "2026-07-30T08:09:49Z",
    })
}

pub(super) fn notify_user_mocks(server: &MockServer) {
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ/users")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            {"id": 2, "userId": "yamada", "name": "山田太郎"},
            {"id": 3, "userId": "sato", "name": "佐藤 太郎"},
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users/myself")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!({"id": 2, "userId": "yamada", "name": "山田太郎"}));
    });
}

pub(super) fn comment_response(id: u64, content: &str) -> serde_json::Value {
    json!({
        "id": id,
        "content": content,
        "changeLog": [],
        "createdUser": { "id": 2, "userId": "yamada", "name": "山田太郎" },
        "created": "2026-07-29T10:15:06Z",
        "updated": "2026-07-29T10:15:06Z",
    })
}

pub(super) fn edit_input(content: Option<&str>, notify: &[&str]) -> CommentEditInput {
    CommentEditInput {
        issue_key: ik("PROJ-123"),
        comment_id: 456,
        content: content.map(String::from),
        notify: notify.iter().map(|s| s.to_string()).collect(),
        no_mention: false,
    }
}

/// PROJ-99 の更新。件名などの個別の属性は指定なし
pub(super) fn update_input(fields: IssueFields) -> IssueUpdateInput {
    IssueUpdateInput {
        issue_key: ik("PROJ-99"),
        summary: None,
        issue_type: None,
        status: None,
        priority: None,
        resolution: None,
        comment: None,
        fields,
    }
}

pub(super) fn update_input_with_summary(summary: &str) -> IssueUpdateInput {
    IssueUpdateInput {
        summary: Some(summary.to_string()),
        ..update_input(IssueFields::default())
    }
}

/// PROJ に種別「タスク」、件名「新機能」で作成する
pub(super) fn create_input(fields: IssueFields) -> IssueCreateInput {
    IssueCreateInput {
        project: "PROJ".parse().unwrap(),
        issue_type: "タスク".to_string(),
        summary: "新機能".to_string(),
        priority: None,
        fields,
    }
}

pub(super) fn assert_attach_retry_hint(err: &BalomaError, issue_key: &str) {
    let hint = err.hint.as_deref().unwrap();
    assert!(hint.contains("再実行せず"));
    assert!(hint.contains(&format!("課題 {issue_key} に添付し直してください")));
    assert!(matches!(
        err.reason(),
        Some(Reason::AttachmentNotRegistered { issue_key: key, .. }) if key == issue_key
    ));
}
