#![allow(clippy::unwrap_used)]

mod common;

use httpmock::prelude::*;
use serde_json::json;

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
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// グローバル設定ファイル(`XDG_CONFIG_HOME/baloma/config.toml`)を書く。
/// api:write は組み込みの初期値では拒否されるため、それを検証しないテストで使う。
fn write_global_config(home: &TestHome, contents: &str) {
    let path = home.0.join("config").join("baloma").join("config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn baloma(home: &TestHome) -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_baloma"));
    // 開発者の手元の .baloma.toml を読まないよう、ホームの中で実行する
    cmd.current_dir(&home.0)
        .env("HOME", &home.0)
        .env("XDG_CONFIG_HOME", home.0.join("config"))
        .env("XDG_CACHE_HOME", home.0.join("cache"))
        .env("XDG_STATE_HOME", home.0.join("state"))
        .env("APPDATA", home.0.join("roaming"))
        .env("LOCALAPPDATA", home.0.join("local"))
        .env("SSL_CERT_FILE", common::ca_cert_path())
        .env_remove("BALOMA_DEFAULT_PROJECT");
    cmd
}

#[test]
fn api_get_pretty_prints_json() {
    let home = TestHome::new("api_get_pretty_prints_json");
    let server = common::start_mock_server();

    let users_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header("content-type", "application/json")
            .json_body(json!([
                {"id": 1, "userId": "admin", "name": "管理者"},
            ]));
    });

    let output = baloma(&home)
        .args(["api", "/users"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed[0]["userId"], "admin");
    // pretty-print なので改行が入る
    assert!(stdout.contains('\n'));
    users_mock.assert();
}

#[test]
fn api_get_output_unchanged_with_json_flag() {
    let home = TestHome::new("api_get_output_unchanged_with_json_flag");
    let server = common::start_mock_server();

    let users_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header("content-type", "application/json")
            .json_body(json!([{"id": 1, "userId": "admin"}]));
    });

    let plain = baloma(&home)
        .args(["api", "/users"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    let with_json = baloma(&home)
        .args(["api", "/users", "--json"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(plain.status.success());
    assert!(with_json.status.success());
    assert_eq!(plain.stdout, with_json.stdout);
    users_mock.assert_calls(2);
}

#[test]
fn api_post_sends_form_body() {
    let home = TestHome::new("api_post_sends_form_body");
    write_global_config(&home, "permissions = [\"api:read\", \"api:write\"]\n");
    let server = common::start_mock_server();

    let version_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/projects/PROJ/versions")
            .query_param("apiKey", "test-key")
            .header("content-type", "application/x-www-form-urlencoded")
            .form_urlencoded_tuple("name", "v1.1.0");
        then.status(200)
            .header("content-type", "application/json")
            .json_body(json!({"id": 10, "name": "v1.1.0"}));
    });

    let output = baloma(&home)
        .args([
            "api",
            "-X",
            "POST",
            "/projects/PROJ/versions",
            "-f",
            "name=v1.1.0",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["name"], "v1.1.0");
    version_mock.assert();
}

#[test]
fn api_get_repeats_array_params_in_query() {
    let home = TestHome::new("api_get_repeats_array_params_in_query");
    let server = common::start_mock_server();

    let issues_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .query_param("statusId[]", "1")
            .query_param("statusId[]", "2");
        then.status(200)
            .header("content-type", "application/json")
            .json_body(json!([]));
    });

    let output = baloma(&home)
        .args(["api", "/issues", "-f", "statusId[]=1", "-f", "statusId[]=2"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    issues_mock.assert();
}

#[test]
fn api_not_found_returns_exit_code_4() {
    let home = TestHome::new("api_not_found_returns_exit_code_4");
    let server = common::start_mock_server();

    let mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users/999")
            .query_param("apiKey", "test-key");
        then.status(404).json_body(json!({
            "errors": [{"message": "No user.", "code": 6, "moreInfo": ""}]
        }));
    });

    let output = baloma(&home)
        .args(["api", "/users/999"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(4));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("対象が見つかりません"));
    mock.assert();

    let json_output = baloma(&home)
        .args(["api", "/users/999", "--json"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(json_output.status.code(), Some(4));
    let stderr = String::from_utf8_lossy(&json_output.stderr);
    let parsed: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(parsed["error"]["code"], "not_found");
    mock.assert_calls(2);
}

#[test]
fn api_non_json_response_writes_raw_bytes() {
    let home = TestHome::new("api_non_json_response_writes_raw_bytes");
    let server = common::start_mock_server();

    let icon_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users/1/icon")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header("content-type", "image/png")
            .body([0x89, 0x50, 0x4E, 0x47]);
    });

    let output = baloma(&home)
        .args(["api", "/users/1/icon"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    assert_eq!(output.stdout, vec![0x89, 0x50, 0x4E, 0x47]);
    icon_mock.assert();
}

#[test]
fn api_rejects_path_outside_api_v2_without_sending_request() {
    let home = TestHome::new("api_rejects_path_outside_api_v2");
    let server = common::start_mock_server();

    let catch_all_mock = server.mock(|when, then| {
        when.method(GET);
        then.status(200).body("[]");
    });

    let output = baloma(&home)
        .args(["api", "/%2e%2e/evil"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    catch_all_mock.assert_calls(0);
}
