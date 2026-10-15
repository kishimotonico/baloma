#![allow(clippy::unwrap_used)]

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

    fn write_global_config(&self, content: &str) {
        let path = self.global_config_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn write_credentials(&self, content: &str) {
        let path = self
            .0
            .join("config")
            .join("baloma")
            .join("credentials.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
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
        .env_remove("BALOMA_API_KEY")
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE");
    cmd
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

    fn local_config_path(&self) -> std::path::PathBuf {
        self.0.join(".baloma.toml")
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const GLOBAL_CONFIG: &str = r#"
permissions = ["issue:read", "issue:write", "comment:read", "api:read"]

[spaces."acme.backlog.jp"]
projects.INFRA.permissions = ["issue:read"]
"#;

const LOCAL_CONFIG: &str = r#"
permissions = ["issue:read", "issue:write", "comment:read", "comment:write"]
"#;

fn run(home: &TestHome, work: &WorkDir, args: &[&str]) -> std::process::Output {
    baloma(home)
        .current_dir(&work.0)
        .args(args)
        .output()
        .unwrap()
}

fn stdout_of(output: &std::process::Output) -> String {
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn permission_show_prints_paths_and_tables() {
    let home = TestHome::new("perm_show_text");
    let work = WorkDir::new("perm_show_text");
    home.write_global_config(GLOBAL_CONFIG);
    std::fs::write(work.local_config_path(), LOCAL_CONFIG).unwrap();

    let stdout = stdout_of(&run(&home, &work, &["permission", "show"]));
    let lines: Vec<&str> = stdout.lines().collect();

    assert_eq!(
        lines[0],
        format!("グローバル設定: {}", home.global_config_path().display())
    );
    assert_eq!(
        lines[1],
        format!("ローカル設定: {}", work.local_config_path().display())
    );
    assert_eq!(lines[2], "");
    // 全体の既定の表が冒頭に1つ
    assert_eq!(lines[3], "全体の既定");
    assert!(lines[4].ends_with("グローバル  ローカル  有効"));
    assert!(lines[5].starts_with("  issue:read"));
    assert!(lines.contains(&"acme.backlog.jp: 既定"));
    assert!(lines.contains(&"acme.backlog.jp: INFRA"));
    // 色は端末でないので付かない
    assert!(!stdout.contains('\u{1b}'));

    // 全体の既定: グローバルは api:read だけ許可、ローカルは api を許可しないので有効は ✗
    let api_read = lines.iter().find(|l| l.starts_with("  api:read")).unwrap();
    assert_eq!(api_read.matches('✓').count(), 1);
    assert_eq!(api_read.matches('✗').count(), 2);

    // スペースの既定: どちらの層も全体の既定を使う
    let space = lines
        .iter()
        .position(|l| *l == "acme.backlog.jp: 既定")
        .unwrap();
    assert_eq!(
        lines[space + 10],
        "  グローバル・ローカルは全体の既定を使用"
    );

    // INFRA: グローバルは個別設定、ローカルは全体の既定から
    let infra = lines
        .iter()
        .position(|l| *l == "acme.backlog.jp: INFRA")
        .unwrap();
    assert!(lines[infra + 1].ends_with("グローバル  ローカル  有効"));
    assert_eq!(lines[infra + 8], "  ローカルは全体の既定を使用");
    assert!(!lines[infra..].iter().any(|l| l.contains("api:")));
    assert!(!stdout.contains('·'));
}

#[test]
fn permission_show_lists_spaces_from_credentials_without_settings() {
    let home = TestHome::new("perm_show_credentials");
    let work = WorkDir::new("perm_show_credentials");
    home.write_global_config(GLOBAL_CONFIG);
    home.write_credentials(
        "[spaces.\"myco.backlog.com\"]\napi_key = \"xxxx\"\n[spaces.\"acme.backlog.jp\"]\napi_key = \"yyyy\"\n",
    );

    let stdout = stdout_of(&run(&home, &work, &["permission", "show"]));

    let headings: Vec<&str> = stdout
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with(' '))
        .collect();
    assert_eq!(
        &headings[2..],
        [
            "全体の既定",
            "acme.backlog.jp: 既定",
            "acme.backlog.jp: INFRA",
            "myco.backlog.com: 既定",
        ]
    );
    // API キーは表示しない
    assert!(!stdout.contains("xxxx") && !stdout.contains("yyyy"));
}

#[test]
fn permission_show_lists_spaces_with_only_done_statuses() {
    let home = TestHome::new("perm_show_done_only");
    let work = WorkDir::new("perm_show_done_only");
    home.write_global_config("[spaces.\"acme.backlog.jp\"]\ndone_statuses = [\"完了\"]\n");
    std::fs::write(
        work.local_config_path(),
        "[spaces.\"myco.backlog.com\"]\ndone_statuses = []\n",
    )
    .unwrap();

    let stdout = stdout_of(&run(&home, &work, &["permission", "show"]));

    let headings: Vec<&str> = stdout
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with(' '))
        .collect();
    assert_eq!(
        &headings[2..],
        [
            "全体の既定",
            "acme.backlog.jp: 既定",
            "myco.backlog.com: 既定"
        ]
    );
}

#[test]
fn permission_show_rejects_old_format_config() {
    let home = TestHome::new("perm_show_legacy");
    let work = WorkDir::new("perm_show_legacy");
    home.write_global_config("[permissions]\ndefault = [\"issue:read\"]\n");

    let output = run(&home, &work, &["permission", "show"]);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("旧形式"), "stderr: {stderr}");
    assert!(output.stdout.is_empty());
}

#[test]
fn permission_show_marks_unrestricted_local_layer() {
    let home = TestHome::new("perm_show_unrestricted");
    let work = WorkDir::new("perm_show_unrestricted");
    home.write_global_config(GLOBAL_CONFIG);

    let stdout = stdout_of(&run(&home, &work, &["permission", "show"]));

    assert!(stdout.contains("ローカル設定: なし"));
    let infra = stdout
        .lines()
        .position(|l| l == "acme.backlog.jp: INFRA")
        .unwrap();
    let rows: Vec<&str> = stdout.lines().skip(infra + 2).take(6).collect();
    assert!(rows.iter().all(|row| row.contains('·')));
}

#[test]
fn permission_show_works_without_any_config_or_credentials() {
    let home = TestHome::new("perm_show_empty");
    let work = WorkDir::new("perm_show_empty");

    let stdout = stdout_of(&run(&home, &work, &["permission", "show"]));

    assert!(stdout.starts_with("グローバル設定: なし\nローカル設定: なし\n\n全体の既定\n"));
}

#[test]
fn permission_show_json_lists_layers_per_target() {
    let home = TestHome::new("perm_show_json");
    let work = WorkDir::new("perm_show_json");
    home.write_global_config(GLOBAL_CONFIG);
    std::fs::write(work.local_config_path(), LOCAL_CONFIG).unwrap();

    let stdout = stdout_of(&run(&home, &work, &["permission", "show", "--json"]));
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let data = &parsed["data"];

    assert_eq!(
        data["globalConfigPath"],
        json!(home.global_config_path().display().to_string())
    );
    assert_eq!(
        data["localConfigPath"],
        json!(work.local_config_path().display().to_string())
    );

    let targets = data["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 3);
    assert_eq!(
        targets[0],
        json!({
            "space": null,
            "project": null,
            "global": {
                "permissions": ["issue:read", "issue:write", "comment:read", "api:read"],
                "source": "common",
            },
            "local": {
                "permissions": ["issue:read", "issue:write", "comment:read", "comment:write"],
                "source": "common",
            },
            "effective": ["issue:read", "issue:write", "comment:read"],
        })
    );
    assert_eq!(
        targets[1],
        json!({
            "space": "acme.backlog.jp",
            "project": null,
            "global": {
                "permissions": ["issue:read", "issue:write", "comment:read", "api:read"],
                "source": "common",
            },
            "local": {
                "permissions": ["issue:read", "issue:write", "comment:read", "comment:write"],
                "source": "common",
            },
            "effective": ["issue:read", "issue:write", "comment:read"],
        })
    );
    assert_eq!(
        targets[2],
        json!({
            "space": "acme.backlog.jp",
            "project": "INFRA",
            "global": { "permissions": ["issue:read"], "source": "project" },
            "local": {
                "permissions": ["issue:read", "issue:write", "comment:read", "comment:write"],
                "source": "common",
            },
            "effective": ["issue:read"],
        })
    );
}

#[test]
fn permission_show_json_uses_null_and_builtin_without_config() {
    let home = TestHome::new("perm_show_json_none");
    let work = WorkDir::new("perm_show_json_none");

    let stdout = stdout_of(&run(&home, &work, &["permission", "show", "--json"]));
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let data = &parsed["data"];

    assert_eq!(data["globalConfigPath"], json!(null));
    assert_eq!(data["localConfigPath"], json!(null));
    let targets = data["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0]["space"], json!(null));
    assert_eq!(targets[0]["project"], json!(null));
    assert_eq!(targets[0]["global"]["source"], json!("builtin"));
    assert_eq!(targets[0]["local"], json!(null));
    assert_eq!(
        targets[0]["effective"],
        json!([
            "issue:read",
            "issue:write",
            "comment:read",
            "comment:write",
            "attachment:read",
            "attachment:write",
            "api:read",
        ])
    );
}

#[test]
fn permission_show_space_limits_output_to_one_space() {
    let home = TestHome::new("perm_show_space");
    let work = WorkDir::new("perm_show_space");
    home.write_global_config(GLOBAL_CONFIG);
    home.write_credentials("[spaces.\"myco.backlog.com\"]\napi_key = \"xxxx\"\n");

    let stdout = stdout_of(&run(
        &home,
        &work,
        &["permission", "show", "--space", "https://Acme.backlog.jp/"],
    ));
    let headings: Vec<&str> = stdout
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with(' '))
        .collect();
    assert_eq!(
        &headings[2..],
        ["acme.backlog.jp: 既定", "acme.backlog.jp: INFRA"]
    );
}

#[test]
fn permission_show_space_accepts_unauthenticated_space_in_json() {
    let home = TestHome::new("perm_show_space_json");
    let work = WorkDir::new("perm_show_space_json");
    home.write_global_config(GLOBAL_CONFIG);

    let stdout = stdout_of(&run(
        &home,
        &work,
        &[
            "permission",
            "show",
            "--space",
            "other.backlog.com",
            "--json",
        ],
    ));
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let targets = body["data"]["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0]["space"], "other.backlog.com");
    assert_eq!(targets[0]["project"], json!(null));
    assert_eq!(targets[0]["global"]["source"], "common");
}

#[test]
fn permission_show_space_rejects_http_url() {
    let home = TestHome::new("perm_show_space_http");
    let work = WorkDir::new("perm_show_space_http");
    let output = run(
        &home,
        &work,
        &["permission", "show", "--space", "http://acme.backlog.jp"],
    );
    assert_eq!(output.status.code(), Some(2));
}
