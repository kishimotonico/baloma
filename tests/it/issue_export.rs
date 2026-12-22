use crate::common::{self, TestHome, baloma};
use httpmock::prelude::*;
use serde_json::json;

fn issue_body_for(key: &str, id: u64) -> serde_json::Value {
    json!({
        "id": id,
        "projectId": 1,
        "issueKey": key,
        "summary": "ログイン画面のエラー",
        "description": "本番環境でログイン時に 500 エラーが発生する。",
        "issueType": { "id": 1, "name": "バグ" },
        "status": { "id": 2, "projectId": 1, "name": "処理中" },
        "priority": { "id": 2, "name": "高" },
        "assignee": { "id": 2, "userId": "yamada", "name": "山田太郎" },
        "dueDate": "2026-09-30T00:00:00Z",
        "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        "created": "2026-07-23T06:10:15Z",
        "updatedUser": { "id": 1, "userId": "admin", "name": "admin" },
        "updated": "2026-07-30T08:09:49Z",
    })
}

fn issue_body() -> serde_json::Value {
    issue_body_for("PROJ-123", 1)
}

fn comments_body() -> serde_json::Value {
    json!([
        {
            "id": 67889,
            "content": "ログを確認しました。DB 接続エラーのようです。",
            "createdUser": { "id": 2, "userId": "sato", "name": "佐藤花子" },
            "created": "2026-07-29T10:15:06Z",
            "updated": "2026-07-29T10:15:06Z",
        },
        {
            "id": 67890,
            "content": "修正版の設計を添付します。",
            "changeLog": [{
                "field": "attachment",
                "newValue": "design.txt",
                "originalValue": null,
                "attachmentInfo": { "id": 12347, "name": "design.txt" }
            }],
            "createdUser": { "id": 2, "userId": "yamada", "name": "山田太郎" },
            "created": "2026-07-30T14:02:31Z",
            "updated": "2026-07-30T14:02:31Z",
        },
        {
            "id": 67891,
            "content": null,
            "changeLog": [{
                "field": "status",
                "newValue": "処理中",
                "originalValue": "未対応"
            }],
            "createdUser": { "id": 2, "userId": "yamada", "name": "山田太郎" },
            "created": "2026-07-31T08:00:00Z",
            "updated": "2026-07-31T08:00:00Z",
        },
    ])
}

fn attachments_body() -> serde_json::Value {
    json!([
        {
            "id": 12345,
            "name": "画面設計.png",
            "size": 100,
            "created": "2014-10-28T09:24:43Z",
            "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        },
        {
            "id": 12347,
            "name": "修正案.png",
            "size": 200,
            "created": "2014-10-29T10:00:00Z",
            "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        },
    ])
}

#[cfg(unix)]
fn mock_issue_without_attachments(server: &MockServer, key: &str, id: u64) {
    server.mock(|when, then| {
        when.method(GET)
            .path(format!("/api/v2/issues/{key}"))
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body_for(key, id));
    });

    server.mock(|when, then| {
        when.method(GET)
            .path(format!("/api/v2/issues/{key}/comments"))
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });
}

#[test]
fn export_full_issue_with_attachments() {
    let home = TestHome::new("export_full");
    let server = common::start_mock_server();
    let output_dir = home.path().join("export");

    let issue_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body());
    });

    let comments_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key")
            .query_param("order", "asc")
            .query_param("count", "100");
        then.status(200).json_body(comments_body());
    });

    let attachments_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(attachments_body());
    });

    let download_12345 = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12345")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header(
                "content-disposition",
                "attachment; filename=\"画面設計.png\"",
            )
            .body("png-data-1");
    });

    let download_12347 = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12347")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header("content-disposition", "attachment; filename=\"修正案.png\"")
            .body("png-data-2");
    });

    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-123",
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

    let issue_dir = output_dir.join("PROJ-123");
    let issue_md_path = issue_dir.join("issue.md");
    assert!(issue_md_path.exists());
    let issue_md = std::fs::read_to_string(&issue_md_path).unwrap();

    assert!(issue_md.contains("key: PROJ-123"));
    assert!(issue_md.contains("summary: ログイン画面のエラー"));
    assert!(issue_md.contains("due: 2026-09-30"));
    assert!(issue_md.contains("attachments/12345_画面設計.png"));
    assert!(issue_md.contains("<!-- baloma:description -->"));
    assert!(issue_md.contains("本番環境でログイン時に 500 エラーが発生する。"));
    assert!(issue_md.contains("<!-- baloma:comment 1/2 id=67889"));
    assert!(issue_md.contains("ログを確認しました。DB 接続エラーのようです。"));
    assert!(issue_md.contains("attachments=attachments/12347_修正案.png"));
    assert!(!issue_md.contains("id=67891"));
    assert!(!issue_md.contains("attachments_excluded"));

    let att1 = issue_dir.join("attachments/12345_画面設計.png");
    let att2 = issue_dir.join("attachments/12347_修正案.png");
    assert!(att1.exists());
    assert!(att2.exists());
    assert_eq!(std::fs::read(&att1).unwrap(), b"png-data-1");
    assert_eq!(std::fs::read(&att2).unwrap(), b"png-data-2");

    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        parsed["data"][0]["dir"],
        dunce::canonicalize(&issue_dir)
            .unwrap()
            .display()
            .to_string()
    );

    issue_mock.assert();
    comments_mock.assert();
    attachments_mock.assert();
    download_12345.assert();
    download_12347.assert();
}

#[test]
fn export_no_attachments_skips_attachment_api() {
    let home = TestHome::new("export_no_attachments");
    let server = common::start_mock_server();
    let output_dir = home.path().join("export");

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body());
    });

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    let attachments_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-123",
            "--no-attachments",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let issue_md = std::fs::read_to_string(output_dir.join("PROJ-123/issue.md")).unwrap();
    assert!(issue_md.contains("attachments_excluded: true"));
    assert!(!issue_md.contains("attachments:"));
    // 空の attachments/ ディレクトリを残さない
    assert!(!output_dir.join("PROJ-123/attachments").exists());
    attachments_mock.assert_calls(0);
}

#[test]
fn export_download_failure_preserves_previous_output() {
    let home = TestHome::new("export_download_failure");
    let server = common::start_mock_server();
    let output_dir = home.path().join("export");
    let issue_dir = output_dir.join("PROJ-123");
    std::fs::create_dir_all(&issue_dir).unwrap();
    std::fs::write(issue_dir.join("issue.md"), "previous export").unwrap();
    std::fs::write(issue_dir.join("old-file.txt"), "keep me").unwrap();

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body());
    });

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([{
            "id": 12345,
            "name": "design.png",
            "size": 100,
            "created": "2014-10-28T09:24:43Z",
            "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        }]));
    });

    let download_mock = server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12345")
            .query_param("apiKey", "test-key");
        then.status(500).body("internal error");
    });

    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-123",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert_eq!(
        std::fs::read_to_string(issue_dir.join("issue.md")).unwrap(),
        "previous export"
    );
    assert!(issue_dir.join("old-file.txt").exists());
    assert!(!issue_dir.join("attachments").exists());
    download_mock.assert();
}

#[test]
fn export_json_manifest_format() {
    let home = TestHome::new("export_json");
    let server = common::start_mock_server();
    let output_dir = home.path().join("export");

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body());
    });

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-123",
            "--json",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(parsed["meta"]["count"], 1);
    let exports = parsed["data"].as_array().unwrap();
    assert_eq!(exports.len(), 1);
    assert_eq!(exports[0]["issueKey"], "PROJ-123");
    assert!(exports[0].get("key").is_none());
    assert_eq!(exports[0]["space"], common::host(&server));
    assert!(exports[0]["dir"].as_str().unwrap().ends_with("PROJ-123"));
    let files = exports[0]["files"].as_array().unwrap();
    assert!(files.iter().any(|f| f == "issue.md"));
}

#[test]
fn export_replaces_previous_output_completely() {
    let home = TestHome::new("export_replace");
    let output_dir = home.path().join("export");

    // 1回目: 添付2件
    let server1 = common::start_mock_server();

    server1.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body());
    });

    server1.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    server1.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(attachments_body());
    });

    server1.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12345")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header(
                "content-disposition",
                "attachment; filename=\"画面設計.png\"",
            )
            .body("png-data-1");
    });

    server1.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12347")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header("content-disposition", "attachment; filename=\"修正案.png\"")
            .body("png-data-2");
    });

    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-123",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server1.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    let issue_dir = output_dir.join("PROJ-123");
    let att1 = issue_dir.join("attachments/12345_画面設計.png");
    let att2 = issue_dir.join("attachments/12347_修正案.png");
    assert!(att1.exists());
    assert!(att2.exists());

    // 2回目: 添付1件のみ(前回の残骸が残らないこと)
    let server2 = common::start_mock_server();

    server2.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body());
    });

    server2.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/comments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    server2.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([{
            "id": 12345,
            "name": "画面設計.png",
            "size": 100,
            "created": "2014-10-28T09:24:43Z",
            "createdUser": { "id": 1, "userId": "admin", "name": "admin" },
        }]));
    });

    server2.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12345")
            .query_param("apiKey", "test-key");
        then.status(200)
            .header(
                "content-disposition",
                "attachment; filename=\"画面設計.png\"",
            )
            .body("png-data-updated");
    });

    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-123",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server2.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(att1.exists());
    assert!(!att2.exists(), "1回目だけにあった添付が残っている");
    assert_eq!(std::fs::read(&att1).unwrap(), b"png-data-updated");

    let issue_md = std::fs::read_to_string(issue_dir.join("issue.md")).unwrap();
    assert!(issue_md.contains("attachments/12345_画面設計.png"));
    assert!(!issue_md.contains("12347_修正案.png"));
}

#[test]
fn export_replaces_existing_file_with_snapshot_directory() {
    let home = TestHome::new("export_existing_file");
    let server = common::start_mock_server();
    let output_dir = home.path().join("export");
    std::fs::create_dir_all(&output_dir).unwrap();

    // 既存の出力が通常ファイルでも、退避してから新しいスナップショットへ
    // 置き換えられることを確認する。
    std::fs::write(output_dir.join("PROJ-2"), "blocking file").unwrap();

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-1")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body_for("PROJ-1", 1));
    });

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-1/comments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-2")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(issue_body_for("PROJ-2", 2));
    });

    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-2/comments")
            .query_param("apiKey", "test-key");
        then.status(200).json_body(json!([]));
    });

    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-1",
            "PROJ-2",
            "--no-attachments",
            "--json",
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

    let proj1_dir = output_dir.join("PROJ-1");
    assert!(proj1_dir.is_dir());
    let proj1_issue_md = std::fs::read_to_string(proj1_dir.join("issue.md")).unwrap();
    assert!(proj1_issue_md.contains("key: PROJ-1"));

    let proj2_path = output_dir.join("PROJ-2");
    assert!(proj2_path.is_dir());
    assert!(
        std::fs::read_to_string(proj2_path.join("issue.md"))
            .unwrap()
            .contains("key: PROJ-2")
    );
}

#[cfg(unix)]
#[test]
fn export_replace_failure_preserves_previous_output() {
    use std::os::unix::fs::PermissionsExt;

    let home = TestHome::new("export_replace_failure");
    let server = common::start_mock_server();
    let output_dir = home.path().join("export");
    let issue_dir = output_dir.join("PROJ-123");
    std::fs::create_dir_all(&issue_dir).unwrap();
    std::fs::write(issue_dir.join("issue.md"), "previous export").unwrap();
    // 書き込めないディレクトリは別の親へ rename できないので、退避で失敗する
    std::fs::set_permissions(&issue_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    mock_issue_without_attachments(&server, "PROJ-123", 1);

    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-123",
            "--no-attachments",
            "--json",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    std::fs::set_permissions(&issue_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(!output.status.success());
    assert_eq!(
        std::fs::read_to_string(issue_dir.join("issue.md")).unwrap(),
        "previous export"
    );
}

#[cfg(unix)]
#[test]
fn export_partial_replace_failure_reports_replaced_and_pending_keys() {
    use std::os::unix::fs::PermissionsExt;

    let home = TestHome::new("export_partial_replace_failure");
    let server = common::start_mock_server();
    let output_dir = home.path().join("export");
    let pending_dir = output_dir.join("PROJ-2");
    std::fs::create_dir_all(&pending_dir).unwrap();
    std::fs::write(pending_dir.join("issue.md"), "previous export").unwrap();
    std::fs::set_permissions(&pending_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    mock_issue_without_attachments(&server, "PROJ-1", 1);
    mock_issue_without_attachments(&server, "PROJ-2", 2);

    let output = baloma(&home)
        .args([
            "issue",
            "export",
            "PROJ-1",
            "PROJ-2",
            "--no-attachments",
            "--json",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    std::fs::set_permissions(&pending_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(!output.status.success());
    let stderr: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(
        stderr["error"]["details"]["replacedIssueKeys"],
        json!(["PROJ-1"])
    );
    assert_eq!(
        stderr["error"]["details"]["pendingIssueKeys"],
        json!(["PROJ-2"])
    );
    assert!(output_dir.join("PROJ-1/issue.md").is_file());
    assert_eq!(
        std::fs::read_to_string(pending_dir.join("issue.md")).unwrap(),
        "previous export"
    );
}

#[test]
fn export_output_path_is_file_reports_all_keys_as_pending() {
    let home = TestHome::new("export_output_path_is_file");
    let server = common::start_mock_server();
    let catch_all = server.mock(|when, then| {
        when.any_request();
        then.status(500).json_body(json!({"unexpected": true}));
    });
    let output_path = home.path().join("export");
    std::fs::write(&output_path, "not a directory").unwrap();

    let output = baloma(&home)
        .args([
            "--json",
            "issue",
            "export",
            "PROJ-1",
            "PROJ-2",
            "-o",
            output_path.to_str().unwrap(),
        ])
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(stderr["error"]["details"]["replacedIssueKeys"], json!([]));
    assert_eq!(
        stderr["error"]["details"]["pendingIssueKeys"],
        json!(["PROJ-1", "PROJ-2"])
    );
    catch_all.assert_calls(0);
    assert_eq!(
        std::fs::read_to_string(&output_path).unwrap(),
        "not a directory"
    );
}

#[test]
fn export_sanitizes_unusable_file_names() {
    let home = TestHome::new("export_sanitize");
    let server = common::start_mock_server();
    let output_dir = home.path().join("export");

    server.mock(|when, then| {
        when.method(GET).path("/api/v2/issues/PROJ-123");
        then.status(200).json_body(issue_body());
    });
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/issues/PROJ-123/comments");
        then.status(200).json_body(comments_body());
    });
    // 置き換え後の名前が同じになる2件を含む
    server.mock(|when, then| {
        when.method(GET).path("/api/v2/issues/PROJ-123/attachments");
        then.status(200).json_body(json!([
            { "id": 12345, "name": "a?.txt", "size": 5 },
            { "id": 12347, "name": "a*.txt", "size": 6 },
        ]));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12345");
        then.status(200).body("first");
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/api/v2/issues/PROJ-123/attachments/12347");
        then.status(200).body("second");
    });

    let output = baloma(&home)
        .args(["issue", "export", "PROJ-123", "--json", "-o"])
        .arg(&output_dir)
        .env("BALOMA_SPACE_URL", server.base_url())
        .env("BALOMA_API_KEY", "test-key")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let issue_dir = output_dir.join("PROJ-123");
    assert_eq!(
        parsed["data"][0]["dir"],
        dunce::canonicalize(&issue_dir)
            .unwrap()
            .display()
            .to_string()
    );
    assert_eq!(
        parsed["data"][0]["files"],
        json!([
            "attachments/12345_a_.txt",
            "attachments/12347_a_.txt",
            "issue.md"
        ])
    );
    let read = |path: &str| std::fs::read_to_string(issue_dir.join(path)).unwrap();
    assert_eq!(read("attachments/12345_a_.txt"), "first");
    assert_eq!(read("attachments/12347_a_.txt"), "second");
    let issue_md = read("issue.md");
    assert!(issue_md.contains("- attachments/12345_a_.txt"));
    assert!(issue_md.contains("attachments=attachments/12347_a_.txt"));
}
