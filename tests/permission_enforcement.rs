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
    cmd.env("HOME", &home.0)
        .env("XDG_CONFIG_HOME", home.0.join("config"))
        .env("XDG_CACHE_HOME", home.0.join("cache"))
        .env("XDG_STATE_HOME", home.0.join("state"))
        .env("APPDATA", home.0.join("roaming"))
        .env("LOCALAPPDATA", home.0.join("local"))
        .env_remove("BALOMA_DEFAULT_PROJECT");
    cmd
}

/// `.baloma.toml` を持つローカルリポジトリ用ディレクトリ。探索境界を固定するため
/// `.git` ディレクトリも作る(開発者環境で `/tmp/.git` が存在することがあるため)。
struct LocalRepo(std::path::PathBuf);

impl LocalRepo {
    fn new(home: &TestHome, label: &str, permissions_toml: &str) -> Self {
        let dir = home.0.join(format!("repo-{label}"));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".baloma.toml"), permissions_toml).unwrap();
        Self(dir)
    }
}

/// stderr の `--json` エラーエンベロープを解析する。
fn parse_error(output: &std::process::Output) -> Value {
    let stderr = String::from_utf8_lossy(&output.stderr);
    serde_json::from_str(stderr.trim()).expect("stderr が JSON ではありません")
}

#[test]
fn issue_update_denied_when_local_config_is_read_only() {
    let home = TestHome::new("issue_update_denied_when_local_config_is_read_only");
    let repo = LocalRepo::new(
        &home,
        "read_only",
        "[permissions]\ndefault = [\"issue:read\", \"comment:read\", \"attachment:read\"]\n",
    );
    let server = MockServer::start();
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let output = baloma(&home)
        .current_dir(&repo.0)
        .args([
            "--json",
            "issue",
            "update",
            "PROJ-99",
            "--summary",
            "新しい件名",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(5));
    let error = parse_error(&output);
    assert_eq!(error["error"]["code"], "permission_denied");
    assert!(error["error"]["message"].as_str().unwrap().contains("PROJ"));
    catch_all.assert_calls(0);
}

#[test]
fn comment_add_with_attach_denied_without_attachment_write() {
    let home = TestHome::new("comment_add_with_attach_denied_without_attachment_write");
    home.write_global_config(concat!(
        "[permissions]\n",
        "default = [\"issue:read\", \"issue:write\", \"comment:read\", \"comment:write\", \"attachment:read\"]\n",
    ));
    let server = MockServer::start();
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let attach_path = home.0.join("attachment.txt");
    std::fs::write(&attach_path, b"hello").unwrap();

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "comment",
            "add",
            "PROJ-1",
            "--body",
            "コメント",
            "--attach",
            attach_path.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(5));
    let error = parse_error(&output);
    assert_eq!(error["error"]["code"], "permission_denied");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("attachment:write")
    );
    // 添付ファイルのアップロードも含め、API を一切呼んでいないこと
    catch_all.assert_calls(0);
}

#[test]
fn issue_export_fetches_nothing_when_one_of_multiple_projects_is_denied() {
    let home =
        TestHome::new("issue_export_fetches_nothing_when_one_of_multiple_projects_is_denied");
    home.write_global_config(concat!(
        "[permissions]\n",
        "default = [\"issue:read\", \"comment:read\", \"attachment:read\"]\n",
        "SECOND = []\n",
    ));
    let server = MockServer::start();
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let output_dir = home.0.join("export");
    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "export",
            "FIRST-1",
            "SECOND-1",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(5));
    let error = parse_error(&output);
    assert_eq!(error["error"]["code"], "permission_denied");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("SECOND")
    );
    catch_all.assert_calls(0);
    assert!(!output_dir.exists() || std::fs::read_dir(&output_dir).unwrap().next().is_none());
}

#[test]
fn issue_export_no_attachments_does_not_require_attachment_read() {
    let home = TestHome::new("issue_export_no_attachments_does_not_require_attachment_read");
    home.write_global_config(concat!(
        "[permissions]\n",
        "default = [\"issue:read\", \"comment:read\"]\n",
    ));
    let server = MockServer::start();

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-1")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!({
            "id": 1,
            "projectId": 1,
            "issueKey": "PROJ-1",
            "summary": "件名",
            "description": "本文",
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
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-1/comments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });
    // attachments エンドポイントが呼ばれたら失敗させる
    let attachments_mock = server.mock(|when, then| {
        when.method(GET).path("/api/v2/issues/PROJ-1/attachments");
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let output_dir = home.0.join("export");
    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-1",
            "--no-attachments",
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
    attachments_mock.assert_calls(0);
}

#[test]
fn api_post_denied_by_builtin_default_while_get_is_allowed() {
    let home = TestHome::new("api_post_denied_by_builtin_default_while_get_is_allowed");
    let server = MockServer::start();

    let users_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/users")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header("content-type", "application/json")
            .json_body(json!([]));
    });
    let catch_all = server.mock(|when, then| {
        when.method(POST);
        then.status(500).json_body(json!({"unexpected": true}));
    });

    // 組み込みの初期値では api:write は拒否される
    let post_output = baloma(&home)
        .args(["--json", "api", "/users", "-X", "POST"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();
    assert_eq!(post_output.status.code(), Some(5));
    let error = parse_error(&post_output);
    assert_eq!(error["error"]["code"], "permission_denied");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("api:write")
    );
    catch_all.assert_calls(0);

    // GET は組み込みの初期値で許可される
    let get_output = baloma(&home)
        .args(["api", "/users"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();
    assert!(
        get_output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&get_output.stderr)
    );
    users_mock.assert();
}

#[test]
fn effective_permissions_are_intersection_of_global_and_local_default() {
    let home = TestHome::new("effective_permissions_are_intersection_of_global_and_local_default");
    // グローバルは issue の読み書きを許可
    home.write_global_config(concat!(
        "[permissions]\n",
        "default = [\"issue:read\", \"issue:write\", \"comment:read\", \"comment:write\", \"attachment:read\", \"attachment:write\"]\n",
    ));
    // ローカルは読み取りだけに絞る(積集合で issue:write は失われる)
    let repo = LocalRepo::new(
        &home,
        "intersection",
        "[permissions]\ndefault = [\"issue:read\", \"comment:read\", \"attachment:read\"]\n",
    );
    let server = MockServer::start();
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let output = baloma(&home)
        .current_dir(&repo.0)
        .args([
            "--json",
            "issue",
            "update",
            "PROJ-1",
            "--summary",
            "新しい件名",
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(5));
    let error = parse_error(&output);
    assert_eq!(error["error"]["code"], "permission_denied");
    catch_all.assert_calls(0);
}
