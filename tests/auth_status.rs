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

fn baloma(home: &TestHome) -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_baloma"));
    // directories クレートが参照する各プラットフォームのベースディレクトリを
    // すべてテスト用に差し替える
    cmd.env("HOME", &home.0)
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

fn myself_mock(server: &MockServer) {
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users/myself")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!({
            "id": 1,
            "userId": "yamada",
            "name": "山田太郎",
        }));
    });
}

#[test]
fn mock_server_is_https() {
    let server = common::start_mock_server();
    assert!(server.base_url().starts_with("https://"));
}

#[test]
fn auth_status_does_not_show_permissions() {
    let home = TestHome::new("auth_status");
    let server = common::start_mock_server();
    myself_mock(&server);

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
    let text_stdout = String::from_utf8_lossy(&text.stdout);
    assert!(text_stdout.contains("山田太郎"));
    assert!(!text_stdout.contains("権限"));
    assert!(!text_stdout.contains("設定:"));

    let json_output = baloma(&home)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .args(["auth", "status", "--json"])
        .output()
        .unwrap();
    assert!(json_output.status.success());
    let parsed: serde_json::Value =
        serde_json::from_slice(&json_output.stdout).expect("JSON として読める");
    assert!(parsed["data"].get("permissions").is_none());
    assert_eq!(parsed["data"]["user"]["userId"], json!("yamada"));
}
