#[cfg(test)]
use std::cell::Cell;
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

#[cfg(test)]
thread_local! {
    static FAIL_NEXT_WRITE: Cell<bool> = const { Cell::new(false) };
    static FAIL_NEXT_PERSIST: Cell<bool> = const { Cell::new(false) };
}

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
#[serde(deny_unknown_fields)]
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

/// 認証情報とデフォルト解決後の設定。実行時に必要な値を非 Option で保持する。
#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub space_url: String,
    pub api_key: ApiKey,
    pub default_project: Option<String>,
    pub done_statuses: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LoadedConfig {
    pub config: Config,
    pub space_url_source: Option<ConfigSource>,
    pub api_key_source: Option<ConfigSource>,
    pub default_project_source: Option<ConfigSource>,
    /// `.baloma.toml` 由来の done_statuses 上書き。設定ファイル側の `config.done_statuses` とは別。
    local_done_statuses: Option<Vec<String>>,
}

impl LoadedConfig {
    /// ファイル・ローカル設定・デフォルトを反映した done_statuses。
    pub fn resolved_done_statuses(&self) -> Vec<String> {
        self.local_done_statuses
            .clone()
            .or_else(|| self.config.done_statuses.clone())
            .unwrap_or_else(default_done_statuses)
    }

    pub fn resolve(&self) -> Result<ResolvedConfig, BalomaError> {
        let space_url = self
            .config
            .space_url
            .clone()
            .ok_or_else(BalomaError::config_missing)?;
        let api_key = self
            .config
            .api_key
            .clone()
            .ok_or_else(BalomaError::config_missing)?;
        Ok(ResolvedConfig {
            space_url,
            api_key,
            default_project: self.config.default_project.clone(),
            done_statuses: self.resolved_done_statuses(),
        })
    }
}

pub fn config_file_path() -> Option<PathBuf> {
    ProjectDirs::from("", "", "baloma").map(|dirs| dirs.config_dir().join("config.toml"))
}

pub fn load() -> Result<LoadedConfig, BalomaError> {
    let file_content = config_file_path()
        .map(|path| read_optional_config(&path, "設定ファイル"))
        .transpose()?
        .flatten();
    let env = std::env::vars().collect::<HashMap<_, _>>();
    let mut loaded = merge_config(file_content.as_deref(), &env)?;
    if let Some(content) = local_config_content()? {
        apply_local_config(&mut loaded, &content)?;
    }
    Ok(loaded)
}

pub fn load_file_only() -> Result<Config, BalomaError> {
    let path = config_file_path()
        .ok_or_else(|| BalomaError::internal_error("設定ディレクトリを解決できません"))?;
    let Some(content) = read_optional_config(&path, "設定ファイル")? else {
        return Ok(Config::default());
    };
    parse_file_config(&content)
}

pub fn save(config: &Config) -> Result<PathBuf, BalomaError> {
    let path = config_file_path()
        .ok_or_else(|| BalomaError::internal_error("設定ディレクトリを解決できません"))?;
    save_to_path(config, &path)
}

pub fn save_to_path(config: &Config, path: &Path) -> Result<PathBuf, BalomaError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if path
        .parent()
        .is_some_and(|parent| !parent.as_os_str().is_empty())
    {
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

    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| {
        BalomaError::internal_error(format!("設定ファイルの一時ファイルを作成できません: {e}"))
    })?;
    write_temp_config(&mut file, content.as_bytes())?;
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        fs::Permissions::from_mode(0o600)
    };
    #[cfg(not(unix))]
    let permissions = fs::Permissions::readonly(false);
    file.as_file_mut()
        .set_permissions(permissions)
        .map_err(|e| {
            BalomaError::internal_error(format!("設定ファイルの権限を設定できません: {e}"))
        })?;
    persist_temp_config(file, path)?;

    Ok(path.to_path_buf())
}

pub fn remove_api_key_from_file() -> Result<bool, BalomaError> {
    let Some(path) = config_file_path() else {
        return Ok(false);
    };

    let Some(content) = read_optional_config(&path, "設定ファイル")? else {
        return Ok(false);
    };
    let mut config = parse_file_config(&content)?;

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
        loaded.config.done_statuses = file.done_statuses.clone();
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

fn read_optional_config(path: &Path, label: &str) -> Result<Option<String>, BalomaError> {
    match fs::read_to_string(path) {
        Ok(content) if content.trim().is_empty() => Ok(None),
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(BalomaError::config_invalid(format!(
            "{label}を読み込めません ({}): {error}",
            path.display()
        ))),
    }
}

fn write_temp_config(
    file: &mut tempfile::NamedTempFile,
    content: &[u8],
) -> Result<(), BalomaError> {
    #[cfg(test)]
    if FAIL_NEXT_WRITE.with(|fail| fail.replace(false)) {
        return Err(BalomaError::internal_error(
            "設定ファイルを書き込めません (テスト用の失敗注入)",
        ));
    }
    file.write_all(content)
        .map_err(|e| BalomaError::internal_error(format!("設定ファイルを書き込めません: {e}")))?;
    file.flush().map_err(|e| {
        BalomaError::internal_error(format!("設定ファイルをフラッシュできません: {e}"))
    })
}

fn persist_temp_config(file: tempfile::NamedTempFile, path: &Path) -> Result<(), BalomaError> {
    #[cfg(test)]
    if FAIL_NEXT_PERSIST.with(|fail| fail.replace(false)) {
        return Err(BalomaError::internal_error(
            "設定ファイルを置き換えられません (テスト用の失敗注入)",
        ));
    }
    file.persist(path).map(|_| ()).map_err(|e| {
        BalomaError::internal_error(format!("設定ファイルを置き換えられません: {}", e.error))
    })
}

fn local_config_path() -> Result<PathBuf, BalomaError> {
    std::env::current_dir()
        .map(|dir| dir.join(LOCAL_CONFIG_FILE))
        .map_err(|error| {
            BalomaError::config_invalid(format!(
                "{LOCAL_CONFIG_FILE} の場所を解決できません: {error}"
            ))
        })
}

fn local_config_content() -> Result<Option<String>, BalomaError> {
    let path = local_config_path()?;
    read_optional_config(&path, LOCAL_CONFIG_FILE)
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalConfigFile {
    #[serde(default)]
    done_statuses: Option<Vec<String>>,
}

fn apply_local_config(loaded: &mut LoadedConfig, content: &str) -> Result<(), BalomaError> {
    let local: LocalConfigFile = toml::from_str(content).map_err(|e| {
        BalomaError::config_invalid(format!("{LOCAL_CONFIG_FILE} の形式が不正です: {e}"))
    })?;
    if let Some(done_statuses) = local.done_statuses {
        loaded.local_done_statuses = Some(done_statuses);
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
        assert_eq!(loaded.resolved_done_statuses(), default_done_statuses());
    }

    #[test]
    fn done_statuses_global_config_replaces_builtin() {
        let file = r#"
done_statuses = ["処理済み", "完了"]
"#;
        let loaded = merge_config(Some(file), &env(&[])).unwrap();
        assert_eq!(
            loaded.resolved_done_statuses(),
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
            loaded.resolved_done_statuses(),
            vec!["処理済み".to_string(), "完了".to_string()]
        );
    }

    #[test]
    fn done_statuses_local_config_without_key_keeps_previous() {
        let file = r#"
done_statuses = ["完了"]
"#;
        let local = "# done_statuses is intentionally omitted\n";
        let loaded = merge_config_with_local(Some(file), Some(local), &env(&[])).unwrap();
        assert_eq!(loaded.resolved_done_statuses(), vec!["完了".to_string()]);
    }

    #[test]
    fn done_statuses_empty_local_config_keeps_previous() {
        let loaded = merge_config_with_local(None, Some("   "), &env(&[])).unwrap();
        assert_eq!(loaded.resolved_done_statuses(), default_done_statuses());
    }

    #[test]
    fn local_config_rejects_unknown_fields() {
        let local = r#"
space_url = "https://local.backlog.com"
api_key = "local-key"
done_statuses = ["処理済み"]
"#;
        let error = merge_config_with_local(None, Some(local), &env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("unknown field"));
    }

    #[test]
    fn global_config_rejects_unknown_fields() {
        let error = merge_config(Some("unknown = true\n"), &env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("unknown field"));
    }

    #[test]
    fn save_failure_keeps_existing_path() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let marker = path.join("existing");
        fs::create_dir(&path).unwrap();
        fs::write(&marker, "keep me").unwrap();

        let error = save_to_path(&Config::default(), &path).unwrap_err();

        assert_eq!(error.code(), "internal_error");
        assert_eq!(fs::read_to_string(marker).unwrap(), "keep me");
        assert!(path.is_dir());
    }

    #[test]
    fn read_optional_config_distinguishes_missing_and_invalid_utf8() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing.toml");
        assert!(
            read_optional_config(&missing, "設定ファイル")
                .unwrap()
                .is_none()
        );

        let global = directory.path().join("global.toml");
        fs::write(&global, [0xff, 0xfe]).unwrap();
        let error = read_optional_config(&global, "設定ファイル").unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("設定ファイルを読み込めません"));

        let local = directory.path().join("local.toml");
        fs::write(&local, [0xff, 0xfe]).unwrap();
        let error = read_optional_config(&local, LOCAL_CONFIG_FILE).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains(".baloma.tomlを読み込めません"));

        let parent_file = directory.path().join("not-a-directory");
        fs::write(&parent_file, "content").unwrap();
        let error =
            read_optional_config(&parent_file.join("config.toml"), "設定ファイル").unwrap_err();
        assert_eq!(error.code(), "config_invalid");
    }

    #[test]
    fn injected_write_failure_keeps_existing_file_and_removes_temp_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        fs::write(&path, "original = true\n").unwrap();
        FAIL_NEXT_WRITE.with(|fail| fail.set(true));

        let error = save_to_path(&Config::default(), &path).unwrap_err();

        assert_eq!(error.code(), "internal_error");
        assert_eq!(fs::read_to_string(&path).unwrap(), "original = true\n");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn injected_persist_failure_keeps_existing_file_and_removes_temp_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        fs::write(&path, "original = true\n").unwrap();
        FAIL_NEXT_PERSIST.with(|fail| fail.set(true));

        let error = save_to_path(&Config::default(), &path).unwrap_err();

        assert_eq!(error.code(), "internal_error");
        assert_eq!(fs::read_to_string(&path).unwrap(), "original = true\n");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
