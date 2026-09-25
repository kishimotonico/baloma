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

    /// XDG_CONFIG_HOME 配下のグローバル設定ファイルのパス
    /// (`directories` クレートが Linux で解決する場所に合わせる)。
    fn global_config_path(&self) -> std::path::PathBuf {
        self.0.join("config").join("baloma").join("config.toml")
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

/// 作業ディレクトリを用意する。`.git` を置いて `.baloma.toml` の探索境界を固定する
/// (開発者環境では `/tmp/.git` が存在することがあるため、境界を明示しないと
/// 意図しないローカル設定を拾ってしまう)。
struct WorkDir(std::path::PathBuf);

impl WorkDir {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("baloma-it-work-{}-{}", std::process::id(), label));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).expect("作業ディレクトリを作成できません");
        Self(dir)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn auth_status_shows_effective_permissions_text() {
    let home = TestHome::new("auth_status_text");
    let work = WorkDir::new("auth_status_text");
    let server = MockServer::start();
    myself_mock(&server);

    let global_config_path = home.global_config_path();
    std::fs::create_dir_all(global_config_path.parent().unwrap()).unwrap();
    std::fs::write(
        &global_config_path,
        format!(
            r#"
space_url = "{}"
api_key = "test-key"

[permissions]
default = ["issue:read", "issue:write", "comment:read", "api:read"]
INFRA = ["issue:read"]
"#,
            server.base_url()
        ),
    )
    .unwrap();

    std::fs::write(
        work.0.join(".baloma.toml"),
        r#"
[permissions]
default = ["issue:read", "issue:write", "comment:read", "comment:write"]
"#,
    )
    .unwrap();

    let output = baloma(&home)
        .current_dir(&work.0)
        .args(["auth", "status"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(stdout.contains(&format!("グローバル設定: {}", global_config_path.display())));
    assert!(stdout.contains(&format!(
        "ローカル設定: {}",
        work.0.join(".baloma.toml").display()
    )));
    // グローバル default (issue:read/write, comment:read, api:read) とローカル default
    // (issue:read/write, comment:read/write) の積集合のうち、api を除いたもの
    assert!(stdout.contains("プロジェクト向けの既定権限: issue:read, issue:write, comment:read"));
    assert!(stdout.contains("API権限: なし"));
    assert!(stdout.contains("個別設定の実効権限:"));
    assert!(stdout.contains("  INFRA: issue:read"));
}

#[test]
fn auth_status_shows_effective_permissions_json() {
    let home = TestHome::new("auth_status_json");
    let work = WorkDir::new("auth_status_json");
    let server = MockServer::start();
    myself_mock(&server);

    let global_config_path = home.global_config_path();
    std::fs::create_dir_all(global_config_path.parent().unwrap()).unwrap();
    std::fs::write(
        &global_config_path,
        format!(
            r#"
space_url = "{}"
api_key = "test-key"

[permissions]
default = ["issue:read", "issue:write", "comment:read", "api:read"]
INFRA = ["issue:read"]
"#,
            server.base_url()
        ),
    )
    .unwrap();

    std::fs::write(
        work.0.join(".baloma.toml"),
        r#"
[permissions]
default = ["issue:read", "issue:write", "comment:read", "comment:write"]
"#,
    )
    .unwrap();

    let output = baloma(&home)
        .current_dir(&work.0)
        .args(["auth", "status", "--json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();

    assert_eq!(
        parsed["data"]["permissions"]["globalConfig"],
        json!(global_config_path.display().to_string())
    );
    assert_eq!(
        parsed["data"]["permissions"]["localConfig"],
        json!(work.0.join(".baloma.toml").display().to_string())
    );
    assert_eq!(
        parsed["data"]["permissions"]["default"],
        json!(["issue:read", "issue:write", "comment:read"])
    );
    assert_eq!(parsed["data"]["permissions"]["api"], json!([]));
    assert_eq!(
        parsed["data"]["permissions"]["projects"],
        json!({"INFRA": ["issue:read"]})
    );
}

#[test]
fn auth_status_without_local_config_shows_none() {
    let home = TestHome::new("auth_status_no_local");
    let work = WorkDir::new("auth_status_no_local");
    let server = MockServer::start();
    myself_mock(&server);

    let global_config_path = home.global_config_path();
    std::fs::create_dir_all(global_config_path.parent().unwrap()).unwrap();
    std::fs::write(
        &global_config_path,
        format!(
            r#"
space_url = "{}"
api_key = "test-key"
"#,
            server.base_url()
        ),
    )
    .unwrap();

    let output = baloma(&home)
        .current_dir(&work.0)
        .args(["auth", "status", "--json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();

    assert_eq!(parsed["data"]["permissions"]["localConfig"], json!(null));
    // 組み込みの既定権限のうち、プロジェクト向け(api を除く): 課題・コメント・添付の読み書き
    assert_eq!(
        parsed["data"]["permissions"]["default"],
        json!([
            "issue:read",
            "issue:write",
            "comment:read",
            "comment:write",
            "attachment:read",
            "attachment:write",
        ])
    );
    assert_eq!(parsed["data"]["permissions"]["api"], json!(["api:read"]));
    assert_eq!(parsed["data"]["permissions"]["projects"], json!({}));
}

#[test]
fn auth_status_without_global_config_file_shows_none() {
    let home = TestHome::new("auth_status_no_global_file");
    let work = WorkDir::new("auth_status_no_global_file");
    let server = MockServer::start();
    myself_mock(&server);

    // グローバル設定ファイルを一切作らず、認証は環境変数だけで行う。
    let output = baloma(&home)
        .current_dir(&work.0)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .args(["auth", "status", "--json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();

    assert_eq!(parsed["data"]["permissions"]["globalConfig"], json!(null));
    assert_eq!(parsed["data"]["permissions"]["localConfig"], json!(null));

    let text_output = baloma(&home)
        .current_dir(&work.0)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .args(["auth", "status"])
        .output()
        .unwrap();
    assert!(text_output.status.success());
    let text_stdout = String::from_utf8_lossy(&text_output.stdout);
    assert!(text_stdout.contains("グローバル設定: なし"));
    assert!(text_stdout.contains("ローカル設定: なし"));
}
