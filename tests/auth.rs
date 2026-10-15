#![allow(clippy::unwrap_used)]

mod common;

use std::io::Write;
use std::process::Stdio;

use httpmock::prelude::*;
use serde_json::{Value, json};

/// テストごとに独立した設定・キャッシュ用のホームディレクトリ。
/// 実行環境の設定ファイルや resolver キャッシュを読み書きすると、
/// 開発者の手元の状態でテスト結果が変わってしまうため隔離する。
struct TestHome(std::path::PathBuf);

impl TestHome {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("baloma-it-{}-{}", std::process::id(), label));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("テスト用ディレクトリを作成できません");
        Self(dir)
    }

    fn config_dir(&self) -> std::path::PathBuf {
        self.0.join("config").join("baloma")
    }

    fn credentials_path(&self) -> std::path::PathBuf {
        self.config_dir().join("credentials.toml")
    }

    fn write_config_file(&self, name: &str, content: &str) {
        std::fs::create_dir_all(self.config_dir()).unwrap();
        std::fs::write(self.config_dir().join(name), content).unwrap();
    }

    /// 与えたモックサーバーのスペースの API キーを credentials.toml に書く
    fn write_credentials(&self, entries: &[(&MockServer, &str)]) {
        let content: String = entries
            .iter()
            .map(|(server, key)| {
                format!(
                    "[spaces.\"{}\"]\napi_key = \"{key}\"\n",
                    common::host(server)
                )
            })
            .collect();
        self.write_config_file("credentials.toml", &content);
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn baloma(home: &TestHome) -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_baloma"));
    // directories クレートが参照する各プラットフォームのベースディレクトリを
    // すべてテスト用に差し替える
    cmd.current_dir(&home.0)
        .env("HOME", &home.0)
        .env("XDG_CONFIG_HOME", home.0.join("config"))
        .env("XDG_CACHE_HOME", home.0.join("cache"))
        .env("XDG_STATE_HOME", home.0.join("state"))
        .env("APPDATA", home.0.join("roaming"))
        .env("LOCALAPPDATA", home.0.join("local"))
        .env("SSL_CERT_FILE", common::ca_cert_path())
        .env_remove("BALOMA_DEFAULT_PROJECT")
        .env_remove("BALOMA_SPACE_URL")
        .env_remove("BALOMA_API_KEY");
    cmd
}

fn myself_mock(server: &MockServer, user_id: &str, name: &str) {
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users/myself")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!({"id": 1, "userId": user_id, "name": name}));
    });
}

fn unauthorized_mock(server: &MockServer) {
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/users/myself");
        then.status(401).json_body(json!({
            "errors": [{"message": "Authenticate error", "code": 11, "moreInfo": ""}]
        }));
    });
}

fn stdout_json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("stdout が JSON ではありません")
}

fn stderr_json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stderr).expect("stderr が JSON ではありません")
}

#[test]
fn mock_server_is_https() {
    let server = common::start_mock_server();
    assert!(server.base_url().starts_with("https://"));
}

#[test]
fn auth_status_with_env_shows_space_source_and_user() {
    let home = TestHome::new("auth_status_env");
    let server = common::start_mock_server();
    myself_mock(&server, "yamada", "山田太郎");
    let host = common::host(&server);

    let text = baloma(&home)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .args(["auth", "status"])
        .output()
        .unwrap();
    assert!(
        text.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&text.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&text.stdout),
        format!("スペース: {host}\nAPIキー: 設定済み (環境変数)\nユーザー: 山田太郎 (yamada)\n")
    );

    let json_output = baloma(&home)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .args(["auth", "status", "--json"])
        .output()
        .unwrap();
    assert!(json_output.status.success());
    let parsed = stdout_json(&json_output);
    assert_eq!(parsed["meta"]["count"], json!(1));
    let entry = &parsed["data"][0];
    assert_eq!(entry["space"], json!(host));
    assert_eq!(entry["apiKeySource"], json!("env"));
    assert_eq!(entry["user"]["userId"], json!("yamada"));
    assert_eq!(entry["error"], json!(null));
}

/// HTTP リクエストのログ行にスペース(ホスト)が入る
#[test]
fn http_request_log_records_the_space() {
    let home = TestHome::new("http_log_space");
    let server = common::start_mock_server();
    myself_mock(&server, "yamada", "山田太郎");

    let output = baloma(&home)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .args(["auth", "status"])
        .output()
        .unwrap();
    assert!(output.status.success());

    let log_dir = home.0.join("state").join("baloma").join("logs");
    let requests: Vec<Value> = std::fs::read_dir(log_dir)
        .unwrap()
        .flat_map(|entry| {
            std::fs::read_to_string(entry.unwrap().path())
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        })
        .filter(|line| line["message"] == json!("HTTP request"))
        .collect();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["space"], json!(common::host(&server)));
    assert_eq!(requests[0]["path"], json!("/api/v2/users/myself"));
}

#[test]
fn auth_status_lists_every_registered_space() {
    let home = TestHome::new("auth_status_multi");
    let first = common::start_mock_server();
    let second = common::start_mock_server();
    myself_mock(&first, "yamada", "山田太郎");
    myself_mock(&second, "sato", "佐藤花子");
    home.write_credentials(&[(&first, "test-key"), (&second, "test-key")]);

    let output = baloma(&home)
        .args(["auth", "status", "--json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed = stdout_json(&output);
    assert_eq!(parsed["meta"]["count"], json!(2));
    let mut users: Vec<(String, String, String)> = parsed["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["space"].as_str().unwrap().to_string(),
                entry["apiKeySource"].as_str().unwrap().to_string(),
                entry["user"]["userId"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    users.sort();
    let mut expected = vec![
        (
            common::host(&first),
            "file".to_string(),
            "yamada".to_string(),
        ),
        (
            common::host(&second),
            "file".to_string(),
            "sato".to_string(),
        ),
    ];
    expected.sort();
    assert_eq!(users, expected);
}

#[test]
fn auth_status_reports_all_spaces_and_fails_with_the_first_error() {
    let home = TestHome::new("auth_status_partial_failure");
    let good = common::start_mock_server();
    let bad = common::start_mock_server();
    myself_mock(&good, "yamada", "山田太郎");
    unauthorized_mock(&bad);
    home.write_credentials(&[(&good, "test-key"), (&bad, "test-key")]);

    let output = baloma(&home)
        .args(["auth", "status", "--json"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(3));
    let parsed = stdout_json(&output);
    assert_eq!(parsed["meta"]["count"], json!(2));
    let entries = parsed["data"].as_array().unwrap();
    let failed = entries
        .iter()
        .find(|entry| entry["space"] == json!(common::host(&bad)))
        .unwrap();
    assert_eq!(failed["user"], json!(null));
    assert_eq!(failed["error"]["code"], json!("authentication_error"));
    assert!(failed["error"]["message"].as_str().is_some());
    let succeeded = entries
        .iter()
        .find(|entry| entry["space"] == json!(common::host(&good)))
        .unwrap();
    assert_eq!(succeeded["user"]["userId"], json!("yamada"));
    assert_eq!(succeeded["error"], json!(null));

    let error = stderr_json(&output);
    assert_eq!(error["error"]["code"], json!("authentication_error"));
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&common::host(&bad))
    );
}

#[test]
fn auth_status_text_shows_the_error_of_a_failed_space() {
    let home = TestHome::new("auth_status_partial_failure_text");
    let bad = common::start_mock_server();
    unauthorized_mock(&bad);

    let output = baloma(&home)
        .env("BALOMA_SPACE_URL", bad.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .args(["auth", "status"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(3));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(&format!("スペース: {}", common::host(&bad))));
    assert!(
        stdout.contains("エラー: authentication_error: "),
        "{stdout}"
    );
}

#[test]
fn auth_status_without_credentials_is_config_missing() {
    let home = TestHome::new("auth_status_missing");

    let output = baloma(&home)
        .args(["auth", "status", "--json"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        stderr_json(&output)["error"]["code"],
        json!("config_missing")
    );
}

#[test]
fn env_with_only_one_of_the_pair_is_config_invalid() {
    let home = TestHome::new("env_half");

    for (name, value) in [
        ("BALOMA_SPACE_URL", "https://acme.backlog.jp"),
        ("BALOMA_API_KEY", "test-key"),
    ] {
        let output = baloma(&home)
            .env(name, value)
            .args(["auth", "status", "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{name}");
        assert_eq!(
            stderr_json(&output)["error"]["code"],
            json!("config_invalid")
        );
    }
}

#[test]
fn credentials_file_is_not_read_when_env_pair_is_set() {
    let home = TestHome::new("env_over_file");
    let server = common::start_mock_server();
    myself_mock(&server, "yamada", "山田太郎");
    home.write_config_file("credentials.toml", "壊れた = = =");

    let output = baloma(&home)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .args(["auth", "status"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// 設定ファイル(config.toml / .baloma.toml)の誤りは auth のコマンドに影響しない
#[test]
fn auth_commands_work_with_broken_config_files() {
    let home = TestHome::new("auth_broken_config");
    let server = common::start_mock_server();
    myself_mock(&server, "yamada", "山田太郎");
    home.write_credentials(&[(&server, "test-key")]);
    home.write_config_file(
        "config.toml",
        "[permissions]\nこれは旧形式で壊れている = = =\n",
    );
    std::fs::write(
        home.0.join(".baloma.toml"),
        "space_url = \"x\"\n[permissions]\n",
    )
    .unwrap();

    let status = baloma(&home).args(["auth", "status"]).output().unwrap();
    assert!(
        status.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    // login は URL の検査まで設定ファイルとは無関係に進む
    let mut login = baloma(&home)
        .args(["auth", "login"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    login
        .stdin
        .take()
        .unwrap()
        .write_all(b"http://acme.backlog.jp\n")
        .unwrap();
    let login = login.wait_with_output().unwrap();
    assert_eq!(login.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&login.stderr);
    assert!(stderr.contains("スペースの指定が不正です"), "{stderr}");

    let logout = baloma(&home).args(["auth", "logout"]).output().unwrap();
    assert!(
        logout.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&logout.stderr)
    );
    assert!(
        !std::fs::read_to_string(home.credentials_path())
            .unwrap()
            .contains(&common::host(&server))
    );
}

#[test]
fn auth_login_rejects_http_url_without_writing_credentials() {
    let home = TestHome::new("auth_login_http");

    let mut login = baloma(&home)
        .args(["auth", "login"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    login
        .stdin
        .take()
        .unwrap()
        .write_all(b"http://acme.backlog.jp\n")
        .unwrap();
    let output = login.wait_with_output().unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("https 固定"));
    assert!(!home.credentials_path().exists());
}

#[test]
fn auth_logout_removes_the_only_registered_space() {
    let home = TestHome::new("auth_logout_single");
    let server = common::start_mock_server();
    home.write_credentials(&[(&server, "test-key")]);

    let output = baloma(&home)
        .args(["auth", "logout", "--json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data = &stdout_json(&output)["data"];
    assert_eq!(data["removed"], json!(true));
    assert_eq!(data["space"], json!(common::host(&server)));
    let content = std::fs::read_to_string(home.credentials_path()).unwrap();
    assert!(!content.contains("test-key"), "{content}");
}

#[test]
fn auth_logout_without_registration_has_nothing_to_remove() {
    let home = TestHome::new("auth_logout_none");

    let output = baloma(&home).args(["auth", "logout"]).output().unwrap();

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "削除する認証情報はありません\n"
    );
    assert!(!home.credentials_path().exists());
}

#[test]
fn auth_logout_with_multiple_spaces_requires_a_terminal() {
    let home = TestHome::new("auth_logout_multi");
    let first = common::start_mock_server();
    let second = common::start_mock_server();
    home.write_credentials(&[(&first, "test-key"), (&second, "test-key")]);
    let before = std::fs::read_to_string(home.credentials_path()).unwrap();

    let output = baloma(&home)
        .args(["auth", "logout", "--json"])
        .stdin(Stdio::null())
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(5));
    assert_eq!(
        stderr_json(&output)["error"]["code"],
        json!("terminal_required")
    );
    assert!(output.stdout.is_empty());
    assert_eq!(
        std::fs::read_to_string(home.credentials_path()).unwrap(),
        before
    );
}

#[test]
fn auth_logout_notes_that_env_credentials_remain() {
    let home = TestHome::new("auth_logout_env_note");
    let server = common::start_mock_server();
    home.write_credentials(&[(&server, "test-key")]);

    let output = baloma(&home)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "env-key")
        .args(["auth", "logout"])
        .output()
        .unwrap();

    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("削除しましたが"), "{stderr}");
    assert!(stderr.contains("BALOMA_SPACE_URL"), "{stderr}");
}

#[test]
fn auth_logout_without_registration_notes_env_without_claiming_removal() {
    let home = TestHome::new("auth_logout_env_only");
    let server = common::start_mock_server();

    let output = baloma(&home)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "env-key")
        .args(["auth", "logout"])
        .output()
        .unwrap();

    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("BALOMA_SPACE_URL"), "{stderr}");
    assert!(!stderr.contains("削除しましたが"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn credentials_file_written_by_logout_stays_private() {
    use std::os::unix::fs::PermissionsExt;

    let home = TestHome::new("auth_logout_mode");
    let first = common::start_mock_server();
    home.write_credentials(&[(&first, "test-key")]);
    std::fs::set_permissions(
        home.credentials_path(),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();

    let output = baloma(&home).args(["auth", "logout"]).output().unwrap();

    assert!(output.status.success());
    let mode = std::fs::metadata(home.credentials_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn broken_credentials_file_does_not_leak_the_api_key() {
    let home = TestHome::new("auth_status_broken_credentials");
    home.write_config_file(
        "credentials.toml",
        "[spaces.\"acme.backlog.jp\"]\napi_key = \"TOPSECRET\" oops\n",
    );

    let output = baloma(&home).args(["auth", "status"]).output().unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("2 行目"), "{stderr}");
    assert!(!stderr.contains("TOPSECRET"), "{stderr}");
    let log_dir = home.0.join("state/baloma/logs");
    let mut logged = 0;
    for entry in std::fs::read_dir(&log_dir).unwrap().flatten() {
        let content = std::fs::read_to_string(entry.path()).unwrap();
        assert!(!content.contains("TOPSECRET"), "{content}");
        logged += 1;
    }
    assert!(logged > 0, "ログファイルができているはず");
}
