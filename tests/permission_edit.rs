use serde_json::Value;

/// 非端末で実行する `permission edit`。設定ディレクトリは実行環境のものを使わない。
fn run_edit(label: &str, args: &[&str]) -> (std::process::Output, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("baloma-it-edit-{}-{}", std::process::id(), label));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    let config = dir.join("config").join("baloma").join("config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[permissions]\ndefault = [\"issue:read\"]\n").unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baloma"))
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env_remove("BALOMA_API_KEY")
        .env_remove("BALOMA_SPACE_URL")
        .args(["permission", "edit"])
        .args(args)
        .output()
        .unwrap();
    (output, dir)
}

#[test]
fn permission_edit_requires_a_terminal() {
    let (output, dir) = run_edit("text", &["MYAPP", "--local"]);

    assert_eq!(output.status.code(), Some(5));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("端末"), "stderr: {stderr}");
    assert!(!stderr.contains("toml"));
    // 何も書き換えない
    assert!(!dir.join(".baloma.toml").exists());
    assert_eq!(
        std::fs::read_to_string(dir.join("config/baloma/config.toml")).unwrap(),
        "[permissions]\ndefault = [\"issue:read\"]\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn permission_edit_json_error_has_terminal_required_code() {
    let (output, dir) = run_edit("json", &["--json"]);

    assert_eq!(output.status.code(), Some(5));
    assert!(output.stdout.is_empty());
    let body: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(body["error"]["code"], "terminal_required");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn permission_edit_rejects_invalid_target_and_conflicting_flags() {
    let (output, dir) = run_edit("usage", &["myapp-!"]);
    assert_eq!(output.status.code(), Some(2));
    let (output2, _) = run_edit("usage2", &["--global", "--local"]);
    assert_eq!(output2.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(dir);
}
