use httpmock::MockServer;

/// 単体テスト用のモックサーバーの URL。
/// httpmock は `https` feature を有効にすると `base_url()` が https になるが、単体テストは CA を信頼させないので平文 http で繋ぐ。
pub(crate) fn http_base_url(server: &MockServer) -> String {
    format!("http://{}", server.address())
}
