#![allow(clippy::unwrap_used)]

mod common;

use common::{TestHome, baloma};
use serde_json::Value;

const GLOBAL_CONFIG: &str = "permissions = [\"issue:read\"]\n";

struct Edit {
    output: std::process::Output,
    home: TestHome,
}

/// 非端末で実行する `permission edit`。`.git` を置いて `.baloma.toml` の探索境界をホームに固定する。
fn run_edit(label: &str, args: &[&str]) -> Edit {
    let home = TestHome::new(label);
    std::fs::create_dir_all(home.0.join(".git")).unwrap();
    home.write_global_config(GLOBAL_CONFIG);

    let output = baloma(&home)
        .args(["permission", "edit"])
        .args(args)
        .output()
        .unwrap();
    Edit { output, home }
}

#[test]
fn permission_edit_requires_a_terminal() {
    let edit = run_edit("perm_edit_terminal", &["MYAPP", "--local"]);
    let output = &edit.output;

    assert_eq!(output.status.code(), Some(5));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    assert!(stderr.contains("端末"), "stderr: {stderr}");
    assert!(!stderr.contains("toml"));
    // 何も書き換えない
    assert!(!edit.home.0.join(".baloma.toml").exists());
    assert_eq!(
        std::fs::read_to_string(edit.home.global_config_path()).unwrap(),
        GLOBAL_CONFIG
    );
}

#[test]
fn permission_edit_json_error_has_terminal_required_code() {
    let edit = run_edit("perm_edit_json", &["--json"]);

    assert_eq!(edit.output.status.code(), Some(5));
    assert!(edit.output.stdout.is_empty());
    let body: Value = serde_json::from_slice(&edit.output.stderr).unwrap();
    assert_eq!(body["error"]["code"], "terminal_required");
}

#[test]
fn permission_edit_with_space_requires_a_terminal() {
    let edit = run_edit(
        "perm_edit_space",
        &["default", "--space", "https://acme.backlog.jp/", "--global"],
    );
    assert_eq!(edit.output.status.code(), Some(5));
    assert_eq!(
        std::fs::read_to_string(edit.home.global_config_path()).unwrap(),
        GLOBAL_CONFIG
    );
}

#[test]
fn permission_edit_rejects_invalid_target_and_conflicting_flags() {
    assert_eq!(
        run_edit("perm_edit_invalid_target", &["myapp-!"])
            .output
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run_edit("perm_edit_conflicting_flags", &["--global", "--local"])
            .output
            .status
            .code(),
        Some(2)
    );
}
