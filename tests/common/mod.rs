use std::path::PathBuf;

use httpmock::MockServer;

/// 統合テスト用のモックサーバーを https で起動する。
/// 証明書は httpmock 内蔵のテスト用 CA で署名されるので、バイナリ側には [`ca_cert_path`] を `SSL_CERT_FILE` で渡して信頼させる。
#[allow(dead_code)]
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
pub(crate) fn ca_cert_path() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/certs/httpmock-ca.pem")
}

/// テストごとに独立した設定・キャッシュ用のホームディレクトリ。
/// 実行環境の設定ファイルや resolver キャッシュを読み書きすると、
/// 開発者の手元の状態でテスト結果が変わってしまうため隔離する。
pub(crate) struct TestHome(pub(crate) PathBuf);

impl TestHome {
    pub(crate) fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("baloma-it-{}-{}", std::process::id(), label));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("テスト用ディレクトリを作成できません");
        Self(dir)
    }

    /// `directories` クレートが Linux で解決する設定ディレクトリ(`XDG_CONFIG_HOME/baloma`)。
    fn config_dir(&self) -> PathBuf {
        self.0.join("config").join("baloma")
    }

    #[allow(dead_code)]
    pub(crate) fn global_config_path(&self) -> PathBuf {
        self.config_dir().join("config.toml")
    }

    #[allow(dead_code)]
    pub(crate) fn credentials_path(&self) -> PathBuf {
        self.config_dir().join("credentials.toml")
    }

    #[allow(dead_code)]
    pub(crate) fn log_dir(&self) -> PathBuf {
        self.0.join("state").join("baloma").join("logs")
    }

    #[allow(dead_code)]
    pub(crate) fn write_global_config(&self, contents: &str) {
        write_file(&self.global_config_path(), contents);
    }

    #[allow(dead_code)]
    pub(crate) fn write_credentials(&self, contents: &str) {
        write_file(&self.credentials_path(), contents);
    }

    /// 与えたモックサーバーのスペースの API キー(`test-key`)を credentials.toml に書く。
    #[allow(dead_code)]
    pub(crate) fn write_space_credentials(&self, servers: &[&MockServer]) {
        let contents: String = servers
            .iter()
            .map(|server| format!("[spaces.\"{}\"]\napi_key = \"test-key\"\n", host(server)))
            .collect();
        self.write_credentials(&contents);
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_file(path: &std::path::Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// ホームを差し替えて baloma を起動する Command。
/// 開発者の手元の .baloma.toml を読まないよう、ホームの中で実行する。
pub(crate) fn baloma(home: &TestHome) -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_baloma"));
    // directories クレートが参照する各プラットフォームのベースディレクトリをすべて差し替える
    cmd.current_dir(&home.0)
        .env("HOME", &home.0)
        .env("XDG_CONFIG_HOME", home.0.join("config"))
        .env("XDG_CACHE_HOME", home.0.join("cache"))
        .env("XDG_STATE_HOME", home.0.join("state"))
        .env("APPDATA", home.0.join("roaming"))
        .env("LOCALAPPDATA", home.0.join("local"))
        .env("SSL_CERT_FILE", ca_cert_path())
        .env_remove("BALOMA_SPACE_URL")
        .env_remove("BALOMA_API_KEY")
        .env_remove("BALOMA_DEFAULT_PROJECT")
        .env_remove("BALOMA_LOG");
    cmd
}
