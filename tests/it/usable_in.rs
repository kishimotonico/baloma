//! `credentials.toml` の `usable_in`(スペースの使える場所)。

use crate::common::{self, TestHome, baloma};
use httpmock::prelude::*;
use serde_json::{Value, json};

/// 2つのスペースを登録する。`a` は `<home>/work/acme` の配下でだけ使える
fn setup(label: &str) -> (TestHome, MockServer, MockServer) {
    let home = TestHome::new(label);
    let (a, b) = (common::start_mock_server(), common::start_mock_server());
    std::fs::create_dir_all(home.path().join("work/acme/web")).unwrap();
    std::fs::create_dir_all(home.path().join("work/acme-other")).unwrap();
    home.write_credentials(&format!(
        "[spaces.\"{}\"]\napi_key = \"test-key\"\nusable_in = [{:?}]\n\n[spaces.\"{}\"]\napi_key = \"test-key\"\n",
        common::host(&a),
        home.path().join("work/acme").to_str().unwrap(),
        common::host(&b),
    ));
    (home, a, b)
}

fn projects_mock(server: &MockServer) {
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/projects");
        then.status(200).json_body(json!([
            {"id": 1, "projectKey": "PROJ", "name": "案件", "textFormattingRule": "markdown"}
        ]));
    });
}

fn myself_mock(server: &MockServer, user_id: &str) {
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/users/myself");
        then.status(200)
            .json_body(json!({"id": 1, "userId": user_id, "name": user_id}));
    });
}

fn stderr_code(output: &std::process::Output) -> String {
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    value["error"]["code"].as_str().unwrap().to_string()
}

fn view(home: &TestHome, cwd: &str, extra: &[&str]) -> std::process::Output {
    baloma(home)
        .current_dir(home.path().join(cwd))
        .args(["--json", "issue", "view", "PROJ-1"])
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn discovery_changes_with_the_working_directory() {
    let (home, a, b) = setup("usable_in_discovery");
    projects_mock(&a);
    projects_mock(&b);
    let b_issue = b.mock(|when, then| {
        when.method(GET).path("/api/v2/issues/PROJ-1");
        then.status(404)
            .json_body(json!({"errors": [{"message": "No issue", "code": 6, "moreInfo": ""}]}));
    });

    // 範囲内(配下)では両方が候補になり曖昧
    for cwd in ["work/acme", "work/acme/web"] {
        let output = view(&home, cwd, &[]);
        assert_eq!(stderr_code(&output), "space_ambiguous", "{cwd}");
    }
    // 範囲外(兄弟ディレクトリを含む)では b だけが使え、探索なしで b に送られる
    for cwd in ["work/acme-other", "work", "."] {
        let output = view(&home, cwd, &[]);
        assert_ne!(stderr_code(&output), "space_ambiguous", "{cwd}");
    }
    b_issue.assert_calls(3);
}

#[test]
fn space_option_outside_the_place_is_space_not_found() {
    let (home, a, _b) = setup("usable_in_space_option");
    let host = common::host(&a);

    let output = view(&home, "work/acme-other", &["--space", &host]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr_code(&output), "space_not_found");

    let output = view(&home, "work/acme", &["--space", &host]);
    assert_ne!(stderr_code(&output), "space_not_found");
}

#[test]
fn auth_status_lists_spaces_outside_the_place_too() {
    let (home, a, b) = setup("usable_in_auth_status");
    myself_mock(&a, "alice");
    myself_mock(&b, "bob");
    let place = home.path().join("work/acme").to_str().unwrap().to_string();

    let status = |cwd: &str| {
        let output = baloma(&home)
            .current_dir(home.path().join(cwd))
            .args(["auth", "status", "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        let data = value["data"].as_array().unwrap().clone();
        let find = |server: &MockServer| {
            data.iter()
                .find(|entry| entry["space"] == common::host(server))
                .unwrap()
                .clone()
        };
        (find(&a), find(&b))
    };

    let (entry_a, entry_b) = status("work/acme-other");
    assert_eq!(entry_a["usableIn"], json!([place]));
    assert_eq!(entry_a["usableHere"], json!(false));
    assert_eq!(entry_a["user"]["userId"], json!("alice"));
    assert_eq!(entry_b["usableIn"], json!(null));
    assert_eq!(entry_b["usableHere"], json!(true));

    let (entry_a, _) = status("work/acme/web");
    assert_eq!(entry_a["usableHere"], json!(true));

    let text = baloma(&home)
        .current_dir(home.path().join("work"))
        .args(["auth", "status"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains(&format!("使える場所: {place}")), "{text}");
    assert!(text.contains("この場所で使える: いいえ"), "{text}");
    assert!(text.contains("使える場所: どこでも"), "{text}");
}

#[test]
fn env_pair_ignores_usable_in() {
    let (home, a, _b) = setup("usable_in_env");
    myself_mock(&a, "alice");

    let output = baloma(&home)
        .current_dir(home.path().join("work/acme-other"))
        .env("BALOMA_SPACE_URL", a.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .args(["auth", "status", "--json"])
        .output()
        .unwrap();

    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["data"].as_array().unwrap().len(), 1);
    assert_eq!(value["data"][0]["usableIn"], json!(null));
    assert_eq!(value["data"][0]["usableHere"], json!(true));
}

#[test]
fn all_spaces_outside_their_places_is_config_missing_with_its_own_message() {
    let home = TestHome::new("usable_in_all_outside");
    std::fs::create_dir_all(home.path().join("work/acme")).unwrap();
    std::fs::create_dir_all(home.path().join("elsewhere")).unwrap();
    home.write_credentials(&format!(
        "[spaces.\"acme.backlog.jp\"]\napi_key = \"k\"\nusable_in = [{:?}]\n",
        home.path().join("work/acme").to_str().unwrap(),
    ));

    let output = baloma(&home)
        .current_dir(home.path().join("elsewhere"))
        .args(["--json", "issue", "view", "PROJ-1"])
        .output()
        .unwrap();

    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value["error"]["code"], "config_missing");
    assert_eq!(
        value["error"]["message"],
        "この場所で使えるスペースがありません"
    );
    assert!(
        value["error"]["hint"]
            .as_str()
            .unwrap()
            .starts_with("baloma auth status")
    );
}

#[test]
fn no_registered_space_is_config_missing_asking_for_login() {
    let home = TestHome::new("usable_in_unregistered");

    let output = baloma(&home)
        .args(["--json", "issue", "view", "PROJ-1"])
        .output()
        .unwrap();

    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value["error"]["code"], "config_missing");
    assert_eq!(value["error"]["message"], "スペースの認証情報が未設定です");
    assert!(
        value["error"]["hint"]
            .as_str()
            .unwrap()
            .starts_with("baloma auth login")
    );
}

#[test]
fn invalid_usable_in_is_config_invalid() {
    let home = TestHome::new("usable_in_invalid");
    for value in ["[]", "[\"relative/path\"]"] {
        home.write_credentials(&format!(
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"k\"\nusable_in = {value}\n"
        ));
        let output = baloma(&home)
            .args(["--json", "issue", "view", "PROJ-1"])
            .output()
            .unwrap();
        assert_eq!(stderr_code(&output), "config_invalid", "{value}");
    }
}
