use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::BalomaError;
use crate::secrets::ApiKey;

const ENV_SPACE_URL: &str = "BALOMA_SPACE_URL";
pub const ENV_API_KEY: &str = "BALOMA_API_KEY";
const ENV_DEFAULT_PROJECT: &str = "BALOMA_DEFAULT_PROJECT";
const LOCAL_CONFIG_FILE: &str = ".baloma.toml";

pub fn default_done_statuses() -> Vec<String> {
    vec!["完了".to_string()]
}

/// 空文字・空白のみの値は「未設定」として扱う。`export BALOMA_API_KEY=` のような
/// 空の環境変数が設定ファイルの値を打ち消してしまうのを防ぐ。
fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub space_url: Option<String>,
    pub api_key: Option<ApiKey>,
    pub default_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_statuses: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigSource {
    Env,
    File,
}

#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: Config,
    pub done_statuses: Vec<String>,
    pub space_url_source: Option<ConfigSource>,
    pub api_key_source: Option<ConfigSource>,
    pub default_project_source: Option<ConfigSource>,
}

impl Default for LoadedConfig {
    fn default() -> Self {
        Self {
            config: Config::default(),
            done_statuses: default_done_statuses(),
            space_url_source: None,
            api_key_source: None,
            default_project_source: None,
        }
    }
}

impl LoadedConfig {
    pub fn is_credentials_configured(&self) -> bool {
        self.config.space_url.is_some() && self.config.api_key.is_some()
    }
}

pub fn config_file_path() -> Option<PathBuf> {
    ProjectDirs::from("", "", "baloma").map(|dirs| dirs.config_dir().join("config.toml"))
}

pub fn load() -> Result<LoadedConfig, BalomaError> {
    let file_content = config_file_path().and_then(|path| fs::read_to_string(path).ok());
    let env = std::env::vars().collect::<HashMap<_, _>>();
    let mut loaded = merge_config(file_content.as_deref(), &env)?;
    if let Some(content) = local_config_content() {
        apply_local_config(&mut loaded, &content)?;
    }
    Ok(loaded)
}

pub fn load_file_only() -> Result<Config, BalomaError> {
    let path = config_file_path()
        .ok_or_else(|| BalomaError::internal_error("設定ディレクトリを解決できません"))?;
    if !path.exists() {
        return Ok(Config::default());
    }
    let content = fs::read_to_string(&path)
        .map_err(|e| BalomaError::config_invalid(format!("設定ファイルを読み込めません: {e}")))?;
    parse_file_config(&content)
}

pub fn save(config: &Config) -> Result<PathBuf, BalomaError> {
    let path = config_file_path()
        .ok_or_else(|| BalomaError::internal_error("設定ディレクトリを解決できません"))?;
    save_to_path(config, &path)
}

pub fn save_to_path(config: &Config, path: &Path) -> Result<PathBuf, BalomaError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            BalomaError::internal_error(format!("設定ディレクトリを作成できません: {e}"))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).map_err(|e| {
                BalomaError::internal_error(format!("設定ディレクトリの権限を設定できません: {e}"))
            })?;
        }
    }

    let mut data = toml::map::Map::new();
    if let Some(space_url) = &config.space_url {
        data.insert(
            "space_url".to_string(),
            toml::Value::String(space_url.clone()),
        );
    }
    if let Some(api_key) = &config.api_key {
        data.insert(
            "api_key".to_string(),
            toml::Value::String(api_key.expose().to_string()),
        );
    }
    if let Some(default_project) = &config.default_project {
        data.insert(
            "default_project".to_string(),
            toml::Value::String(default_project.clone()),
        );
    }
    if let Some(done_statuses) = &config.done_statuses {
        data.insert(
            "done_statuses".to_string(),
            toml::Value::Array(
                done_statuses
                    .iter()
                    .map(|status| toml::Value::String(status.clone()))
                    .collect(),
            ),
        );
    }

    let content = toml::to_string(&data).map_err(|e| {
        BalomaError::internal_error(format!("設定ファイルをシリアライズできません: {e}"))
    })?;

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|e| BalomaError::internal_error(format!("設定ファイルを開けません: {e}")))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| {
            BalomaError::internal_error(format!("設定ファイルの権限を設定できません: {e}"))
        })?;
    }

    file.write_all(content.as_bytes())
        .map_err(|e| BalomaError::internal_error(format!("設定ファイルを書き込めません: {e}")))?;

    Ok(path.to_path_buf())
}

pub fn remove_api_key_from_file() -> Result<bool, BalomaError> {
    let path = match config_file_path() {
        Some(path) if path.exists() => path,
        _ => return Ok(false),
    };

    let mut config =
        parse_file_config(&fs::read_to_string(&path).map_err(|e| {
            BalomaError::config_invalid(format!("設定ファイルを読み込めません: {e}"))
        })?)?;

    if config.api_key.is_none() {
        return Ok(false);
    }

    config.api_key = None;
    save_to_path(&config, &path)?;
    Ok(true)
}

pub fn merge_config(
    file_content: Option<&str>,
    env: &HashMap<String, String>,
) -> Result<LoadedConfig, BalomaError> {
    let file_config = match file_content {
        Some(content) if !content.trim().is_empty() => Some(parse_file_config(content)?),
        _ => None,
    };

    let mut loaded = LoadedConfig::default();

    if let Some(file) = &file_config {
        if let Some(url) = &file.space_url {
            loaded.config.space_url = Some(normalize_space_url(url)?);
            loaded.space_url_source = Some(ConfigSource::File);
        }
        if file.api_key.is_some() {
            loaded.config.api_key = file.api_key.clone();
            loaded.api_key_source = Some(ConfigSource::File);
        }
        if file.default_project.is_some() {
            loaded.config.default_project = file.default_project.clone();
            loaded.default_project_source = Some(ConfigSource::File);
        }
        if let Some(done_statuses) = &file.done_statuses {
            loaded.done_statuses = done_statuses.clone();
        }
    }

    if let Some(url) = env.get(ENV_SPACE_URL).and_then(|v| non_empty(v)) {
        loaded.config.space_url = Some(normalize_space_url(&url)?);
        loaded.space_url_source = Some(ConfigSource::Env);
    }
    if let Some(api_key) = env.get(ENV_API_KEY).and_then(|v| non_empty(v)) {
        loaded.config.api_key = Some(ApiKey::new(api_key));
        loaded.api_key_source = Some(ConfigSource::Env);
    }
    if let Some(project) = env.get(ENV_DEFAULT_PROJECT).and_then(|v| non_empty(v)) {
        loaded.config.default_project = Some(project);
        loaded.default_project_source = Some(ConfigSource::Env);
    }

    Ok(loaded)
}

fn parse_file_config(content: &str) -> Result<Config, BalomaError> {
    let raw: Config = toml::from_str(content)
        .map_err(|e| BalomaError::config_invalid(format!("設定ファイルの形式が不正です: {e}")))?;

    let mut config = Config::default();
    if let Some(url) = raw.space_url.as_deref().and_then(non_empty) {
        config.space_url = Some(normalize_space_url(&url)?);
    }
    config.api_key = raw
        .api_key
        .as_ref()
        .and_then(|key| non_empty(key.expose()))
        .map(ApiKey::new);
    config.default_project = raw.default_project.as_deref().and_then(non_empty);
    config.done_statuses = raw.done_statuses;

    Ok(config)
}

fn local_config_path() -> Option<PathBuf> {
    std::env::current_dir()
        .ok()
        .map(|dir| dir.join(LOCAL_CONFIG_FILE))
}

fn local_config_content() -> Option<String> {
    let path = local_config_path()?;
    fs::read_to_string(path)
        .ok()
        .filter(|content| !content.trim().is_empty())
}

#[derive(Debug, Default, Deserialize)]
struct LocalConfigFile {
    #[serde(default)]
    done_statuses: Option<Vec<String>>,
}

fn apply_local_config(loaded: &mut LoadedConfig, content: &str) -> Result<(), BalomaError> {
    let local: LocalConfigFile = toml::from_str(content).map_err(|e| {
        BalomaError::config_invalid(format!("{LOCAL_CONFIG_FILE} の形式が不正です: {e}"))
    })?;
    if let Some(done_statuses) = local.done_statuses {
        loaded.done_statuses = done_statuses;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn merge_config_with_local(
    file_content: Option<&str>,
    local_content: Option<&str>,
    env: &HashMap<String, String>,
) -> Result<LoadedConfig, BalomaError> {
    let mut loaded = merge_config(file_content, env)?;
    if let Some(content) = local_content.filter(|content| !content.trim().is_empty()) {
        apply_local_config(&mut loaded, content)?;
    }
    Ok(loaded)
}

/// スペース URL を `<scheme>://<host>[:<port>]` の形に正規化する。
/// 文字列操作で組み立てると空白入りや資格情報付き・クエリ付きの URL がすり抜けるため、
/// `Url` にパースさせてから余計な要素が無いことを確かめる。
pub fn normalize_space_url(input: &str) -> Result<String, BalomaError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(BalomaError::config_invalid("スペース URL が空です"));
    }

    // スキームの省略は許すので、パース前に補う
    let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };

    // 理由は hint 側に置く。message は「何が起きたか」だけに保つ
    let invalid = |reason: &str| {
        BalomaError::config_invalid_with_hint(
            format!("スペース URL の形式が不正です: {input}"),
            format!("{reason}。https://example.backlog.com の形式で指定してください"),
        )
    };

    let url = Url::parse(&candidate).map_err(|_| invalid("URL として解釈できません"))?;

    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("http または https を指定してください"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("ユーザー名やパスワードは含められません"));
    }
    if url.query().is_some() {
        return Err(invalid("クエリ文字列は含められません"));
    }
    if url.fragment().is_some() {
        return Err(invalid("フラグメントは含められません"));
    }
    if !matches!(url.path(), "" | "/") {
        return Err(invalid("パスは含められません"));
    }

    let host = url
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| invalid("ホスト名がありません"))?;

    let mut normalized = format!("{}://{host}", url.scheme());
    // 既定ポート(80 / 443)のときは port() が None を返すので、そのまま省ける
    if let Some(port) = url.port() {
        normalized.push_str(&format!(":{port}"));
    }

    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(map: &[(&str, &str)]) -> HashMap<String, String> {
        map.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn normalizes_space_url() {
        assert_eq!(
            normalize_space_url("example.backlog.com").unwrap(),
            "https://example.backlog.com"
        );
        assert_eq!(
            normalize_space_url("https://example.backlog.com/").unwrap(),
            "https://example.backlog.com"
        );
        assert_eq!(
            normalize_space_url("http://example.backlog.jp").unwrap(),
            "http://example.backlog.jp"
        );
    }

    #[test]
    fn normalizes_space_url_with_port() {
        assert_eq!(
            normalize_space_url("https://backlog.example.local:8443").unwrap(),
            "https://backlog.example.local:8443"
        );
        // 既定ポートは省略した形に揃える
        assert_eq!(
            normalize_space_url("https://example.backlog.com:443").unwrap(),
            "https://example.backlog.com"
        );
    }

    #[test]
    fn rejects_invalid_space_url() {
        for input in [
            "",
            "   ",
            "https://",
            // 以下は文字列操作だけの実装ではすり抜けていたもの
            "https://example.backlog.com?apiKey=leak",
            "https://user:pass@evil.example.com",
            "https://ex ample.backlog.com",
            "https://example.backlog.com#frag",
            "not a url",
            "ftp://example.backlog.com",
            "https://example.backlog.com/foo",
        ] {
            assert!(
                normalize_space_url(input).is_err(),
                "受け入れてはいけない値を受け入れた: {input:?}"
            );
        }
    }

    #[test]
    fn env_overrides_file() {
        let file = r#"
space_url = "https://file.backlog.com"
api_key = "file-key"
default_project = "FILE"
"#;
        let env = env(&[
            (ENV_SPACE_URL, "https://env.backlog.com"),
            (ENV_API_KEY, "env-key"),
            (ENV_DEFAULT_PROJECT, "ENV"),
        ]);

        let loaded = merge_config(Some(file), &env).unwrap();
        assert_eq!(
            loaded.config.space_url.as_deref(),
            Some("https://env.backlog.com")
        );
        assert_eq!(
            loaded.config.api_key.as_ref().map(ApiKey::expose),
            Some("env-key")
        );
        assert_eq!(loaded.config.default_project.as_deref(), Some("ENV"));
        assert_eq!(loaded.space_url_source, Some(ConfigSource::Env));
        assert_eq!(loaded.api_key_source, Some(ConfigSource::Env));
        assert_eq!(loaded.default_project_source, Some(ConfigSource::Env));
    }

    #[test]
    fn file_values_used_when_env_missing() {
        let file = r#"
space_url = "https://file.backlog.com"
api_key = "file-key"
"#;
        let loaded = merge_config(Some(file), &env(&[])).unwrap();
        assert_eq!(
            loaded.config.space_url.as_deref(),
            Some("https://file.backlog.com")
        );
        assert_eq!(
            loaded.config.api_key.as_ref().map(ApiKey::expose),
            Some("file-key")
        );
        assert_eq!(loaded.space_url_source, Some(ConfigSource::File));
        assert_eq!(loaded.api_key_source, Some(ConfigSource::File));
    }

    #[test]
    fn empty_env_does_not_override_file() {
        let file = r#"
space_url = "https://file.backlog.com"
api_key = "file-key"
"#;
        let env = env(&[(ENV_API_KEY, ""), (ENV_SPACE_URL, "   ")]);
        let loaded = merge_config(Some(file), &env).unwrap();
        assert_eq!(
            loaded.config.api_key.as_ref().map(ApiKey::expose),
            Some("file-key")
        );
        assert_eq!(loaded.api_key_source, Some(ConfigSource::File));
        assert_eq!(
            loaded.config.space_url.as_deref(),
            Some("https://file.backlog.com")
        );
    }

    #[test]
    fn partial_env_override() {
        let file = r#"
space_url = "https://file.backlog.com"
api_key = "file-key"
"#;
        let env = env(&[(ENV_API_KEY, "env-key")]);
        let loaded = merge_config(Some(file), &env).unwrap();
        assert_eq!(
            loaded.config.space_url.as_deref(),
            Some("https://file.backlog.com")
        );
        assert_eq!(
            loaded.config.api_key.as_ref().map(ApiKey::expose),
            Some("env-key")
        );
        assert_eq!(loaded.space_url_source, Some(ConfigSource::File));
        assert_eq!(loaded.api_key_source, Some(ConfigSource::Env));
    }

    #[test]
    fn done_statuses_defaults_to_builtin() {
        let loaded = merge_config(None, &env(&[])).unwrap();
        assert_eq!(loaded.done_statuses, default_done_statuses());
    }

    #[test]
    fn done_statuses_global_config_replaces_builtin() {
        let file = r#"
done_statuses = ["処理済み", "完了"]
"#;
        let loaded = merge_config(Some(file), &env(&[])).unwrap();
        assert_eq!(
            loaded.done_statuses,
            vec!["処理済み".to_string(), "完了".to_string()]
        );
    }

    #[test]
    fn done_statuses_local_config_replaces_global() {
        let file = r#"
done_statuses = ["完了"]
"#;
        let local = r#"
done_statuses = ["処理済み", "完了"]
"#;
        let loaded = merge_config_with_local(Some(file), Some(local), &env(&[])).unwrap();
        assert_eq!(
            loaded.done_statuses,
            vec!["処理済み".to_string(), "完了".to_string()]
        );
    }

    #[test]
    fn done_statuses_local_config_without_key_keeps_previous() {
        let file = r#"
done_statuses = ["完了"]
"#;
        let local = r#"
default_project = "MYAPP"
"#;
        let loaded = merge_config_with_local(Some(file), Some(local), &env(&[])).unwrap();
        assert_eq!(loaded.done_statuses, vec!["完了".to_string()]);
    }

    #[test]
    fn done_statuses_empty_local_config_keeps_previous() {
        let loaded = merge_config_with_local(None, Some("   "), &env(&[])).unwrap();
        assert_eq!(loaded.done_statuses, default_done_statuses());
    }

    #[test]
    fn local_config_does_not_apply_credentials() {
        let local = r#"
space_url = "https://local.backlog.com"
api_key = "local-key"
done_statuses = ["処理済み"]
"#;
        let loaded = merge_config_with_local(None, Some(local), &env(&[])).unwrap();
        assert!(loaded.config.space_url.is_none());
        assert!(loaded.config.api_key.is_none());
        assert_eq!(loaded.done_statuses, vec!["処理済み".to_string()]);
    }
}
