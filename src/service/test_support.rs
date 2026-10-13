use httpmock::prelude::*;
use serde_json::json;
use tokio::sync::Mutex;

use super::*;
use crate::error::BalomaError;

static ENV_MUTEX: Mutex<()> = Mutex::const_new(());

/// テスト用の課題キー(必ず妥当な形式なので unwrap してよい)。
pub(super) fn ik(s: &str) -> IssueKey {
    s.parse().unwrap()
}

pub(super) fn service_for(server: &MockServer) -> Service {
    Service::with_credentials(
        server.base_url(),
        ApiKey::new("test-key"),
        std::sync::Arc::new(|_| {}),
    )
    .unwrap()
}

/// resolver のキャッシュパスは使用時に環境変数から解決されるため、
/// テスト終了までロックを保持して環境変数の差し替えが他のテストと重ならないようにする。
/// 変数は宣言の逆順に破棄されるので、Service(Drop でキャッシュを保存する)を最後に置き、
/// 一時ディレクトリより先に破棄されるようにする
pub(super) async fn service_with_isolated_cache(
    server: &MockServer,
) -> (
    tokio::sync::MutexGuard<'static, ()>,
    tempfile::TempDir,
    Service,
) {
    let guard = ENV_MUTEX.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_CONFIG_HOME", home.path().join("config"));
        std::env::set_var("XDG_CACHE_HOME", home.path().join("cache"));
    }
    let service = service_for(server);
    (guard, home, service)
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

pub(super) fn update_input_with_summary(summary: &str) -> IssueUpdateInput {
    IssueUpdateInput {
        issue_key: ik("PROJ-99"),
        summary: Some(summary.to_string()),
        description: None,
        issue_type: None,
        status: None,
        priority: None,
        assignee: None,
        resolution: None,
        parent: None,
        start_date: None,
        due_date: None,
        fields: vec![],
        attrs: Default::default(),
        attachment_paths: vec![],
        comment: None,
        notify: vec![],
        no_mention: false,
    }
}

pub(super) fn assert_attach_add_hint(err: &BalomaError, issue_key: &str) {
    let hint = err.hint.as_deref().unwrap();
    assert!(hint.contains("再実行せず"));
    assert!(hint.contains(&format!("baloma issue attach add {issue_key} <ファイル>")));
}
