use std::path::{Path, PathBuf};

use httpmock::MockServer;
use tempfile::TempDir;

/// 統合テスト用のモックサーバーを https で起動する。
/// 証明書は httpmock 内蔵のテスト用 CA で署名されるので、バイナリ側には [`ca_cert_path`] を `SSL_CERT_FILE` で渡して信頼させる。
pub(crate) fn start_mock_server() -> MockServer {
    // httpmock(ring)と reqwest(aws-lc-rs)が併存し CryptoProvider が自動決定できないため明示する。登録済みなら無視する
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    MockServer::start()
}

/// モックサーバーのスペースとしてのホスト(`127.0.0.1:<ポート>`)。設定ファイルの `[spaces."<ホスト>"]` に使う。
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
pub(crate) struct TestHome(TempDir);

impl TestHome {
    /// `label` は一時ディレクトリ名の接頭辞になる。一意性は tempfile が保証する。
    pub(crate) fn new(label: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("baloma-it-{label}-"))
            .tempdir()
            .expect("テスト用ディレクトリを作成できません");
        // Windows の既知フォルダーは、実在しないと取得できない
        if cfg!(windows) {
            for name in ["Roaming", "Local"] {
                std::fs::create_dir_all(dir.path().join("AppData").join(name)).unwrap();
            }
        }
        Self(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        self.0.path()
    }

    fn join_all(&self, parts: &[&str]) -> PathBuf {
        let mut path = self.path().to_path_buf();
        path.extend(parts);
        path
    }

    fn config_dir(&self) -> PathBuf {
        self.join_all(if cfg!(windows) {
            &["AppData", "Roaming", "baloma", "config"]
        } else {
            &["config", "baloma"]
        })
    }

    pub(crate) fn cache_dir(&self) -> PathBuf {
        self.join_all(if cfg!(windows) {
            &["AppData", "Local", "baloma", "cache"]
        } else {
            &["cache", "baloma"]
        })
    }

    pub(crate) fn global_config_path(&self) -> PathBuf {
        self.config_dir().join("config.toml")
    }

    pub(crate) fn credentials_path(&self) -> PathBuf {
        self.config_dir().join("credentials.toml")
    }

    pub(crate) fn log_dir(&self) -> PathBuf {
        self.join_all(if cfg!(windows) {
            &["AppData", "Local", "baloma", "logs"]
        } else {
            &["state", "baloma", "logs"]
        })
    }

    pub(crate) fn write_global_config(&self, contents: &str) {
        write_file(&self.global_config_path(), contents);
    }

    pub(crate) fn write_credentials(&self, contents: &str) {
        write_file(&self.credentials_path(), contents);
    }

    /// 与えたモックサーバーのスペースの API キー(`test-key`)を credentials.toml に書く。
    pub(crate) fn write_space_credentials(&self, servers: &[&MockServer]) {
        let contents: String = servers
            .iter()
            .map(|server| format!("[spaces.\"{}\"]\napi_key = \"test-key\"\n", host(server)))
            .collect();
        self.write_credentials(&contents);
    }
}

fn write_file(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// ホームを差し替えて baloma を起動する Command。
/// 開発者の手元の .baloma.toml を読まないよう、ホームの中で実行する。
pub(crate) fn baloma(home: &TestHome) -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_baloma"));
    // directories クレートは Windows で APPDATA ではなく既知フォルダーを見る。
    // その場所は USERPROFILE から決まる
    let root = home.path();
    cmd.current_dir(root)
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("USERPROFILE", root)
        .env("SSL_CERT_FILE", ca_cert_path())
        .env_remove("BALOMA_SPACE_URL")
        .env_remove("BALOMA_API_KEY")
        .env_remove("BALOMA_DEFAULT_PROJECT")
        .env_remove("BALOMA_LOG");
    cmd
}
