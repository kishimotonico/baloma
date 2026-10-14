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

    /// グローバル設定ファイル(`XDG_CONFIG_HOME/baloma/config.toml`)を書く。
    fn write_global_config(&self, contents: &str) {
        let path = self.0.join("config").join("baloma").join("config.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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

/// モックサーバーのスペースで MYAPP を全拒否する設定
fn deny_myapp(server: &httpmock::MockServer) -> String {
    format!(
        "[spaces.\"{}\"]\nprojects.MYAPP.permissions = []\n",
        common::host(server)
    )
}

/// MYAPP を全拒否していても、MYAPP のプロジェクト ID が `123` のとき `--project 123` で
/// 個別設定を迂回できてはいけない。ProjectKey が数値だけの入力を CLI の value_parser
/// 段階で拒否するため、API を一度も呼ばずに失敗する。
#[test]
fn numeric_project_id_is_rejected_before_any_api_call() {
    let home = TestHome::new("numeric_project_id_is_rejected_before_any_api_call");
    let server = common::start_mock_server();
    home.write_global_config(&deny_myapp(&server));
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let output = baloma(&home)
        .args(["issue", "list", "--project", "123"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("不正なプロジェクトキーです"));
    catch_all.assert_calls(0);
}

/// `PROJ-1` のような課題キー形式ではなく、単純な文法違反(ハイフンを含む)の
/// `--project` も同様に API を呼ばずに失敗する。
#[test]
fn hyphenated_project_key_is_rejected_before_any_api_call() {
    let home = TestHome::new("hyphenated_project_key_is_rejected_before_any_api_call");
    let server = common::start_mock_server();
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let output = baloma(&home)
        .args(["issue", "list", "--project", "my-app"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("不正なプロジェクトキーです"));
    catch_all.assert_calls(0);
}

/// `default_project = "123"` (`BALOMA_DEFAULT_PROJECT` も同様の経路)による迂回も、
/// `Service::resolve_project_key` が API を呼ぶ前に `config_invalid` として弾く。
#[test]
fn numeric_default_project_is_rejected_before_any_api_call() {
    let home = TestHome::new("numeric_default_project_is_rejected_before_any_api_call");
    let server = common::start_mock_server();
    home.write_global_config(&format!(
        "default_project = \"123\"\n{}",
        deny_myapp(&server)
    ));
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let output = baloma(&home)
        .args(["--json", "issue", "list"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let error: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(error["error"]["code"], "config_invalid");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("default_project の値が不正です")
    );
    catch_all.assert_calls(0);
}

/// `BALOMA_DEFAULT_PROJECT` 環境変数経由の数値プロジェクト ID も同様に拒否する。
#[test]
fn numeric_default_project_via_env_is_rejected_before_any_api_call() {
    let home = TestHome::new("numeric_default_project_via_env_is_rejected_before_any_api_call");
    let server = common::start_mock_server();
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let output = baloma(&home)
        .args(["--json", "issue", "list"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .env("BALOMA_DEFAULT_PROJECT", "123")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let error: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(error["error"]["code"], "config_invalid");
    catch_all.assert_calls(0);
}

/// `--project` は小文字入力を大文字化して受け付ける(仕様変更ではない、既存挙動)。
#[test]
fn lowercase_project_is_uppercased_and_reaches_the_api() {
    let home = TestHome::new("lowercase_project_is_uppercased_and_reaches_the_api");
    let server = common::start_mock_server();

    let project_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/MYAPP")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!({"id": 1, "projectKey": "MYAPP", "name": "Test", "textFormattingRule": "markdown"}));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/MYAPP/statuses")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    let output = baloma(&home)
        .args(["issue", "list", "--project", "myapp"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    project_mock.assert();
}
