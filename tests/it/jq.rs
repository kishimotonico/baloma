use crate::common::{self, TestHome, baloma};
use httpmock::prelude::*;
use serde_json::{Value, json};

fn run(home: &TestHome, server: &MockServer, args: &[&str]) -> std::process::Output {
    baloma(home)
        .args(args)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap()
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn mock_users(server: &MockServer) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/users");
        then.status(200)
            .header("content-type", "application/json")
            .json_body(json!([
                {"id": 1, "userId": "admin", "name": "管理者"},
                {"id": 2, "userId": "sato", "name": "佐藤"},
            ]));
    })
}

fn mock_comment_post(server: &MockServer) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(POST).path("/api/v2/issues/PROJ-1/comments");
        then.status(200).json_body(json!({
            "id": 10,
            "content": "ok",
            "changeLog": [],
            "createdUser": {"id": 2, "userId": "sato", "name": "佐藤"},
            "created": "2026-07-29T10:15:06Z",
            "updated": "2026-07-29T10:15:06Z",
        }));
    })
}

#[test]
fn strings_are_unquoted_and_each_result_has_its_own_line() {
    let home = TestHome::new("jq_strings_unquoted");
    let server = common::start_mock_server();
    mock_users(&server);

    let output = run(&home, &server, &["api", "/users", "--jq", ".[].name"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "管理者\n佐藤\n");

    let output = run(
        &home,
        &server,
        &["api", "/users", "--jq", ".[0] | {id, userId}"],
    );
    assert_eq!(stdout(&output), "{\"id\":1,\"userId\":\"admin\"}\n");

    let output = run(&home, &server, &["api", "/users", "--jq", "map(.id) | add"]);
    assert_eq!(stdout(&output), "3\n");
}

#[test]
fn syntax_error_is_usage_error_before_any_request() {
    let home = TestHome::new("jq_syntax_error_read");
    let server = common::start_mock_server();
    let users = mock_users(&server);

    let output = run(&home, &server, &["api", "/users", "--jq", ".[ | "]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_str(stderr(&output).trim()).unwrap();
    assert_eq!(error["error"]["code"], "usage_error");
    users.assert_calls(0);

    let output = run(
        &home,
        &server,
        &["api", "/users", "--jq", "no_such_function"],
    );
    assert_eq!(output.status.code(), Some(2));
    users.assert_calls(0);
}

#[test]
fn syntax_error_does_not_write() {
    let home = TestHome::new("jq_syntax_error_write");
    let server = common::start_mock_server();
    let post = mock_comment_post(&server);

    let output = run(
        &home,
        &server,
        &[
            "issue", "comment", "add", "PROJ-1", "--body", "ok", "--jq", ".data[",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    post.assert_calls(0);

    let output = run(
        &home,
        &server,
        &[
            "api",
            "-X",
            "POST",
            "/issues/PROJ-1/comments",
            "--jq",
            "(",
            "-f",
            "content=ok",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    post.assert_calls(0);
}

#[test]
fn runtime_failure_on_read_is_filter_error_with_no_output() {
    let home = TestHome::new("jq_runtime_failure_read");
    let server = common::start_mock_server();
    mock_users(&server);

    let output = run(
        &home,
        &server,
        &[
            "api",
            "/users",
            "--jq",
            ".[] | if .id == 2 then error(\"boom\") else .name end",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty(), "stdout: {}", stdout(&output));
    let error: Value = serde_json::from_str(stderr(&output).trim()).unwrap();
    assert_eq!(error["error"]["code"], "filter_error");
    assert!(error["error"]["message"].as_str().unwrap().contains("boom"));
}

#[test]
fn non_json_response_is_a_runtime_failure() {
    let home = TestHome::new("jq_non_json_response");
    let server = common::start_mock_server();
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/users/1/icon");
        then.status(200)
            .header("content-type", "image/png")
            .body("PNG");
    });

    let output = run(&home, &server, &["api", "/users/1/icon", "--jq", "."]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_str(stderr(&output).trim()).unwrap();
    assert_eq!(error["error"]["code"], "filter_error");
}

#[test]
fn failure_after_a_write_prints_unfiltered_result_and_succeeds() {
    let home = TestHome::new("jq_failure_after_write");
    home.write_global_config("permissions = [\"api:read\", \"api:write\", \"comment:write\"]\n");
    let server = common::start_mock_server();
    let post = mock_comment_post(&server);

    let output = run(
        &home,
        &server,
        &[
            "issue",
            "comment",
            "add",
            "PROJ-1",
            "--body",
            "ok",
            "--jq",
            ".data.id | error(\"boom\")",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    post.assert_calls(1);
    let parsed: Value = serde_json::from_str(stdout(&output).trim()).unwrap();
    assert_eq!(parsed["data"]["id"], 10);
    assert!(stderr(&output).contains("警告"), "{}", stderr(&output));

    // api の GET 以外も書き込みとして扱う
    let output = run(
        &home,
        &server,
        &[
            "api",
            "-X",
            "POST",
            "/issues/PROJ-1/comments",
            "--jq",
            ".nope[]",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let parsed: Value = serde_json::from_str(stdout(&output).trim()).unwrap();
    assert_eq!(parsed["id"], 10);
    assert!(stderr(&output).contains("警告"));
}

#[test]
fn successful_filter_after_a_write_prints_only_the_result() {
    let home = TestHome::new("jq_success_after_write");
    let server = common::start_mock_server();
    mock_comment_post(&server);

    let output = run(
        &home,
        &server,
        &[
            "issue",
            "comment",
            "add",
            "PROJ-1",
            "--body",
            "ok",
            "--jq",
            ".data.permalink",
        ],
    );
    assert!(output.status.success());
    assert!(
        stdout(&output).ends_with("/view/PROJ-1#comment-10\n"),
        "{}",
        stdout(&output)
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn errors_are_not_filtered() {
    let home = TestHome::new("jq_errors_not_filtered");
    let server = common::start_mock_server();
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/users");
        then.status(404).json_body(json!({
            "errors": [{"message": "No such resource.", "code": 6, "moreInfo": ""}]
        }));
    });

    let output = run(&home, &server, &["api", "/users", "--jq", ".error.code"]);
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_str(stderr(&output).trim()).unwrap();
    assert_eq!(error["error"]["code"], "not_found");
}

#[test]
fn notes_when_results_are_truncated() {
    let home = TestHome::new("jq_truncation_note");
    let server = common::start_mock_server();
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/projects/PROJ");
        then.status(200).json_body(
            json!({"id": 1, "projectKey": "PROJ", "name": "T", "textFormattingRule": "markdown"}),
        );
    });
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/projects/PROJ/statuses");
        then.status(200)
            .json_body(json!([{"id": 1, "projectId": 1, "name": "未対応"}]));
    });
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/projects/PROJ/users");
        then.status(200).json_body(json!([]));
    });
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/projects/PROJ/issueTypes");
        then.status(200).json_body(json!([]));
    });
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/projects/PROJ/customFields");
        then.status(200).json_body(json!([]));
    });
    let issues: Vec<_> = (1..=21)
        .map(|i| {
            json!({
                "id": i, "projectId": 1, "issueKey": format!("PROJ-{i}"), "summary": "s",
                "description": "", "status": {"id": 1, "projectId": 1, "name": "未対応"},
                "issueType": {"id": 1, "name": "タスク"}, "priority": {"id": 3, "name": "中"},
                "assignee": null,
                "createdUser": {"id": 1, "userId": "admin", "name": "admin"},
                "updatedUser": {"id": 1, "userId": "admin", "name": "admin"},
                "created": "2026-07-23T06:10:15Z", "updated": "2026-07-23T06:10:15Z",
            })
        })
        .collect();
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/issues");
        then.status(200).json_body(json!(issues));
    });

    let output = run(
        &home,
        &server,
        &[
            "issue",
            "list",
            "--project",
            "PROJ",
            "--jq",
            ".data[].issueKey",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output).lines().count(), 20);
    assert!(stderr(&output).contains("hasMore"), "{}", stderr(&output));
}

#[test]
fn text_commands_print_json_when_filtered() {
    let home = TestHome::new("jq_text_command");
    let server = common::start_mock_server();

    let output = run(&home, &server, &["stats", "--jq", ".data | type"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "object\n");

    let output = run(&home, &server, &["stats", "--jq", "(("]);
    assert_eq!(output.status.code(), Some(2));
    let error: Value = serde_json::from_str(stderr(&output).trim()).unwrap();
    assert_eq!(error["error"]["code"], "usage_error");
}
