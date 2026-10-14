#![allow(clippy::unwrap_used)]

use serde_json::json;

struct TestHome(std::path::PathBuf);

impl TestHome {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("baloma-it-{}-{}", std::process::id(), label));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("テスト用ディレクトリを作成できません");
        Self(dir)
    }

    fn log_dir(&self) -> std::path::PathBuf {
        self.0.join("state/baloma/logs")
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

fn write_sample_logs(log_dir: &std::path::Path) {
    std::fs::create_dir_all(log_dir).unwrap();
    let today = jiff::Zoned::now().date().to_string();
    let log_path = log_dir.join(format!("baloma-{today}.log"));
    let ts = jiff::Zoned::now().timestamp().to_string();
    let lines = [
        json!({
            "timestamp": ts,
            "level": "INFO",
            "spans": [{"name": "invocation", "id": "a1b2c3d4", "command": "issue list"}],
            "target": "baloma::client",
            "message": "HTTP request",
            "space": "acme.backlog.jp",
            "method": "GET",
            "path": "/api/v2/issues",
            "status": 200,
            "elapsed_ms": 120,
        })
        .to_string(),
        json!({
            "timestamp": ts,
            "level": "WARN",
            "spans": [{"name": "invocation", "id": "a1b2c3d4", "command": "issue list"}],
            "target": "baloma::client",
            "message": "HTTP request failed",
            "space": "acme.backlog.jp",
            "method": "GET",
            "path": "/api/v2/issues",
            "elapsed_ms": 50,
            "error": "network error",
        })
        .to_string(),
        json!({
            "timestamp": ts,
            "level": "INFO",
            "spans": [{"name": "invocation", "id": "e5f6a7b8", "command": "auth status"}],
            "target": "baloma::client",
            "message": "HTTP request",
            "method": "GET",
            "path": "/api/v2/users/myself",
            "status": 429,
            "elapsed_ms": 30,
        })
        .to_string(),
        json!({
            "timestamp": ts,
            "level": "INFO",
            "spans": [{"name": "invocation", "id": "c9d0e1f2", "command": "issue list"}],
            "target": "baloma::client",
            "message": "HTTP request",
            "space": "example.backlog.com",
            "method": "GET",
            "path": "/api/v2/issues",
            "status": 200,
            "elapsed_ms": 40,
        })
        .to_string(),
    ];
    std::fs::write(log_path, format!("{}\n", lines.join("\n"))).unwrap();
}

#[test]
fn stats_text_output() {
    let home = TestHome::new("stats_text_output");
    write_sample_logs(&home.log_dir());

    let output = baloma(&home).args(["stats"]).output().unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = "\
スペース: acme.backlog.jp
総リクエスト数: 2
コマンド別:
  issue list: 2
HTTPステータス別:
  200: 1
  error: 1

スペース: example.backlog.com
総リクエスト数: 1
コマンド別:
  issue list: 1
HTTPステータス別:
  200: 1

スペース: 不明
総リクエスト数: 1
コマンド別:
  auth status: 1
HTTPステータス別:
  429 (レートリミット): 1
";
    assert_eq!(stdout, expected);
}

#[test]
fn stats_json_output() {
    let home = TestHome::new("stats_json_output");
    write_sample_logs(&home.log_dir());

    let output = baloma(&home).args(["stats", "--json"]).output().unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).unwrap();
    assert_eq!(
        parsed["data"],
        json!({
            "spaces": [
                {
                    "space": "acme.backlog.jp",
                    "totalRequests": 2,
                    "byCommand": {"issue list": 2},
                    "byStatus": {"200": 1, "error": 1},
                },
                {
                    "space": "example.backlog.com",
                    "totalRequests": 1,
                    "byCommand": {"issue list": 1},
                    "byStatus": {"200": 1},
                },
                {
                    "space": null,
                    "totalRequests": 1,
                    "byCommand": {"auth status": 1},
                    "byStatus": {"429": 1},
                },
            ]
        })
    );
}

#[test]
fn stats_empty_logs() {
    let home = TestHome::new("stats_empty_logs");
    std::fs::create_dir_all(home.log_dir()).unwrap();

    let output = baloma(&home).args(["stats"]).output().unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("集計対象のリクエストログがありません"));
}

#[test]
fn stats_invalid_since() {
    let home = TestHome::new("stats_invalid_since");

    let output = baloma(&home)
        .args(["stats", "--since", "not-a-duration"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("期間の書式が不正です"));
    assert!(stderr.contains("7d、24h、90m"));
}
