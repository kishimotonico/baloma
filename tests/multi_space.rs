#![allow(clippy::unwrap_used)]

//! 複数スペースを使えるときの、対象スペースの探索と `--space`。
//! 2つのモックサーバーを2つのスペース(`127.0.0.1:<ポート>`)として使う。

mod common;

use httpmock::prelude::*;
use serde_json::json;

struct TestHome(std::path::PathBuf);

impl TestHome {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("baloma-it-{}-{}", std::process::id(), label));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("テスト用ディレクトリを作成できません");
        Self(dir)
    }

    /// 2つのモックサーバーのスペースの API キーを credentials.toml に書く
    fn write_credentials(&self, servers: &[&MockServer]) {
        let content: String = servers
            .iter()
            .map(|server| {
                format!(
                    "[spaces.\"{}\"]\napi_key = \"test-key\"\n",
                    common::host(server)
                )
            })
            .collect();
        let dir = self.0.join("config").join("baloma");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("credentials.toml"), content).unwrap();
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn baloma(home: &TestHome) -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_baloma"));
    cmd.current_dir(&home.0)
        .env("HOME", &home.0)
        .env("XDG_CONFIG_HOME", home.0.join("config"))
        .env("XDG_CACHE_HOME", home.0.join("cache"))
        .env("XDG_STATE_HOME", home.0.join("state"))
        .env("APPDATA", home.0.join("roaming"))
        .env("LOCALAPPDATA", home.0.join("local"))
        .env("SSL_CERT_FILE", common::ca_cert_path())
        .env_remove("BALOMA_SPACE_URL")
        .env_remove("BALOMA_API_KEY")
        .env_remove("BALOMA_DEFAULT_PROJECT");
    cmd
}

fn mock_projects<'a>(server: &'a MockServer, keys: &[&str]) -> httpmock::Mock<'a> {
    let projects: Vec<_> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            json!({"id": i + 1, "projectKey": key, "name": format!("案件{key}"), "textFormattingRule": "markdown"})
        })
        .collect();
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!(projects));
    })
}

fn issue_body(key: &str, summary: &str) -> serde_json::Value {
    json!({
        "id": 1,
        "projectId": 1,
        "issueKey": key,
        "summary": summary,
        "description": "本文です。",
        "issueType": { "id": 1, "name": "バグ" },
        "status": { "id": 2, "projectId": 1, "name": "処理中" },
        "priority": { "id": 2, "name": "高" },
        "assignee": null,
        "createdUser": { "id": 1, "userId": "admin", "name": "管理者" },
        "created": "2026-07-23T06:10:15Z",
        "updatedUser": { "id": 1, "userId": "admin", "name": "管理者" },
        "updated": "2026-07-30T08:09:49Z",
    })
}

fn mock_issue<'a>(server: &'a MockServer, key: &str, summary: &str) -> httpmock::Mock<'a> {
    server.mock(|when, then| {
        when.method(GET)
            .path(format!("/api/v2/issues/{key}"))
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body(key, summary));
    })
}

fn mock_export_issue(server: &MockServer, key: &str, summary: &str) {
    mock_issue(server, key, summary);
    server.mock(|when, then| {
        when.method(GET)
            .path(format!("/api/v2/issues/{key}/comments"))
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });
}

fn stdout_json(output: &std::process::Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn stderr_json(output: &std::process::Output) -> serde_json::Value {
    assert!(!output.status.success());
    serde_json::from_slice(&output.stderr).unwrap()
}

#[test]
fn view_discovers_the_space_and_reports_it_in_meta() {
    let home = TestHome::new("multi_view_discovers");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["OTHER"]);
    mock_projects(&b, &["案件", "PROJ"]);
    let issue_a = mock_issue(&a, "PROJ-1", "Aの課題");
    let issue_b = mock_issue(&b, "PROJ-1", "ログイン画面のエラー");

    let output = baloma(&home)
        .args(["--json", "issue", "view", "proj-1"])
        .output()
        .unwrap();
    let value = stdout_json(&output);

    assert_eq!(value["data"]["summary"], "ログイン画面のエラー");
    assert_eq!(
        value["data"]["url"],
        format!("https://{}/view/PROJ-1", common::host(&b))
    );
    assert_eq!(value["meta"]["space"], common::host(&b));
    issue_a.assert_calls(0);
    issue_b.assert_calls(1);
}

/// HTTP リクエストのログ行に、送り先のスペース(ホスト)が入る
#[test]
fn http_request_log_records_the_space() {
    let home = TestHome::new("multi_http_log_space");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["OTHER"]);
    mock_projects(&b, &["PROJ"]);
    mock_issue(&b, "PROJ-1", "ログイン画面のエラー");

    let output = baloma(&home)
        .args(["issue", "view", "PROJ-1"])
        .output()
        .unwrap();
    assert!(output.status.success());

    let log_dir = home.0.join("state").join("baloma").join("logs");
    let mut requests: Vec<(String, String)> = std::fs::read_dir(log_dir)
        .unwrap()
        .flat_map(|entry| {
            std::fs::read_to_string(entry.unwrap().path())
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>()
        })
        .filter(|line| line["message"] == json!("HTTP request"))
        .map(|line| {
            (
                line["space"].as_str().unwrap().to_string(),
                line["path"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let mut expected = vec![
        (common::host(&a), "/api/v2/projects".to_string()),
        (common::host(&b), "/api/v2/projects".to_string()),
        (common::host(&b), "/api/v2/issues/PROJ-1".to_string()),
    ];
    requests.sort();
    expected.sort();
    assert_eq!(requests, expected);
}

#[test]
fn project_in_both_spaces_is_ambiguous_until_space_is_given() {
    let home = TestHome::new("multi_view_ambiguous");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["PROJ"]);
    mock_projects(&b, &["PROJ"]);
    let issue_a = mock_issue(&a, "PROJ-1", "Aの課題");
    let issue_b = mock_issue(&b, "PROJ-1", "Bの課題");

    let output = baloma(&home)
        .args(["--json", "issue", "view", "PROJ-1"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = &stderr_json(&output)["error"];
    assert_eq!(error["code"], "space_ambiguous");
    let mut hosts = vec![common::host(&a), common::host(&b)];
    hosts.sort();
    assert_eq!(error["details"], json!(hosts));
    let hint = error["hint"].as_str().unwrap();
    for host in &hosts {
        assert!(hint.contains(&format!("--space {host}")), "{hint}");
    }
    issue_a.assert_calls(0);
    issue_b.assert_calls(0);

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "view",
            "PROJ-1",
            "--space",
            &format!("https://{}/", common::host(&b)),
        ])
        .output()
        .unwrap();
    let value = stdout_json(&output);
    assert_eq!(value["data"]["summary"], "Bの課題");
    assert_eq!(value["meta"]["space"], common::host(&b));
    issue_a.assert_calls(0);
}

#[test]
fn unreachable_project_list_fails_the_discovery() {
    let home = TestHome::new("multi_view_list_failure");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["PROJ"]);
    b.mock(|when, then| {
        when.method(GET).path("/api/v2/projects");
        then.status(401)
            .json_body(json!({"errors": [{"message": "No", "code": 11}]}));
    });
    let issue_a = mock_issue(&a, "PROJ-1", "Aの課題");

    let output = baloma(&home)
        .args(["--json", "issue", "view", "PROJ-1"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let error = &stderr_json(&output)["error"];
    assert_eq!(error["code"], "authentication_error");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains(&common::host(&b))
    );
    assert!(error["hint"].as_str().unwrap().contains("--space <ホスト>"));
    issue_a.assert_calls(0);
}

#[test]
fn unknown_project_and_unknown_space_are_errors() {
    let home = TestHome::new("multi_view_not_found");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["OTHER"]);
    mock_projects(&b, &["ANOTHER"]);

    let output = baloma(&home)
        .args(["--json", "issue", "view", "PROJ-1"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    let error = &stderr_json(&output)["error"];
    assert_eq!(error["code"], "not_found");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains(&common::host(&a))
    );
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains(&common::host(&b))
    );

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "view",
            "PROJ-1",
            "--space",
            "other.backlog.jp",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = &stderr_json(&output)["error"];
    assert_eq!(error["code"], "space_not_found");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains(&common::host(&a))
    );
}

#[test]
fn http_space_is_a_usage_error() {
    let home = TestHome::new("multi_space_http");
    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "view",
            "PROJ-1",
            "--space",
            "http://acme.backlog.jp",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr_json(&output)["error"]["code"], "usage_error");
}

#[test]
fn api_requires_space_when_several_are_usable() {
    let home = TestHome::new("multi_api");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    let users_a = a.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!([{"id": 1, "name": "山田太郎"}]));
    });
    let list_a = mock_projects(&a, &["PROJ"]);

    let output = baloma(&home)
        .args(["--json", "api", "/users"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = &stderr_json(&output)["error"];
    assert_eq!(error["code"], "space_required");
    assert!(error["hint"].as_str().unwrap().contains("--space <ホスト>"));
    users_a.assert_calls(0);

    let output = baloma(&home)
        .args(["api", "/users", "--space", &common::host(&a)])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("山田太郎"));
    users_a.assert_calls(1);
    list_a.assert_calls(0);
}

#[test]
fn export_across_spaces_splits_default_output_dirs_by_host() {
    let home = TestHome::new("multi_export_default");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["AAA"]);
    mock_projects(&b, &["BBB"]);
    mock_export_issue(&a, "AAA-1", "Aの課題");
    mock_export_issue(&b, "BBB-2", "ログイン画面のエラー");

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "export",
            "AAA-1",
            "BBB-2",
            "--no-attachments",
        ])
        .output()
        .unwrap();
    let value = stdout_json(&output);

    let dir_name = |server: &MockServer| common::host(server).replace(':', "_");
    let export_dir = home.0.join("cache").join("baloma").join("export");
    let md_a =
        std::fs::read_to_string(export_dir.join(dir_name(&a)).join("AAA-1/issue.md")).unwrap();
    let md_b =
        std::fs::read_to_string(export_dir.join(dir_name(&b)).join("BBB-2/issue.md")).unwrap();
    assert!(md_a.contains(&format!("url: https://{}/view/AAA-1", common::host(&a))));
    assert!(md_b.contains("summary: ログイン画面のエラー"));
    assert!(md_b.contains(&format!("url: https://{}/view/BBB-2", common::host(&b))));

    assert_eq!(value["data"][0]["key"], "AAA-1");
    assert_eq!(value["data"][0]["space"], common::host(&a));
    assert_eq!(value["data"][1]["key"], "BBB-2");
    assert_eq!(value["data"][1]["space"], common::host(&b));
    assert_eq!(value["meta"]["count"], 2);
    assert!(value["meta"].get("space").is_none());
}

#[test]
fn export_with_output_dir_puts_all_spaces_under_it() {
    let home = TestHome::new("multi_export_output");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["AAA"]);
    mock_projects(&b, &["BBB"]);
    mock_export_issue(&a, "AAA-1", "Aの課題");
    mock_export_issue(&b, "BBB-2", "Bの課題");
    let out = home.0.join("out");

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "export",
            "AAA-1",
            "BBB-2",
            "--no-attachments",
            "-o",
        ])
        .arg(&out)
        .output()
        .unwrap();
    let value = stdout_json(&output);

    assert!(out.join("AAA-1/issue.md").exists());
    assert!(out.join("BBB-2/issue.md").exists());
    assert!(value["meta"].get("space").is_none());
}

#[test]
fn export_in_one_space_reports_it_in_meta() {
    let home = TestHome::new("multi_export_single");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["AAA"]);
    mock_projects(&b, &["BBB"]);
    mock_export_issue(&a, "AAA-1", "Aの課題");
    mock_export_issue(&a, "AAA-3", "Aの別の課題");

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "export",
            "AAA-1",
            "AAA-3",
            "--no-attachments",
        ])
        .output()
        .unwrap();
    let value = stdout_json(&output);
    assert_eq!(value["meta"]["space"], common::host(&a));
    assert_eq!(value["meta"]["count"], 2);
}

#[test]
fn export_with_space_skips_discovery_for_all_issues() {
    let home = TestHome::new("multi_export_space");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    let list_a = mock_projects(&a, &["AAA"]);
    let list_b = mock_projects(&b, &["AAA"]);
    mock_export_issue(&b, "AAA-1", "Bの課題");

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "export",
            "AAA-1",
            "--no-attachments",
            "--space",
        ])
        .arg(common::host(&b))
        .output()
        .unwrap();
    let value = stdout_json(&output);
    assert_eq!(value["meta"]["space"], common::host(&b));
    list_a.assert_calls(0);
    list_b.assert_calls(0);
}

#[test]
fn export_checks_permissions_of_every_space_before_fetching() {
    let home = TestHome::new("multi_export_permissions");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["AAA"]);
    mock_projects(&b, &["BBB"]);
    let issue_a = mock_issue(&a, "AAA-1", "Aの課題");
    let issue_b = mock_issue(&b, "BBB-2", "Bの課題");
    std::fs::write(
        home.0.join("config").join("baloma").join("config.toml"),
        format!("[spaces.\"{}\"]\npermissions = []\n", common::host(&b)),
    )
    .unwrap();
    let out = home.0.join("out");

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "export",
            "AAA-1",
            "BBB-2",
            "--no-attachments",
            "-o",
        ])
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(5));
    assert_eq!(stderr_json(&output)["error"]["code"], "permission_denied");
    issue_a.assert_calls(0);
    issue_b.assert_calls(0);
    assert!(!out.exists());
}

#[test]
fn env_credential_rejects_a_different_space_option() {
    let home = TestHome::new("multi_env_other_space");
    let a = common::start_mock_server();
    let users = a.mock(|when, then| {
        when.method(GET).path("/api/v2/users/myself");
        then.status(200).json_body(json!({}));
    });

    let output = baloma(&home)
        .env("BALOMA_SPACE_URL", format!("https://{}", common::host(&a)))
        .env("BALOMA_API_KEY", "test-key")
        .args([
            "--json",
            "issue",
            "view",
            "PROJ-1",
            "--space",
            "other.backlog.jp",
        ])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr_json(&output)["error"]["code"], "space_not_found");
    users.assert_calls(0);
}

/// 片方のスペース(b)だけ課題の書き込みを禁じる設定を置く
fn deny_issue_write_in(home: &TestHome, denied: &MockServer) {
    std::fs::write(
        home.0.join("config").join("baloma").join("config.toml"),
        format!(
            "[spaces.\"{}\"]\npermissions = [\"issue:read\"]\n",
            common::host(denied)
        ),
    )
    .unwrap();
}

#[test]
fn discovery_runs_before_the_permission_check() {
    let home = TestHome::new("multi_discovery_before_permission");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    let list_a = mock_projects(&a, &["OTHER"]);
    let list_b = mock_projects(&b, &["PROJ"]);
    let issue_a = mock_issue(&a, "PROJ-1", "Aの課題");
    let issue_b = mock_issue(&b, "PROJ-1", "Bの課題");
    deny_issue_write_in(&home, &b);

    let output = baloma(&home)
        .args(["--json", "issue", "update", "PROJ-1", "--summary", "変更"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(5));
    assert_eq!(stderr_json(&output)["error"]["code"], "permission_denied");
    list_a.assert_calls(1);
    list_b.assert_calls(1);
    issue_a.assert_calls(0);
    issue_b.assert_calls(0);
}

#[test]
fn explicit_space_option_does_not_lift_the_permission() {
    let home = TestHome::new("multi_space_option_keeps_permission");
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    home.write_credentials(&[&a, &b]);
    mock_projects(&a, &["OTHER"]);
    mock_projects(&b, &["PROJ"]);
    let issue_b = mock_issue(&b, "PROJ-1", "Bの課題");
    deny_issue_write_in(&home, &b);

    let output = baloma(&home)
        .args(["--json", "issue", "update", "PROJ-1", "--summary", "変更"])
        .args(["--space", &common::host(&b)])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(5));
    assert_eq!(stderr_json(&output)["error"]["code"], "permission_denied");
    issue_b.assert_calls(0);
}
