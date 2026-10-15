use httpmock::MockServer;
use serde_json::json;

/// 単体テスト用のモックサーバーの URL。
/// httpmock は `https` feature を有効にすると `base_url()` が https になるが、単体テストは CA を信頼させないので平文 http で繋ぐ。
pub(crate) fn http_base_url(server: &MockServer) -> String {
    format!("http://{}", server.address())
}

/// プロジェクト一覧 API のレスポンス
pub(crate) fn projects_json(keys: &[&str]) -> serde_json::Value {
    let projects: Vec<_> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            json!({"id": i + 1, "projectKey": key, "name": format!("案件{key}"), "textFormattingRule": "markdown"})
        })
        .collect();
    json!(projects)
}
