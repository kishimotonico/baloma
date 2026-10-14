#![allow(clippy::unwrap_used)]

mod common;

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

/// `GET /issues/{key}` などが返す課題 JSON。
fn issue_json(key: &str, id: u64, project_id: u64) -> Value {
    json!({
        "id": id,
        "projectId": project_id,
        "issueKey": key,
        "summary": format!("件名{id}"),
        "description": "",
        "issueType": { "id": 1, "name": "タスク" },
        "status": { "id": 1, "projectId": project_id, "name": "未対応" },
        "priority": { "id": 3, "name": "中" },
        "assignee": null,
        "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        "created": "2026-07-23T06:10:15Z",
        "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
        "updated": "2026-07-30T08:09:49Z",
    })
}

#[test]
fn issue_update_denied_when_local_config_is_read_only() {
    let home = TestHome::new("issue_update_denied_when_local_config_is_read_only");
    let repo = LocalRepo::new(
        &home,
        "read_only",
        "permissions = [\"issue:read\", \"comment:read\", \"attachment:read\"]\n",
    );
    let server = common::start_mock_server();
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
    // どのスペースのどのプロジェクトかを示す
    assert_eq!(
        error["error"]["message"],
        format!(
            "{} の PROJ では issue:write が許可されていません",
            common::host(&server)
        )
    );
    catch_all.assert_calls(0);
}

fn api_get(home: &TestHome, repo: &LocalRepo, server: &MockServer) -> std::process::Output {
    baloma(home)
        .current_dir(&repo.0)
        .args(["--json", "api", "/users"])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap()
}

/// ローカルに別のスペースの設定だけを書いても、このスペースはローカルでは制限されない。
#[test]
fn local_settings_for_another_space_do_not_restrict_this_space() {
    let home = TestHome::new("local_settings_for_another_space");
    let repo = LocalRepo::new(
        &home,
        "other_space",
        "[spaces.\"other.backlog.jp\"]\npermissions = []\n",
    );
    let server = common::start_mock_server();
    let users_mock = server.mock(|when, then| {
        when.method(GET).path("/api/v2/users");
        then.status(200).json_body(json!([]));
    });

    let output = api_get(&home, &repo, &server);

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    users_mock.assert();
}

/// ローカル全体の `permissions = []` は、個別設定のないスペースとプロジェクトをすべて拒否する。
#[test]
fn local_empty_common_permissions_deny_everything_without_individual_setting() {
    let home = TestHome::new("local_empty_common_permissions");
    let repo = LocalRepo::new(&home, "empty_common", "permissions = []\n");
    let server = common::start_mock_server();
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let output = api_get(&home, &repo, &server);

    assert_eq!(output.status.code(), Some(5));
    assert_eq!(
        parse_error(&output)["error"]["message"],
        format!(
            "{} では api:read が許可されていません",
            common::host(&server)
        )
    );
    catch_all.assert_calls(0);
}

/// スペースの設定は、そのホストのスペースにだけ当たる。
#[test]
fn space_permissions_apply_only_to_that_space() {
    let home = TestHome::new("space_permissions_apply_only_to_that_space");
    let allowed = common::start_mock_server();
    let other = common::start_mock_server();
    home.write_global_config(&format!(
        "[spaces.\"{}\"]\npermissions = [\"api:read\", \"api:write\"]\n",
        common::host(&allowed)
    ));
    let allowed_mock = allowed.mock(|when, then| {
        when.method(POST).path("/api/v2/users");
        then.status(200).json_body(json!({}));
    });
    let other_mock = other.mock(|when, then| {
        when.method(POST).path("/api/v2/users");
        then.status(200).json_body(json!({}));
    });
    let post = |server: &MockServer| {
        baloma(&home)
            .args(["--json", "api", "-X", "POST", "/users"])
            .env("BALOMA_SPACE_URL", server.base_url())
            .env("BALOMA_API_KEY", "test-key")
            .output()
            .unwrap()
    };

    assert!(post(&allowed).status.success());
    allowed_mock.assert_calls(1);

    // 設定のない別のスペースは組み込みの初期値(api:write は拒否)
    assert_eq!(post(&other).status.code(), Some(5));
    other_mock.assert_calls(0);
}

#[test]
fn comment_add_with_attach_denied_without_attachment_write() {
    let home = TestHome::new("comment_add_with_attach_denied_without_attachment_write");
    home.write_global_config(
        "permissions = [\"issue:read\", \"issue:write\", \"comment:read\", \"comment:write\", \"attachment:read\"]\n",
    );
    let server = common::start_mock_server();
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
    let server = common::start_mock_server();
    home.write_global_config(&format!(
        "permissions = [\"issue:read\", \"comment:read\", \"attachment:read\"]\n[spaces.\"{}\"]\nprojects.SECOND.permissions = []\n",
        common::host(&server)
    ));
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
    assert!(!output_dir.exists());
}

#[test]
fn issue_export_no_attachments_does_not_require_attachment_read() {
    let home = TestHome::new("issue_export_no_attachments_does_not_require_attachment_read");
    home.write_global_config("permissions = [\"issue:read\", \"comment:read\"]\n");
    let server = common::start_mock_server();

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
    let server = common::start_mock_server();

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
    home.write_global_config(
        "permissions = [\"issue:read\", \"issue:write\", \"comment:read\", \"comment:write\", \"attachment:read\", \"attachment:write\"]\n",
    );
    // ローカルは読み取りだけに絞る(積集合で issue:write は失われる)
    let repo = LocalRepo::new(
        &home,
        "intersection",
        "permissions = [\"issue:read\", \"comment:read\", \"attachment:read\"]\n",
    );
    let server = common::start_mock_server();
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

/// `issue create --parent` は親課題の取得(書き込みに伴う内部の読み取り)を
/// 検査なしで行うため、親のプロジェクトに issue:read がなくても、
/// 対象プロジェクトの issue:write だけで成功する。
#[test]
fn issue_create_with_parent_in_other_project_succeeds_with_write_only() {
    let home = TestHome::new("issue_create_with_parent_in_other_project_succeeds_with_write_only");
    let server = common::start_mock_server();
    home.write_global_config(&format!(
        "permissions = []\n[spaces.\"{}\"]\nprojects.TARGET.permissions = [\"issue:write\"]\n",
        common::host(&server)
    ));

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/TARGET")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!({"id": 1, "projectKey": "TARGET", "name": "Target", "textFormattingRule": "markdown"}));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/projects/TARGET/issueTypes")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!([{ "id": 1, "name": "タスク" }]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/priorities")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!([{ "id": 3, "name": "中" }]));
    });
    // 親課題(別プロジェクト、issue:read なし)の取得は検査なしで許される
    let parent_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PARENT-1")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_json("PARENT-1", 100, 2));
    });
    let create_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/issues")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("projectId", "1")
            .form_urlencoded_tuple("parentIssueId", "100");
        then.status(200).json_body(issue_json("TARGET-1", 99, 1));
    });

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "create",
            "--project",
            "TARGET",
            "--type",
            "タスク",
            "--summary",
            "新機能",
            "--parent",
            "PARENT-1",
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
    parent_mock.assert();
    create_mock.assert();
}

/// `issue update --parent` も同様に、対象プロジェクトの issue:write だけで
/// 別プロジェクトの親課題を参照できる。
#[test]
fn issue_update_with_parent_in_other_project_succeeds_with_write_only() {
    let home = TestHome::new("issue_update_with_parent_in_other_project_succeeds_with_write_only");
    let server = common::start_mock_server();
    home.write_global_config(&format!(
        "permissions = []\n[spaces.\"{}\"]\nprojects.TARGET.permissions = [\"issue:write\"]\n",
        common::host(&server)
    ));

    let parent_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PARENT-1")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_json("PARENT-1", 100, 2));
    });
    let update_mock = server.mock(|when, then| {
        when.method(PATCH)
            .path("/api/v2/issues/TARGET-1")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("summary", "新しい件名")
            .form_urlencoded_tuple("parentIssueId", "100");
        then.status(200).json_body(issue_json("TARGET-1", 1, 1));
    });

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "update",
            "TARGET-1",
            "--summary",
            "新しい件名",
            "--parent",
            "PARENT-1",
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
    parent_mock.assert();
    update_mock.assert();
}

/// `issue attach add` は添付一覧の取得(書き込みに伴う内部の読み取り)を
/// 検査なしで行うため、attachment:read なしでも attachment:write だけで成功する。
#[test]
fn issue_attach_add_succeeds_with_attachment_write_only() {
    let home = TestHome::new("issue_attach_add_succeeds_with_attachment_write_only");
    let server = common::start_mock_server();
    home.write_global_config(&format!(
        "permissions = []\n[spaces.\"{}\"]\nprojects.PROJ.permissions = [\"attachment:write\"]\n",
        common::host(&server)
    ));

    let file_path = home.0.join("upload.txt");
    std::fs::write(&file_path, b"hello").unwrap();

    // 既存添付の一覧取得(attachment:read なしでも呼ばれる)
    let list_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-1/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });
    let upload_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/api/v2/space/attachment")
            .query_param("apiKey", "test-key");
        then.status(200)
            .json_body(json!({"id": 999, "name": "upload.txt", "size": 5}));
    });
    let update_mock = server.mock(|when, then| {
        when.method(PATCH)
            .path("/api/v2/issues/PROJ-1")
            .query_param("apiKey", "test-key")
            .form_urlencoded_tuple("attachmentId[]", "999");
        then.status(200).json_body({
            let mut issue = issue_json("PROJ-1", 1, 1);
            issue["attachments"] = json!([{"id": 999, "name": "upload.txt", "size": 5}]);
            issue
        });
    });

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "attach",
            "add",
            "PROJ-1",
            file_path.to_str().unwrap(),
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
    list_mock.assert();
    upload_mock.assert();
    update_mock.assert();
}

/// 権限がないコマンドは、API を一切呼ばずに `permission_denied`(終了コード 5)
/// で拒否されることを、コマンドと必要な権限の組ごとに確かめる。
#[test]
fn commands_are_denied_without_calling_api_when_permission_is_missing() {
    let home = TestHome::new("commands_are_denied_without_calling_api_when_permission_is_missing");
    let repo = LocalRepo::new(&home, "deny_all", "permissions = []\n");
    let server = common::start_mock_server();
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });

    let attach_file = home.0.join("upload.txt");
    std::fs::write(&attach_file, b"hello").unwrap();
    let attach_file = attach_file.to_str().unwrap().to_string();
    let download_dir = home.0.join("downloads");
    let download_dir = download_dir.to_str().unwrap().to_string();

    let cases: Vec<(&str, Vec<String>, &str)> = vec![
        (
            "issue list",
            vec!["issue", "list", "--project", "PROJ"]
                .into_iter()
                .map(String::from)
                .collect(),
            "issue:read",
        ),
        (
            "issue view",
            vec!["issue", "view", "PROJ-1"]
                .into_iter()
                .map(String::from)
                .collect(),
            "issue:read",
        ),
        (
            "issue create",
            vec![
                "issue",
                "create",
                "--project",
                "PROJ",
                "--type",
                "タスク",
                "--summary",
                "件名",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            "issue:write",
        ),
        (
            "issue comment list",
            vec!["issue", "comment", "list", "PROJ-1"]
                .into_iter()
                .map(String::from)
                .collect(),
            "comment:read",
        ),
        (
            "issue attach list",
            vec!["issue", "attach", "list", "PROJ-1"]
                .into_iter()
                .map(String::from)
                .collect(),
            "attachment:read",
        ),
        (
            "issue attach download",
            vec![
                "issue",
                "attach",
                "download",
                "PROJ-1",
                "--all",
                "-o",
                &download_dir,
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            "attachment:read",
        ),
        (
            "issue comment edit",
            vec!["issue", "comment", "edit", "PROJ-1", "10", "--body", "本文"]
                .into_iter()
                .map(String::from)
                .collect(),
            "comment:write",
        ),
        (
            "issue attach add",
            vec!["issue", "attach", "add", "PROJ-1", &attach_file]
                .into_iter()
                .map(String::from)
                .collect(),
            "attachment:write",
        ),
    ];

    for (name, args, permission) in cases {
        let mut full_args = vec!["--json".to_string()];
        full_args.extend(args);

        let output = baloma(&home)
            .current_dir(&repo.0)
            .args(&full_args)
            .env("BALOMA_SPACE_URL", server.base_url())
            .env("BALOMA_API_KEY", "test-key")
            .output()
            .unwrap();

        assert_eq!(
            output.status.code(),
            Some(5),
            "{name}: stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        let error = parse_error(&output);
        assert_eq!(error["error"]["code"], "permission_denied", "{name}");
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .contains(permission),
            "{name}: message did not mention {permission}"
        );
    }

    catch_all.assert_calls(0);
}

#[test]
fn issue_export_permission_denied_reports_all_keys_as_pending() {
    let home = TestHome::new("issue_export_permission_denied_reports_all_keys_as_pending");
    let server = common::start_mock_server();
    home.write_global_config(&format!(
        "permissions = [\"issue:read\", \"comment:read\", \"attachment:read\"]\n[spaces.\"{}\"]\nprojects.SECOND.permissions = []\n",
        common::host(&server)
    ));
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
    assert_eq!(error["error"]["details"]["replacedIssueKeys"], json!([]));
    assert_eq!(
        error["error"]["details"]["pendingIssueKeys"],
        json!(["FIRST-1", "SECOND-1"])
    );
    catch_all.assert_calls(0);
}
