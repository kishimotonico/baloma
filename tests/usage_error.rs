#![allow(clippy::unwrap_used)]

use serde_json::Value;

/// テストごとに独立した設定・キャッシュ用のホームディレクトリ。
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
    cmd.env("HOME", &home.0)
        .env("XDG_CONFIG_HOME", home.0.join("config"))
        .env("XDG_CACHE_HOME", home.0.join("cache"))
        .env("XDG_STATE_HOME", home.0.join("state"))
        .env("APPDATA", home.0.join("roaming"))
        .env("LOCALAPPDATA", home.0.join("local"))
        .env_remove("BALOMA_DEFAULT_PROJECT");
    cmd
}

#[test]
fn unknown_flag_with_json_returns_usage_error_envelope() {
    let home = TestHome::new("unknown_flag_with_json_returns_usage_error_envelope");
    let output = baloma(&home)
        .args(["--json", "issue", "list", "--nonexistent"])
        .output()
        .expect("baloma を実行できません");

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty(), "stdout: {:?}", output.stdout);

    let stderr = String::from_utf8(output.stderr).expect("stderr が UTF-8 ではありません");
    let json: Value = serde_json::from_str(stderr.trim()).expect("stderr が JSON ではありません");

    assert_eq!(json["error"]["code"], "usage_error");
    assert!(
        json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--nonexistent")
    );
    assert!(json["error"]["hint"].as_str().unwrap().contains("--help"));
}

#[test]
fn unknown_flag_without_json_uses_clap_human_output() {
    let home = TestHome::new("unknown_flag_without_json_uses_clap_human_output");
    let output = baloma(&home)
        .args(["issue", "list", "--nonexistent"])
        .output()
        .expect("baloma を実行できません");

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty(), "stdout: {:?}", output.stdout);

    let stderr = String::from_utf8(output.stderr).expect("stderr が UTF-8 ではありません");
    assert!(stderr.contains("--nonexistent"));
    // clap 既定の人間向け出力のままで、JSON エンベロープにはしない
    assert!(!stderr.trim_start().starts_with('{'));
}

#[test]
fn help_flag_exits_zero_regardless_of_json_handling_changes() {
    let home = TestHome::new("help_flag_exits_zero_regardless_of_json_handling_changes");
    let output = baloma(&home)
        .args(["--help"])
        .output()
        .expect("baloma を実行できません");

    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty(), "stderr: {:?}", output.stderr);
}

#[test]
fn json_flag_after_double_dash_is_not_treated_as_json_output() {
    let home = TestHome::new("json_flag_after_double_dash_is_not_treated_as_json_output");
    // `issue view` は課題キーを1つだけ取るので、`--` の後ろの余分な位置引数がエラーになる。
    // ここでの `--json` は値として渡されているだけで、--json オプションとしては扱われない。
    let output = baloma(&home)
        .args(["issue", "view", "--", "PROJ-1", "--json"])
        .output()
        .expect("baloma を実行できません");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr が UTF-8 ではありません");
    assert!(!stderr.trim_start().starts_with('{'));
}

#[test]
fn parse_failure_is_recorded_in_the_log_file() {
    let home = TestHome::new("parse_failure_is_recorded_in_the_log_file");
    let output = baloma(&home)
        .args(["--json", "issue", "list", "--nonexistent"])
        .output()
        .expect("baloma を実行できません");
    assert_eq!(output.status.code(), Some(2));

    let log_dir = home.0.join("state/baloma/logs");
    let entries: Vec<_> = std::fs::read_dir(&log_dir)
        .expect("ログディレクトリが作られていません")
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(entries.len(), 1, "ログファイルが1つできているはず");

    let content = std::fs::read_to_string(entries[0].path()).unwrap();
    assert!(
        content.contains("\"code\":\"usage_error\""),
        "content: {content}"
    );
}
