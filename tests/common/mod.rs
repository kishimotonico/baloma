use httpmock::MockServer;

/// 統合テスト用のモックサーバーを https で起動する。
/// 証明書は httpmock 内蔵のテスト用 CA で署名されるので、バイナリ側には [`ca_cert_path`] を `SSL_CERT_FILE` で渡して信頼させる。
pub(crate) fn start_mock_server() -> MockServer {
    // httpmock(ring)と reqwest(aws-lc-rs)が併存し CryptoProvider が自動決定できないため明示する。登録済みなら無視する
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    MockServer::start()
}

/// モックサーバーのスペースとしてのホスト(`127.0.0.1:<ポート>`)。設定ファイルの `[spaces."<ホスト>"]` に使う。
#[allow(dead_code)]
pub(crate) fn host(server: &MockServer) -> String {
    server.address().to_string()
}

/// バイナリの `SSL_CERT_FILE` に渡す、httpmock 内蔵 CA の証明書のパス。
pub(crate) fn ca_cert_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/certs/httpmock-ca.pem")
}
