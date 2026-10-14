#![allow(clippy::unwrap_used)]

use serde_json::Value;

const GLOBAL_CONFIG: &str = "permissions = [\"issue:read\"]\n";

struct Edit {
    output: std::process::Output,
    dir: tempfile::TempDir,
}

impl Edit {
    fn global_config(&self) -> std::path::PathBuf {
        self.dir.path().join("config/baloma/config.toml")
    }
}

/// 非端末で実行する `permission edit`。設定ディレクトリは実行環境のものを使わない。
fn run_edit(args: &[&str]) -> Edit {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    let config = dir.path().join("config/baloma/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, GLOBAL_CONFIG).unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baloma"))
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join("config"))
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .env("XDG_STATE_HOME", dir.path().join("state"))
        .env_remove("BALOMA_API_KEY")
        .env_remove("BALOMA_SPACE_URL")
        .args(["permission", "edit"])
        .args(args)
        .output()
        .unwrap();
    Edit { output, dir }
}

#[test]
fn permission_edit_requires_a_terminal() {
    let edit = run_edit(&["MYAPP", "--local"]);
    let output = &edit.output;

    assert_eq!(output.status.code(), Some(5));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    assert!(stderr.contains("端末"), "stderr: {stderr}");
    assert!(!stderr.contains("toml"));
    // 何も書き換えない
    assert!(!edit.dir.path().join(".baloma.toml").exists());
    assert_eq!(
        std::fs::read_to_string(edit.global_config()).unwrap(),
        GLOBAL_CONFIG
    );
}

#[test]
fn permission_edit_json_error_has_terminal_required_code() {
    let edit = run_edit(&["--json"]);

    assert_eq!(edit.output.status.code(), Some(5));
    assert!(edit.output.stdout.is_empty());
    let body: Value = serde_json::from_slice(&edit.output.stderr).unwrap();
    assert_eq!(body["error"]["code"], "terminal_required");
}

#[test]
fn permission_edit_with_space_requires_a_terminal() {
    let edit = run_edit(&["default", "--space", "https://acme.backlog.jp/", "--global"]);
    assert_eq!(edit.output.status.code(), Some(5));
    assert_eq!(
        std::fs::read_to_string(edit.global_config()).unwrap(),
        GLOBAL_CONFIG
    );
}

#[test]
fn permission_edit_rejects_invalid_target_and_conflicting_flags() {
    assert_eq!(run_edit(&["myapp-!"]).output.status.code(), Some(2));
    assert_eq!(
        run_edit(&["--global", "--local"]).output.status.code(),
        Some(2)
    );
}
