use crate::common::{self, TestHome, baloma};
use httpmock::prelude::*;
use serde_json::json;

fn issue_json(
    key: &str,
    summary: &str,
    status: &str,
    assignee: Option<(&str, &str)>,
) -> serde_json::Value {
    let assignee_value = match assignee {
        Some((user_id, name)) => json!({
            "id": 2,
            "userId": user_id,
            "name": name,
        }),
        None => json!(null),
    };

    json!({
        "id": 1,
        "projectId": 1,
        "issueKey": key,
        "summary": summary,
        "description": "",
        "issueType": { "id": 1, "name": "タスク" },
        "status": { "id": 1, "projectId": 1, "name": status },
        "priority": { "id": 3, "name": "中" },
        "assignee": assignee_value,
        "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        "created": "2026-07-23T06:10:15Z",
        "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
        "updated": "2026-07-30T08:09:49Z",
    })
}

fn comment_json(id: u64, content: &str) -> serde_json::Value {
    json!({
        "id": id,
        "content": content,
        "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
        "created": "2026-07-29T10:15:06Z",
        "updated": "2026-07-29T10:15:06Z",
    })
}

fn project_mocks(server: &MockServer) {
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
            {"id": 2, "projectId": 1, "name": "処理中"},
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
        then.status(200).json_body(json!([]));
    });
}

#[test]
fn issue_list_outputs_api_shaped_json_on_one_line() {
    let home = TestHome::new("issue_list_outputs_api_shaped_json_on_one_line");
    let server = common::start_mock_server();
    project_mocks(&server);

    let issues_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("count", "21")
            .query_param("offset", "0");
        then.status(200).json_body(json!([issue_json(
            "PROJ-1",
            "件名1",
            "未対応",
            Some(("yamada", "山田太郎"))
        ),]));
    });

    let run = |extra: &[&str]| {
        baloma(&home)
            .args(["issue", "list", "--project", "PROJ"])
            .args(extra)
            .env("BALOMA_SPACE_URL", server.base_url())
            .env("BALOMA_API_KEY", "test-key")
            .output()
            .unwrap()
    };
    let output = run(&[]);

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim_end().lines().count(), 1, "stdout: {stdout}");
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let item = &parsed["data"][0];
    assert_eq!(item["issueKey"], "PROJ-1");
    assert!(item.get("key").is_none());
    assert_eq!(item["status"], json!({"id": 1, "name": "未対応"}));
    assert_eq!(item["issueType"], json!({"id": 1, "name": "タスク"}));
    assert_eq!(item["priority"], json!({"id": 3, "name": "中"}));
    assert_eq!(
        item["assignee"],
        json!({"id": 2, "userId": "yamada", "uniqueId": null, "name": "山田太郎"})
    );
    assert_eq!(item["parentIssueKey"], json!(null));
    assert!(item["url"].as_str().unwrap().ends_with("/view/PROJ-1"));
    assert!(output.stderr.is_empty());

    // --json を付けても出力は変わらない
    let with_flag = run(&["--json"]);
    assert_eq!(with_flag.stdout, output.stdout);
    issues_mock.assert_calls(2);
}

#[test]
fn issue_list_include_done_only_fetches_project_metadata() {
    let home = TestHome::new("issue_list_include_done_only_fetches_project_metadata");
    let server = common::start_mock_server();

    let project_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!({"id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": "markdown"}));
    });
    let issues_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("count", "21")
            .query_param("offset", "0");
        then.status(200).json_body(json!([issue_json(
            "PROJ-1",
            "完了を含む課題",
            "完了",
            None
        )]));
    });

    let output = baloma(&home)
        .args(["issue", "list", "--project", "PROJ", "--include-done"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    project_mock.assert_calls(1);
    issues_mock.assert_calls(1);
}

#[test]
fn issue_list_has_more_json() {
    let home = TestHome::new("issue_list_has_more_json");
    let server = common::start_mock_server();
    project_mocks(&server);

    let issues: Vec<_> = (1..=21_u64)
        .map(|i| issue_json(&format!("PROJ-{i}"), &format!("件名{i}"), "未対応", None))
        .collect();

    let issues_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("count", "21")
            .query_param("offset", "0");
        then.status(200).json_body(json!(issues));
    });

    let output = baloma(&home)
        .args(["issue", "list", "--project", "PROJ", "--json"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["meta"]["count"], 20);
    assert_eq!(parsed["meta"]["hasMore"], true);
    assert_eq!(parsed["data"].as_array().unwrap().len(), 20);

    issues_mock.assert();
}

#[test]
fn issue_list_with_status_and_assignee_filters() {
    let home = TestHome::new("issue_list_with_status_and_assignee_filters");
    let server = common::start_mock_server();
    project_mocks(&server);

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users/myself")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!({
            "id": 2, "userId": "yamada", "name": "山田太郎"
        }));
    });

    let issues_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("statusId[]", "1")
            .query_param("assigneeId[]", "2")
            .query_param("count", "21")
            .query_param("offset", "0");
        then.status(200).json_body(json!([]));
    });

    let output = baloma(&home)
        .args([
            "issue",
            "list",
            "--project",
            "PROJ",
            "--status",
            "未対応",
            "--assignee",
            "@me",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    issues_mock.assert();
}

#[test]
fn issue_list_all_paginates() {
    let home = TestHome::new("issue_list_all_paginates");
    let server = common::start_mock_server();
    project_mocks(&server);

    let page1: Vec<_> = (1..=100_u64)
        .map(|i| issue_json(&format!("PROJ-{i}"), &format!("件名{i}"), "未対応", None))
        .collect();
    let page2: Vec<_> = (101..=137_u64)
        .map(|i| issue_json(&format!("PROJ-{i}"), &format!("件名{i}"), "未対応", None))
        .collect();

    let page1_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("count", "100")
            .query_param("offset", "0");
        then.status(200).json_body(json!(page1));
    });

    let page2_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("count", "100")
            .query_param("offset", "100");
        then.status(200).json_body(json!(page2));
    });

    let output = baloma(&home)
        .args(["issue", "list", "--project", "PROJ", "--all", "--json"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["meta"]["count"], 137);
    assert_eq!(parsed["meta"]["hasMore"], false);
    assert_eq!(parsed["data"].as_array().unwrap().len(), 137);

    page1_mock.assert();
    page2_mock.assert();
}

#[test]
fn issue_list_count_100_probes_next_page_and_reports_more() {
    let home = TestHome::new("issue_list_count_100_probes_next_page_and_reports_more");
    let server = common::start_mock_server();
    project_mocks(&server);

    let issues: Vec<_> = (1..=100_u64)
        .map(|i| issue_json(&format!("PROJ-{i}"), &format!("件名{i}"), "未対応", None))
        .collect();
    let mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("count", "100")
            .query_param("offset", "0");
        then.status(200).json_body(json!(issues));
    });
    let probe = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("count", "1")
            .query_param("offset", "100");
        then.status(200)
            .json_body(json!([issue_json("PROJ-101", "件名101", "未対応", None,)]));
    });

    let output = baloma(&home)
        .args([
            "issue",
            "list",
            "--project",
            "PROJ",
            "--count",
            "100",
            "--json",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["meta"]["count"], 100);
    assert_eq!(parsed["meta"]["hasMore"], true);
    assert_eq!(parsed["data"].as_array().unwrap().len(), 100);
    mock.assert();
    probe.assert();
}

#[test]
fn issue_list_count_100_reports_no_more_at_exact_boundary() {
    let home = TestHome::new("issue_list_count_100_reports_no_more_at_exact_boundary");
    let server = common::start_mock_server();
    project_mocks(&server);

    let issues: Vec<_> = (1..=100_u64)
        .map(|i| issue_json(&format!("PROJ-{i}"), &format!("件名{i}"), "未対応", None))
        .collect();
    let mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("count", "100")
            .query_param("offset", "0");
        then.status(200).json_body(json!(issues));
    });
    let probe = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("projectId[]", "1")
            .query_param("count", "1")
            .query_param("offset", "100");
        then.status(200).json_body(json!([]));
    });

    let output = baloma(&home)
        .args([
            "issue",
            "list",
            "--project",
            "PROJ",
            "--count",
            "100",
            "--json",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["meta"]["count"], 100);
    assert_eq!(parsed["meta"]["hasMore"], false);
    assert_eq!(parsed["data"].as_array().unwrap().len(), 100);
    mock.assert();
    probe.assert();
}

#[test]
fn issue_view_shows_parent_issue_key() {
    let home = TestHome::new("issue_view_shows_parent_issue_key");
    let server = common::start_mock_server();

    let mut child = issue_json("PROJ-101", "子課題", "未対応", None);
    child["id"] = json!(101);
    child["parentIssueId"] = json!(100);
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/issues/PROJ-101");
        then.status(200).json_body(child);
    });
    let mut parent = issue_json("PROJ-100", "親課題", "未対応", None);
    parent["id"] = json!(100);
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/issues/100");
        then.status(200).json_body(parent);
    });

    let output = baloma(&home)
        .args(["issue", "view", "PROJ-101"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();
    assert!(output.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).unwrap();
    assert_eq!(parsed["data"]["parentIssueKey"], "PROJ-100");
    assert!(parsed["data"].get("parent").is_none());
    assert_eq!(parsed["data"]["parentIssueId"], 100);
}

#[test]
fn issue_list_parent_with_other_project_is_invalid_request() {
    let home = TestHome::new("issue_list_parent_with_other_project_is_invalid_request");
    let server = common::start_mock_server();

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "list",
            "--project",
            "OTHER",
            "--parent",
            "PROJ-100",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!output.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stderr).trim()).unwrap();
    assert_eq!(parsed["error"]["code"], "invalid_request");
    assert!(
        parsed["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("--project")
    );
}

#[test]
fn issue_view_outputs_api_shaped_json() {
    let home = TestHome::new("issue_view_outputs_api_shaped_json");
    let server = common::start_mock_server();

    let issue_body = json!({
        "id": 1,
        "projectId": 1,
        "issueKey": "PROJ-123",
        "summary": "ログイン画面のエラー",
        "description": "本番環境でログイン時に 500 エラーが発生する。",
        "issueType": { "id": 1, "name": "バグ" },
        "status": { "id": 2, "projectId": 1, "name": "処理中" },
        "priority": { "id": 2, "name": "高" },
        "assignee": { "id": 2, "userId": "yamada", "name": "山田太郎" },
        "dueDate": "2026-09-30T00:00:00Z",
        "category": [{ "id": 5, "name": "UI", "displayOrder": 0 }],
        "customFields": [
            {"id": 7, "fieldTypeId": 5, "name": "環境", "value": {"id": 3, "name": "本番", "displayOrder": 0}},
            {"id": 8, "fieldTypeId": 1, "name": "メモ", "value": "あり"},
        ],
        "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        "created": "2026-07-23T06:10:15Z",
        "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
        "updated": "2026-07-30T08:09:49Z",
        "attachments": [
            {"id": 1, "name": "画面設計.png", "size": 100},
            {"id": 2, "name": "修正案.png", "size": 200},
        ],
    });

    let view_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body.clone());
    });

    let run = |extra: &[&str]| {
        baloma(&home)
            .args(["issue", "view", "PROJ-123"])
            .args(extra)
            .env("BALOMA_SPACE_URL", server.base_url())
            .env("BALOMA_API_KEY", "test-key")
            .output()
            .unwrap()
    };
    let output = run(&[]);

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim_end().lines().count(), 1, "stdout: {stdout}");
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let data = &parsed["data"];
    assert_eq!(data["issueKey"], "PROJ-123");
    assert_eq!(data["status"], json!({"id": 2, "name": "処理中"}));
    assert_eq!(data["dueDate"], "2026-09-30T00:00:00Z");
    assert_eq!(data["category"], json!([{"id": 5, "name": "UI"}]));
    assert_eq!(
        data["customFields"],
        json!([
            {"id": 7, "name": "環境", "value": {"id": 3, "name": "本番"}},
            {"id": 8, "name": "メモ", "value": "あり"},
        ])
    );
    assert_eq!(
        data["description"],
        "本番環境でログイン時に 500 エラーが発生する。"
    );

    // --json を付けても出力は変わらない
    assert_eq!(run(&["--json"]).stdout, output.stdout);

    view_mock.assert_calls(2);
}

#[test]
fn comment_list_has_more_and_all_pagination() {
    let home = TestHome::new("comment_list_has_more_and_all_pagination");
    let server = common::start_mock_server();

    fn comment(id: u64, content: impl Into<String>) -> serde_json::Value {
        let content = content.into();
        json!({
            "id": id,
            "content": content,
            "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
            "created": "2026-07-29T10:15:06Z",
            "updated": "2026-07-29T10:15:06Z",
        })
    }

    let batch21: Vec<_> = (1..=21_u64)
        .rev()
        .map(|i| comment(67880 + i, format!("本文{i}")))
        .collect();

    let has_more_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .query_param("order", "desc")
            .query_param("count", "21");
        then.status(200).json_body(json!(batch21));
    });

    let has_more_output = baloma(&home)
        .args(["issue", "comment", "list", "PROJ-123", "--json"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(has_more_output.status.success());
    let stdout = String::from_utf8_lossy(&has_more_output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["meta"]["count"], 20);
    assert_eq!(parsed["meta"]["hasMore"], true);
    assert_eq!(parsed["data"][0]["id"], 67882);
    assert_eq!(parsed["data"][19]["id"], 67901);
    has_more_mock.assert();

    let page1: Vec<_> = (1..=100_u64)
        .map(|i| comment(i, format!("本文{i}")))
        .collect();
    let page2: Vec<_> = (101..=150_u64)
        .map(|i| comment(i, format!("本文{i}")))
        .collect();

    let page1_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .query_param("order", "asc")
            .query_param("count", "100")
            // 1ページ目は minId を付けずに要求する
            .is_false(|req| {
                req.uri()
                    .query()
                    .is_some_and(|q| q.split('&').any(|pair| pair.starts_with("minId=")))
            });
        then.status(200).json_body(json!(page1));
    });

    // 2ページ目の境界は直前ページの最終 ID をそのまま渡す(minId の下限が
    // 含む/含まないのどちらでも取りこぼさないため)
    let page2_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .query_param("order", "asc")
            .query_param("count", "100")
            .query_param("minId", "100");
        then.status(200).json_body(json!(page2));
    });

    let all_output = baloma(&home)
        .args(["issue", "comment", "list", "PROJ-123", "--all", "--json"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(all_output.status.success());
    let all_stdout = String::from_utf8_lossy(&all_output.stdout);
    let all_parsed: serde_json::Value = serde_json::from_str(all_stdout.trim()).unwrap();
    assert_eq!(all_parsed["meta"]["count"], 150);
    assert_eq!(all_parsed["meta"]["hasMore"], false);

    page1_mock.assert();
    page2_mock.assert();
}

#[test]
fn comment_list_omits_history_by_default_and_full_adds_change_log() {
    let home = TestHome::new("comment_list_omits_history_by_default_and_full_adds_change_log");
    let server = common::start_mock_server();

    let comments = json!([
        {
            "id": 2,
            "content": null,
            "changeLog": [
                {"field": "status", "originalValue": "未対応", "newValue": "処理中"},
                {"field": "description", "originalValue": "旧説明\n二行目", "newValue": "新説明"},
                {"field": "limitDate", "originalValue": null, "newValue": "2026-10-31"},
                {"field": "assigner", "originalValue": "山田太郎", "newValue": null},
                {"field": "component", "originalValue": "", "newValue": "UI"},
                {"field": "milestone", "originalValue": "M1", "newValue": ""},
            ],
            "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
            "created": "2026-07-29T10:15:06Z",
            "updated": "2026-07-29T10:15:06Z",
        },
        comment_json(1, "対応します。\n詳細は後ほど。"),
    ]);
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("order", "desc");
        then.status(200).json_body(comments);
    });

    let run = |extra: &[&str]| {
        let output = baloma(&home)
            .args(["issue", "comment", "list", "PROJ-123", "--json"])
            .args(extra)
            .env("BALOMA_SPACE_URL", server.base_url())
            .env("BALOMA_API_KEY", "test-key")
            .output()
            .unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };

    let default = run(&[]);
    assert_eq!(default["data"].as_array().unwrap().len(), 1);
    assert_eq!(default["data"][0]["changeLog"], json!(null));
    assert_eq!(default["meta"]["count"], 1);
    assert_eq!(default["meta"]["omittedCount"], 1);

    let full = run(&["--full"]);
    assert_eq!(full["data"].as_array().unwrap().len(), 2);
    assert_eq!(full["data"][0]["changeLog"], json!([]));
    assert_eq!(
        full["data"][1]["changeLog"],
        json!([
            {"field": "status", "originalValue": "未対応", "newValue": "処理中", "valuesOmitted": false},
            {"field": "description", "originalValue": null, "newValue": null, "valuesOmitted": true},
            {"field": "dueDate", "originalValue": null, "newValue": "2026-10-31", "valuesOmitted": false},
            {"field": "assignee", "originalValue": "山田太郎", "newValue": null, "valuesOmitted": false},
            {"field": "category", "originalValue": null, "newValue": "UI", "valuesOmitted": false},
            {"field": "milestone", "originalValue": "M1", "newValue": null, "valuesOmitted": false},
        ])
    );
    assert_eq!(full["meta"]["omittedCount"], 0);
}

#[test]
fn comment_list_count_100_probes_boundary_and_reports_more() {
    let home = TestHome::new("comment_list_count_100_probes_boundary_and_reports_more");
    let server = common::start_mock_server();

    let comments: Vec<_> = (1..=100_u64)
        .rev()
        .map(|i| comment_json(i, &format!("本文{i}")))
        .collect();
    let mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .query_param("order", "desc")
            .query_param("count", "100");
        then.status(200).json_body(json!(comments));
    });
    let probe = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .query_param("order", "desc")
            .query_param("count", "1")
            .query_param("maxId", "1");
        then.status(200)
            .json_body(json!([comment_json(0, "本文0")]));
    });

    let output = baloma(&home)
        .args([
            "issue", "comment", "list", "PROJ-123", "--count", "100", "--json",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["meta"]["count"], 100);
    assert_eq!(parsed["meta"]["hasMore"], true);
    assert_eq!(parsed["data"].as_array().unwrap().len(), 100);
    mock.assert();
    probe.assert();
}

#[test]
fn comment_list_count_100_reports_no_more_at_exact_boundary() {
    let home = TestHome::new("comment_list_count_100_reports_no_more_at_exact_boundary");
    let server = common::start_mock_server();

    let comments: Vec<_> = (1..=100_u64)
        .rev()
        .map(|i| comment_json(i, &format!("本文{i}")))
        .collect();
    let mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .query_param("order", "desc")
            .query_param("count", "100");
        then.status(200).json_body(json!(comments));
    });
    let probe = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .query_param("order", "desc")
            .query_param("count", "1")
            .query_param("maxId", "1");
        then.status(200).json_body(json!([]));
    });

    let output = baloma(&home)
        .args([
            "issue", "comment", "list", "PROJ-123", "--count", "100", "--json",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["meta"]["count"], 100);
    assert_eq!(parsed["meta"]["hasMore"], false);
    assert_eq!(parsed["data"].as_array().unwrap().len(), 100);
    mock.assert();
    probe.assert();
}

#[test]
fn project_required_when_no_default() {
    let home = TestHome::new("project_required_when_no_default");
    let server = common::start_mock_server();

    let output = baloma(&home)
        .args(["issue", "list"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("プロジェクトが指定されていません"));
    assert!(stderr.contains("--project を指定するか"));
}

#[test]
fn issue_view_not_found_shows_contextual_message() {
    let home = TestHome::new("issue_view_not_found");
    let server = common::start_mock_server();

    let view_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-999")
            .query_param("apiKey", "test-key");
        then.status(404).json_body(json!({
            "errors": [{"message": "No issue.", "code": 6, "moreInfo": ""}]
        }));
    });

    let output = baloma(&home)
        .args(["issue", "view", "PROJ-999"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(4));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let parsed: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    let error = &parsed["error"];
    assert_eq!(error["code"], "not_found");
    assert_eq!(
        error["message"],
        format!("課題が見つかりません: {} の PROJ-999", server.address())
    );
    assert_eq!(
        error["hint"],
        "課題キーを確認するか、baloma issue list で一覧を確認してください"
    );
    assert_eq!(error["errors"][0]["message"], "No issue.");
    view_mock.assert();
}

fn attachment_json(id: u64, name: &str, size: u64, created: &str) -> serde_json::Value {
    json!({
        "id": id,
        "name": name,
        "size": size,
        "created": created,
        "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
    })
}

#[test]
fn attach_list_json_format() {
    let home = TestHome::new("attach_list_json_format");
    let server = common::start_mock_server();

    let list_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            attachment_json(12345, "design.png", 1024, "2014-10-28T09:24:43Z"),
            attachment_json(12346, "memo.txt", 256, "2014-10-29T10:00:00Z"),
        ]));
    });

    let output = baloma(&home)
        .args(["issue", "attach", "list", "PROJ-123", "--json"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["meta"]["count"], 2);
    let data = parsed["data"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    assert_eq!(data[0]["id"], 12345);
    assert_eq!(data[0]["name"], "design.png");
    assert_eq!(data[0]["size"], 1024);
    assert_eq!(data[0]["created"], "2014-10-28T09:24:43Z");
    list_mock.assert();
}

#[test]
fn attach_download_japanese_filename() {
    let home = TestHome::new("attach_download_japanese");
    let server = common::start_mock_server();
    let output_dir = home.path().join("downloads");
    std::fs::create_dir_all(&output_dir).unwrap();

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([attachment_json(
            12345,
            "画面設計.txt",
            13,
            "2014-10-28T09:24:43Z"
        ),]));
    });

    let download_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12345")
            .query_param("apiKey", "test-key");
        then.status(200).body("日本語ファイル本文");
    });

    let output = baloma(&home)
        .args([
            "issue",
            "attach",
            "download",
            "PROJ-123",
            "--id",
            "12345",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let saved = output_dir.join("画面設計.txt");
    assert!(saved.exists(), "expected saved file at {}", saved.display());
    assert_eq!(
        std::fs::read_to_string(&saved).unwrap(),
        "日本語ファイル本文"
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("画面設計.txt"));
    download_mock.assert();
}

#[test]
fn attach_download_name_ambiguous_error() {
    let home = TestHome::new("attach_download_name_ambiguous");
    let server = common::start_mock_server();

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            attachment_json(100, "design.png", 100, "2014-10-28T09:24:43Z"),
            attachment_json(200, "design.png", 200, "2014-10-29T10:00:00Z"),
        ]));
    });

    let output = baloma(&home)
        .args([
            "issue",
            "attach",
            "download",
            "PROJ-123",
            "--name",
            "design.png",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(4));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("添付ファイルが複数一致しました: design.png"));
    assert!(stderr.contains("該当する ID: 100, 200"));
}

#[test]
fn attach_download_rejects_existing_file() {
    let home = TestHome::new("attach_download_rejects_existing");
    let server = common::start_mock_server();
    let output_dir = home.path().join("downloads");
    std::fs::create_dir_all(&output_dir).unwrap();
    std::fs::write(output_dir.join("design.png"), b"existing").unwrap();

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([attachment_json(
            12345,
            "design.png",
            13,
            "2014-10-28T09:24:43Z"
        ),]));
    });

    let download_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12345")
            .query_param("apiKey", "test-key");
        then.status(200).body("new content");
    });

    let output = baloma(&home)
        .args([
            "issue",
            "attach",
            "download",
            "PROJ-123",
            "--id",
            "12345",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("ファイルが既に存在します"));
    assert!(stderr.contains("-o で別のディレクトリを指定"));
    assert_eq!(
        std::fs::read_to_string(output_dir.join("design.png")).unwrap(),
        "existing"
    );
    download_mock.assert_calls(0);
}

#[test]
fn attach_download_cleans_up_after_interrupted_download_and_can_retry() {
    let home = TestHome::new("attach_download_interrupted");
    let server = common::start_mock_server();
    let output_dir = home.path().join("downloads");
    std::fs::create_dir_all(&output_dir).unwrap();

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([attachment_json(
            12345,
            "design.png",
            13,
            "2014-10-28T09:24:43Z"
        ),]));
    });

    // Content-Length と実際のボディを意図的に不一致にして、ストリーム途中の
    // 切断を再現する。httpmock はレスポンス送信後に接続を閉じるため、reqwest
    // は本文を読み切れずエラーになる。
    let mut interrupted_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12345")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header("content-length", "100")
            .body("partial");
    });

    let first = baloma(&home)
        .args([
            "issue",
            "attach",
            "download",
            "PROJ-123",
            "--id",
            "12345",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!first.status.success());
    assert!(!output_dir.join("design.png").exists());
    assert_eq!(std::fs::read_dir(&output_dir).unwrap().count(), 0);
    interrupted_mock.assert();
    interrupted_mock.delete();

    let retry_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12345")
            .query_param("apiKey", "test-key");
        then.status(200).body("complete content");
    });

    let second = baloma(&home)
        .args([
            "issue",
            "attach",
            "download",
            "PROJ-123",
            "--id",
            "12345",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        second.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(output_dir.join("design.png")).unwrap(),
        "complete content"
    );
    retry_mock.assert();
}

fn write_project_mocks(server: &MockServer) {
    project_mocks(server);
    // issue update は書き込みの前に現在の課題を取得する
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-99")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(created_issue_response());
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
            .path("/api/v2/projects/PROJ/customFields")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });
}

/// 課題の更新で Backlog が作るコメント。`created` は created_issue_response の `updated`
fn change_comment(
    id: u64,
    content: Option<&str>,
    change_log: serde_json::Value,
) -> serde_json::Value {
    json!({
        "id": id,
        "content": content,
        "changeLog": change_log,
        "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        "created": "2026-07-30T08:09:49Z",
        "updated": "2026-07-30T08:09:49Z",
    })
}

fn mock_recent_comments(server: &MockServer, comments: serde_json::Value) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-99/comments")
            .query_param("apiKey", "test-key")
            .query_param("order", "desc");
        then.status(200).json_body(comments);
    })
}

fn created_issue_response() -> serde_json::Value {
    json!({
        "id": 99,
        "projectId": 1,
        "issueKey": "PROJ-99",
        "summary": "新機能の実装",
        "description": "本文",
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

#[test]
fn issue_create_outputs_json_with_or_without_flag() {
    let home = TestHome::new("issue_create_outputs_json_with_or_without_flag");
    let server = common::start_mock_server();
    write_project_mocks(&server);

    let create_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("summary", "新機能の実装")
            .form_urlencoded_tuple("issueTypeId", "1")
            .form_urlencoded_tuple("priorityId", "3");
        then.status(200).json_body(created_issue_response());
    });

    let output = baloma(&home)
        .args([
            "issue",
            "create",
            "--project",
            "PROJ",
            "--type",
            "タスク",
            "--summary",
            "新機能の実装",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim_end().lines().count(), 1, "stdout: {stdout}");
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["data"]["issueKey"], "PROJ-99");
    assert_eq!(parsed["data"]["status"], json!({"id": 1, "name": "未対応"}));
    assert_eq!(parsed["data"]["parentIssueKey"], json!(null));

    // --json を付けても出力は変わらない
    let json_output = baloma(&home)
        .args([
            "issue",
            "create",
            "--project",
            "PROJ",
            "--type",
            "タスク",
            "--summary",
            "新機能の実装",
            "--json",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(json_output.status.success());
    assert_eq!(json_output.stdout, output.stdout);
    create_mock.assert_calls(2);
}

#[test]
fn issue_update_outputs_json_with_or_without_flag() {
    let home = TestHome::new("issue_update_outputs_json_with_or_without_flag");
    let server = common::start_mock_server();
    write_project_mocks(&server);

    let mut updated = created_issue_response();
    updated["summary"] = json!("修正版タイトル");
    updated["status"] = json!({"id": 2, "projectId": 1, "name": "処理中"});

    let update_mock = server.mock(|when, then| {
        when.method(PATCH)
            .path("/api/v2/issues/PROJ-99")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("summary", "修正版タイトル")
            .form_urlencoded_tuple("statusId", "2");
        then.status(200).json_body(updated);
    });
    mock_recent_comments(
        &server,
        json!([change_comment(
            700,
            None,
            json!([
                {"field": "summary", "originalValue": "新機能の実装", "newValue": "修正版タイトル"},
                {"field": "status", "originalValue": "未対応", "newValue": "処理中"},
                {"field": "assigner", "originalValue": "", "newValue": "山田太郎"},
            ])
        )]),
    );

    let output = baloma(&home)
        .args([
            "issue",
            "update",
            "PROJ-99",
            "--summary",
            "修正版タイトル",
            "--status",
            "処理中",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).unwrap();
    assert_eq!(parsed["data"]["issueKey"], "PROJ-99");
    assert_eq!(parsed["data"]["summary"], "修正版タイトル");
    assert_eq!(parsed["data"]["status"], json!({"id": 2, "name": "処理中"}));
    assert_eq!(
        parsed["data"]["changes"],
        json!([
            {"field": "summary", "originalValue": "新機能の実装", "newValue": "修正版タイトル", "valuesOmitted": false},
            {"field": "status", "originalValue": "未対応", "newValue": "処理中", "valuesOmitted": false},
            {"field": "assignee", "originalValue": null, "newValue": "山田太郎", "valuesOmitted": false},
        ])
    );
    assert_eq!(parsed["data"]["comment"], json!(null));
    assert_eq!(parsed["data"]["attachments"], json!([]));

    // --json を付けても出力は変わらない
    let json_output = baloma(&home)
        .args([
            "issue",
            "update",
            "PROJ-99",
            "--summary",
            "修正版タイトル",
            "--status",
            "処理中",
            "--json",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(json_output.status.success());
    assert_eq!(json_output.stdout, output.stdout);
    update_mock.assert_calls(2);
}

#[test]
fn issue_update_without_changes_errors() {
    let home = TestHome::new("issue_update_without_changes_errors");
    let server = common::start_mock_server();

    let output = baloma(&home)
        .args(["issue", "update", "PROJ-99"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("変更する属性が指定されていません"));
    assert!(stderr.contains("--summary、--status、--field など"));
}

#[test]
fn issue_create_sends_parent_and_dates() {
    let home = TestHome::new("issue_create_sends_parent_and_dates");
    let server = common::start_mock_server();
    write_project_mocks(&server);

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-100")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!({
            "id": 100,
            "projectId": 1,
            "issueKey": "PROJ-100",
            "summary": "親課題",
            "description": "",
            "issueType": { "id": 1, "name": "タスク" },
            "status": { "id": 1, "projectId": 1, "name": "未対応" },
            "priority": { "id": 3, "name": "中" },
            "assignee": null,
            "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
            "created": "2026-07-23T06:10:15Z",
            "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
            "updated": "2026-07-30T08:09:49Z",
        }));
    });

    let create_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("parentIssueId", "100")
            .form_urlencoded_tuple("startDate", "2026-08-01")
            .form_urlencoded_tuple("dueDate", "2026-09-30");
        let mut created = created_issue_response();
        created["parentIssueId"] = json!(100);
        created["startDate"] = json!("2026-08-01T00:00:00Z");
        created["dueDate"] = json!("2026-09-30T00:00:00Z");
        then.status(200).json_body(created);
    });

    let output = baloma(&home)
        .args([
            "issue",
            "create",
            "--project",
            "PROJ",
            "--type",
            "タスク",
            "--summary",
            "新機能の実装",
            "--parent",
            "PROJ-100",
            "--start-date",
            "2026-08-01",
            "--due-date",
            "2026-09-30",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    create_mock.assert();
}

#[test]
fn issue_create_rejects_invalid_due_date() {
    let home = TestHome::new("issue_create_rejects_invalid_due_date");
    let server = common::start_mock_server();
    write_project_mocks(&server);

    let output = baloma(&home)
        .args([
            "issue",
            "create",
            "--project",
            "PROJ",
            "--type",
            "タスク",
            "--summary",
            "新機能の実装",
            "--due-date",
            "2026-9-30",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--due-date"));
    assert!(stderr.contains("日付の書式が不正です: 2026-9-30"));
}

#[test]
fn issue_update_sends_resolution_parent_and_clears_due_date() {
    let home = TestHome::new("issue_update_sends_resolution_parent_and_clears_due_date");
    let server = common::start_mock_server();
    write_project_mocks(&server);

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-100")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!({
            "id": 100,
            "projectId": 1,
            "issueKey": "PROJ-100",
            "summary": "親課題",
            "description": "",
            "issueType": { "id": 1, "name": "タスク" },
            "status": { "id": 1, "projectId": 1, "name": "未対応" },
            "priority": { "id": 3, "name": "中" },
            "assignee": null,
            "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
            "created": "2026-07-23T06:10:15Z",
            "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
            "updated": "2026-07-30T08:09:49Z",
        }));
    });

    let update_mock = server.mock(|when, then| {
        when.method(PATCH)
            .path("/api/v2/issues/PROJ-99")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("resolutionId", "0")
            .form_urlencoded_tuple("parentIssueId", "100")
            .form_urlencoded_tuple("dueDate", "");
        let mut updated = created_issue_response();
        updated["resolution"] = json!({"id": 0, "name": "対応済み"});
        updated["parentIssueId"] = json!(100);
        then.status(200).json_body(updated);
    });
    mock_recent_comments(&server, json!([change_comment(5, None, json!([]))]));

    let output = baloma(&home)
        .args([
            "issue",
            "update",
            "PROJ-99",
            "--resolution",
            "対応済み",
            "--parent",
            "PROJ-100",
            "--due-date",
            "",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    update_mock.assert();
}

#[test]
fn issue_update_resolution_not_found_lists_candidates() {
    let home = TestHome::new("issue_update_resolution_not_found_lists_candidates");
    let server = common::start_mock_server();
    write_project_mocks(&server);

    let output = baloma(&home)
        .args(["issue", "update", "PROJ-99", "--resolution", "不明"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(4));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("完了理由が見つかりません: 不明"));
    assert!(stderr.contains("完了理由: 対応済み, 対応しない, 無効, 重複, 再現しない"));
}

#[test]
fn issue_comment_add_outputs_json_with_or_without_flag() {
    let home = TestHome::new("issue_comment_add_outputs_json_with_or_without_flag");
    let server = common::start_mock_server();

    let comment_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("content", "対応しました");
        then.status(200).json_body(json!({
            "id": 67890,
            "content": "対応しました",
            "changeLog": [],
            "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
            "created": "2026-07-29T10:15:06Z",
            "updated": "2026-07-29T10:15:06Z",
        }));
    });

    let text_output = baloma(&home)
        .args([
            "issue",
            "comment",
            "add",
            "PROJ-123",
            "--body",
            "対応しました",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(text_output.status.success());
    let stdout = String::from_utf8_lossy(&text_output.stdout);
    assert_eq!(stdout.trim_end().lines().count(), 1, "stdout: {stdout}");
    let plain: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(plain["data"]["id"], 67890);

    // --json を付けても出力は変わらない
    let json_output = baloma(&home)
        .args([
            "issue",
            "comment",
            "add",
            "PROJ-123",
            "--body",
            "対応しました",
            "--json",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(json_output.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&json_output.stdout).trim()).unwrap();
    assert_eq!(parsed["data"]["id"], 67890);
    assert!(
        parsed["data"]["permalink"]
            .as_str()
            .unwrap()
            .contains("#comment-67890")
    );
    assert_eq!(parsed["data"]["attachments"], json!([]));
    assert_eq!(json_output.stdout, text_output.stdout);
    comment_mock.assert_calls(2);
}

#[test]
fn issue_comment_edit_outputs_json_with_or_without_flag() {
    let home = TestHome::new("issue_comment_edit_outputs_json_with_or_without_flag");
    let server = common::start_mock_server();

    let patch_mock = server.mock(|when, then| {
        when.method(PATCH)
            .path("/api/v2/issues/PROJ-123/comments/456")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("content", "修正しました");
        then.status(200)
            .json_body(comment_json(456, "修正しました"));
    });

    let text_output = baloma(&home)
        .args([
            "issue",
            "comment",
            "edit",
            "PROJ-123",
            "456",
            "--body",
            "修正しました",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();
    assert!(text_output.status.success());
    let stdout = String::from_utf8_lossy(&text_output.stdout);
    assert!(stdout.contains("/view/PROJ-123#comment-456"));
    assert_eq!(stdout.trim_end().lines().count(), 1, "stdout: {stdout}");

    let json_output = baloma(&home)
        .args([
            "issue",
            "comment",
            "edit",
            "PROJ-123",
            "456",
            "--body",
            "修正しました",
            "--json",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();
    assert!(json_output.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&json_output.stdout).trim()).unwrap();
    assert_eq!(parsed["data"]["id"], 456);
    assert_eq!(parsed["data"]["attachments"], json!([]));
    assert_eq!(json_output.stdout, text_output.stdout);
    patch_mock.assert_calls(2);
}

#[test]
fn issue_comment_mention_warnings_go_to_stderr_only() {
    let home = TestHome::new("issue_comment_mention_warnings");
    let server = common::start_mock_server();

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!({
            "id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": "markdown"
        }));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ/users")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            {"id": 3, "userId": "sato", "name": "佐藤 太郎"},
            {"id": 4, "userId": "sato2", "name": "佐藤 太郎"},
            {"id": 5, "userId": "suzuki", "name": "鈴木 一郎"},
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/PROJ/teams")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });
    let post_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("content", "<@U5> さん、@佐藤太郎 と @田中 へ");
        then.status(200)
            .json_body(comment_json(1, "@鈴木 一郎 さん、@佐藤太郎 と @田中 へ"));
    });

    for json_flag in [false, true] {
        let mut args = vec![
            "issue",
            "comment",
            "add",
            "PROJ-123",
            "--body",
            "@鈴木 一郎 さん、@佐藤太郎 と @田中 へ",
        ];
        if json_flag {
            args.push("--json");
        }
        let output = baloma(&home)
            .args(&args)
            .env("BALOMA_SPACE_URL", server.base_url())
            .env("BALOMA_API_KEY", "test-key")
            .output()
            .unwrap();
        assert!(output.status.success());

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(
                "警告: @佐藤太郎 は複数のメンバーに一致するため、文字列のまま送りました(候補: sato, sato2)"
            ),
            "{stderr}"
        );
        assert!(
            stderr.contains("警告: @田中 に一致するメンバーがいないため、文字列のまま送りました"),
            "{stderr}"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("警告"), "{stdout}");
        if json_flag {
            serde_json::from_str::<serde_json::Value>(stdout.trim()).unwrap();
        }
    }
    post_mock.assert_calls(2);
}

#[test]
fn issue_comment_add_no_mention_sends_text_as_is() {
    let home = TestHome::new("issue_comment_add_no_mention");
    let server = common::start_mock_server();

    let post_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("content", "連絡先は @support です");
        then.status(200)
            .json_body(comment_json(1, "連絡先は @support です"));
    });

    let output = baloma(&home)
        .args([
            "issue",
            "comment",
            "add",
            "PROJ-123",
            "--body",
            "連絡先は @support です",
            "--no-mention",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    post_mock.assert();
}

#[test]
fn issue_comment_edit_without_body_or_notify_is_usage_error() {
    let home = TestHome::new("issue_comment_edit_without_body_or_notify");
    let server = common::start_mock_server();

    let output = baloma(&home)
        .args(["issue", "comment", "edit", "PROJ-123", "456"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--body"));
}

#[test]
fn issue_attach_add_outputs_json_with_or_without_flag() {
    let home = TestHome::new("issue_attach_add_outputs_json_with_or_without_flag");
    let server = common::start_mock_server();
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("screenshot.png");
    std::fs::write(&file_path, b"png-data").unwrap();

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/space/attachment")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!({"id": 999, "name": "screenshot.png", "size": 8}));
    });

    let mut updated_issue = issue_json("PROJ-123", "件名", "未対応", None);
    updated_issue["id"] = json!(123);
    updated_issue["attachments"] = json!([
        {"id": 500, "name": "screenshot.png", "size": 8},
    ]);

    let update_mock = server.mock(|when, then| {
        when.method(PATCH)
            .path("/api/v2/issues/PROJ-123")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("attachmentId[]", "999");
        then.status(200).json_body(updated_issue);
    });

    let text_output = baloma(&home)
        .args([
            "issue",
            "attach",
            "add",
            "PROJ-123",
            file_path.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        text_output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&text_output.stderr)
    );
    let plain: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&text_output.stdout).trim()).unwrap();
    assert_eq!(
        plain["data"],
        json!([{"id": 500, "name": "screenshot.png"}])
    );

    let json_output = baloma(&home)
        .args([
            "issue",
            "attach",
            "add",
            "PROJ-123",
            file_path.to_str().unwrap(),
            "--json",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(json_output.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&json_output.stdout).trim()).unwrap();
    assert_eq!(parsed["data"][0]["id"], 500);
    assert_eq!(parsed["data"][0]["name"], "screenshot.png");
    assert_eq!(json_output.stdout, text_output.stdout);
    update_mock.assert_calls(2);
}

#[test]
fn issue_view_rejects_invalid_issue_key_without_sending_request() {
    // 課題キーは clap の value_parser で検証するため、`../...` のような不正な
    // 入力は HTTP リクエストを送らずに失敗するべき(別エンドポイントへ到達しない)
    let home = TestHome::new("issue_view_rejects_invalid_issue_key");
    let server = common::start_mock_server();

    let catch_all_mock = server.mock(|when, then| {
        when.method(GET);
        then.status(200).body("{}");
    });

    let output = baloma(&home)
        .args(["issue", "view", "../etc"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("課題キーの書式が不正です"));
    catch_all_mock.assert_calls(0);
}

#[test]
fn issue_update_rejects_invalid_parent_without_sending_request() {
    let home = TestHome::new("issue_update_rejects_invalid_parent");
    let server = common::start_mock_server();

    let catch_all_mock = server.mock(|when, then| {
        when.method(GET);
        then.status(200).body("{}");
    });
    let catch_all_patch_mock = server.mock(|when, then| {
        when.method(PATCH);
        then.status(200).body("{}");
    });

    let output = baloma(&home)
        .args(["issue", "update", "PROJ-1", "--parent", "../etc"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("課題キーの書式が不正です"));
    catch_all_mock.assert_calls(0);
    catch_all_patch_mock.assert_calls(0);
}

fn run_update(home: &TestHome, server: &MockServer, args: &[&str]) -> std::process::Output {
    baloma(home)
        .args(["issue", "update", "PROJ-99"])
        .args(args)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap()
}

fn stderr_json(output: &std::process::Output) -> serde_json::Value {
    serde_json::from_str(String::from_utf8_lossy(&output.stderr).trim()).unwrap()
}

fn mock_status_update(server: &MockServer) {
    let mut updated = created_issue_response();
    updated["status"] = json!({"id": 2, "projectId": 1, "name": "処理中"});
    server.mock(|when, then| {
        when.method(PATCH).path("/api/v2/issues/PROJ-99");
        then.status(200).json_body(updated);
    });
}

#[test]
fn issue_update_with_comment_returns_comment_link() {
    let home = TestHome::new("issue_update_with_comment_returns_comment_link");
    let server = common::start_mock_server();
    write_project_mocks(&server);
    mock_status_update(&server);
    mock_recent_comments(
        &server,
        json!([change_comment(
            700,
            Some("着手します"),
            json!([{"field": "status", "originalValue": "未対応", "newValue": "処理中"}])
        )]),
    );

    let output = run_update(
        &home,
        &server,
        &["--status", "処理中", "--comment", "着手します"],
    );

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).unwrap();
    assert_eq!(
        parsed["data"]["comment"],
        json!({"id": 700, "permalink": format!("{}/view/PROJ-99#comment-700", server.base_url())})
    );
    assert_eq!(parsed["data"]["changes"][0]["field"], "status");
}

#[test]
fn issue_update_uses_the_newest_change_comment_of_the_same_second() {
    let home = TestHome::new("issue_update_uses_the_newest_change_comment_of_the_same_second");
    let server = common::start_mock_server();
    write_project_mocks(&server);
    mock_status_update(&server);
    mock_recent_comments(
        &server,
        json!([
            change_comment(
                701,
                None,
                json!([{"field": "status", "originalValue": "未対応", "newValue": "処理中"}])
            ),
            change_comment(
                700,
                None,
                json!([{"field": "status", "originalValue": "処理中", "newValue": "未対応"}])
            ),
        ]),
    );

    let output = run_update(&home, &server, &["--status", "処理中"]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).unwrap();
    assert_eq!(parsed["data"]["changes"][0]["newValue"], "処理中");
    assert_eq!(parsed["data"]["changes"][0]["originalValue"], "未対応");
}

#[test]
fn issue_update_is_already_written_when_no_comment_matches_the_update() {
    let home = TestHome::new("issue_update_is_already_written_when_no_comment_matches");
    let server = common::start_mock_server();
    write_project_mocks(&server);
    mock_status_update(&server);
    mock_recent_comments(&server, json!([]));

    let output = run_update(&home, &server, &["--status", "処理中"]);

    assert_eq!(output.status.code(), Some(8));
    assert!(output.stdout.is_empty());
    let error = &stderr_json(&output)["error"];
    assert_eq!(error["code"], "already_written");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("更新時刻が一致するコメントがありません"),
        "{error}"
    );
    assert!(
        error["hint"]
            .as_str()
            .unwrap()
            .starts_with("同じコマンドは再実行しないでください")
    );
    let details = &error["details"];
    assert_eq!(details["issueKey"], "PROJ-99");
    assert_eq!(details["status"], json!({"id": 2, "name": "処理中"}));
    assert_eq!(details["changes"], json!(null));
    assert_eq!(details["comment"], json!(null));
    assert_eq!(details["notApplied"], json!([]));
    assert_eq!(details["notRegistered"], json!([]));
}

#[test]
fn issue_update_reports_ignored_values_as_not_applied() {
    let home = TestHome::new("issue_update_reports_ignored_values_as_not_applied");
    let server = common::start_mock_server();
    write_project_mocks(&server);
    // フリープランでは開始日と予定時間が黙って無視される
    let mut updated = created_issue_response();
    updated["status"] = json!({"id": 2, "projectId": 1, "name": "処理中"});
    server.mock(|when, then| {
        when.method(PATCH)
            .path("/api/v2/issues/PROJ-99")
            .form_urlencoded_tuple("startDate", "2026-08-01")
            .form_urlencoded_tuple("estimatedHours", "2.5");
        then.status(200).json_body(updated);
    });
    mock_recent_comments(
        &server,
        json!([change_comment(
            700,
            None,
            json!([{"field": "status", "originalValue": "未対応", "newValue": "処理中"}])
        )]),
    );

    let output = run_update(
        &home,
        &server,
        &[
            "--status",
            "処理中",
            "--start-date",
            "2026-08-01",
            "--estimated-hours",
            "2.5",
        ],
    );

    assert_eq!(output.status.code(), Some(8));
    let error = &stderr_json(&output)["error"];
    assert_eq!(error["code"], "already_written");
    assert_eq!(
        error["message"],
        "PROJ-99 を更新しましたが、指定した項目が反映されていません: startDate, estimatedHours"
    );
    let details = &error["details"];
    assert_eq!(
        details["notApplied"],
        json!([
            {"field": "startDate", "requested": "2026-08-01T00:00:00Z", "actual": null},
            {"field": "estimatedHours", "requested": 2.5, "actual": null},
        ])
    );
    assert_eq!(details["changes"][0]["field"], "status");
}

#[test]
fn issue_update_without_effective_changes_is_invalid_request() {
    let home = TestHome::new("issue_update_without_effective_changes_is_invalid_request");
    let server = common::start_mock_server();
    write_project_mocks(&server);
    server.mock(|when, then| {
        when.method(PATCH).path("/api/v2/issues/PROJ-99");
        then.status(400).json_body(json!({
            "errors": [{"message": "No comment content.", "code": 7, "moreInfo": ""}]
        }));
    });

    let output = run_update(&home, &server, &["--status", "未対応"]);

    assert_eq!(output.status.code(), Some(2));
    let error = &stderr_json(&output)["error"];
    assert_eq!(error["code"], "invalid_request");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("何も書き込まれていません"), "{message}");
    assert!(message.contains("今と同じ"));
    assert!(message.contains("プランで使えない項目"));
}

#[test]
fn issue_create_unparsable_response_is_already_written() {
    let home = TestHome::new("issue_create_unparsable_response_is_already_written");
    let server = common::start_mock_server();
    write_project_mocks(&server);
    server.mock(|when, then| {
        when.method(POST).path("/api/v2/issues");
        then.status(200)
            .header("content-type", "text/html")
            .body("<html>maintenance</html>");
    });

    let output = baloma(&home)
        .args([
            "issue",
            "create",
            "--project",
            "PROJ",
            "--type",
            "タスク",
            "--summary",
            "件名",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(8));
    let error = &stderr_json(&output)["error"];
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .starts_with("課題を作成しましたが、")
    );
    assert!(
        error["hint"]
            .as_str()
            .unwrap()
            .contains("baloma issue list --project PROJ")
    );
    assert_eq!(error["details"]["issueKey"], json!(null));
    assert_eq!(error["details"]["notApplied"], json!([]));
}

#[test]
fn issue_attach_add_partial_success_is_already_written() {
    let home = TestHome::new("issue_attach_add_partial_success_is_already_written");
    let server = common::start_mock_server();
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.png");
    let b = dir.path().join("b.png");
    std::fs::write(&a, b"png").unwrap();
    std::fs::write(&b, b"png").unwrap();

    server.mock(|when, then| {
        when.method(GET).path("/api/v2/issues/PROJ-123/attachments");
        then.status(200).json_body(json!([]));
    });
    server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/space/attachment")
            .body_includes("a.png");
        then.status(200)
            .json_body(json!({"id": 998, "name": "a.png", "size": 3}));
    });
    server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/space/attachment")
            .body_includes("b.png");
        then.status(200)
            .json_body(json!({"id": 999, "name": "b.png", "size": 3}));
    });
    let mut updated = issue_json("PROJ-123", "件名", "未対応", None);
    updated["attachments"] = json!([{"id": 501, "name": "a.png", "size": 3}]);
    server.mock(|when, then| {
        when.method(PATCH).path("/api/v2/issues/PROJ-123");
        then.status(200).json_body(updated);
    });

    let output = baloma(&home)
        .args(["issue", "attach", "add", "PROJ-123"])
        .args([&a, &b])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(8));
    let error = &stderr_json(&output)["error"];
    assert_eq!(
        error["message"],
        "PROJ-123 に添付しましたが、添付ファイル 1 件が登録されませんでした: b.png"
    );
    assert!(
        error["hint"]
            .as_str()
            .unwrap()
            .contains("`baloma issue attach add PROJ-123 <ファイル>`")
    );
    assert_eq!(
        error["details"],
        json!({"attachments": [{"id": 501, "name": "a.png"}], "notRegistered": ["b.png"]})
    );
}

#[test]
fn issue_comment_add_unregistered_attachment_is_already_written() {
    let home = TestHome::new("issue_comment_add_unregistered_attachment_is_already_written");
    let server = common::start_mock_server();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shot.png");
    std::fs::write(&file, b"png").unwrap();
    server.mock(|when, then| {
        when.method(POST).path("/api/v2/space/attachment");
        then.status(200)
            .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/api/v2/issues/PROJ-123/comments");
        then.status(200)
            .json_body(comment_json(67890, "添付します"));
    });

    let output = baloma(&home)
        .args([
            "issue",
            "comment",
            "add",
            "PROJ-123",
            "--body",
            "添付します",
            "--attach",
        ])
        .arg(&file)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(8));
    let error = &stderr_json(&output)["error"];
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .starts_with("PROJ-123 にコメントを投稿しましたが")
    );
    assert!(
        error["hint"]
            .as_str()
            .unwrap()
            .contains("コメントには後から添付できない")
    );
    assert_eq!(error["details"]["id"], 67890);
    assert_eq!(error["details"]["attachments"], json!([]));
    assert_eq!(error["details"]["notRegistered"], json!(["shot.png"]));
}

#[test]
fn issue_export_rejects_invalid_issue_key_without_sending_request() {
    let home = TestHome::new("issue_export_rejects_invalid_issue_key");
    let server = common::start_mock_server();

    let catch_all_mock = server.mock(|when, then| {
        when.method(GET);
        then.status(200).body("{}");
    });

    let output = baloma(&home)
        .args(["issue", "export", "PROJ-1/comments"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("課題キーの書式が不正です"));
    catch_all_mock.assert_calls(0);
}

#[test]
fn attach_download_sanitizes_unusable_file_names() {
    let home = TestHome::new("attach_download_sanitize");
    let server = common::start_mock_server();
    let output_dir = home.path().join("downloads");

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([
            attachment_json(1, "a:b?.txt", 1, "2014-10-28T09:24:43Z"),
            attachment_json(2, "nul.txt", 1, "2014-10-28T09:24:43Z"),
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path_includes("/api/v2/issues/PROJ-123/attachments/");
        then.status(200).body("x");
    });

    let output = baloma(&home)
        .args(["issue", "attach", "download", "PROJ-123", "--all", "-o"])
        .arg(&output_dir)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    for (index, name, saved) in [(0, "a:b?.txt", "a_b_.txt"), (1, "nul.txt", "_nul.txt")] {
        let path = output_dir.join(saved);
        assert_eq!(parsed["data"][index]["name"], name);
        assert_eq!(parsed["data"][index]["path"], path.display().to_string());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x");
    }
}
