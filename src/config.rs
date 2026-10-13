use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml_edit::{DocumentMut, value};
use url::Url;

use crate::atomic_write;
use crate::environment::{AppPaths, EnvVars};
use crate::error::{BalomaError, ErrorKind};
use crate::permission::{Layer, Permission, PermissionConfig, PermissionLayers, PermissionTarget};
use crate::secrets::ApiKey;

const ENV_SPACE_URL: &str = "BALOMA_SPACE_URL";
pub(crate) const ENV_API_KEY: &str = "BALOMA_API_KEY";
const ENV_DEFAULT_PROJECT: &str = "BALOMA_DEFAULT_PROJECT";
const LOCAL_CONFIG_FILE: &str = ".baloma.toml";

pub(crate) fn default_done_statuses() -> Vec<String> {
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

/// グローバル設定ファイルの記述。値は空白を除き、スペース URL は正規化してある。
/// `[permissions]` は検証前の形で、検証は `load` が行う。
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GlobalFile {
    pub space_url: Option<String>,
    pub api_key: Option<ApiKey>,
    pub default_project: Option<String>,
    done_statuses: Option<Vec<String>>,
    permissions: Option<BTreeMap<String, Vec<String>>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalFile {
    done_statuses: Option<Vec<String>>,
    permissions: Option<BTreeMap<String, Vec<String>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigSource {
    Env,
    File,
}

/// 値と、それがどこから来たか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sourced<T> {
    pub value: T,
    pub source: ConfigSource,
}

impl<T> Sourced<T> {
    fn file(value: T) -> Self {
        Self {
            value,
            source: ConfigSource::File,
        }
    }

    fn env(value: T) -> Self {
        Self {
            value,
            source: ConfigSource::Env,
        }
    }
}

/// 認証情報とデフォルト解決後の設定。実行時に必要な値を非 Option で保持する。
#[derive(Debug, Clone)]
pub(crate) struct ResolvedConfig {
    pub space_url: String,
    pub api_key: ApiKey,
    pub default_project: Option<String>,
    pub done_statuses: Vec<String>,
    pub permissions: PermissionLayers,
}

/// グローバル設定 → 環境変数 → ローカル設定の順に重ねた設定。
#[derive(Debug, Clone, Default)]
pub(crate) struct LoadedConfig {
    pub space_url: Option<Sourced<String>>,
    pub api_key: Option<Sourced<ApiKey>>,
    pub default_project: Option<Sourced<String>>,
    /// 後の層の記述が丸ごと置き換える。どこにもなければ組み込みの既定
    pub done_statuses: Option<Vec<String>>,
    pub permissions: PermissionLayers,
}

/// スペース URL か API キーが、設定ファイルにも環境変数にもないときのエラー
pub(crate) fn credentials_missing() -> BalomaError {
    BalomaError::new(
        ErrorKind::ConfigMissing,
        "スペース URL または API キーが未設定です",
        Some(format!(
            "認証情報を保存するか、環境変数 {ENV_SPACE_URL} と {ENV_API_KEY} を設定してください"
        )),
    )
}

impl LoadedConfig {
    pub(crate) fn resolve(&self) -> Result<ResolvedConfig, BalomaError> {
        Ok(ResolvedConfig {
            space_url: value_of(&self.space_url).ok_or_else(credentials_missing)?,
            api_key: value_of(&self.api_key).ok_or_else(credentials_missing)?,
            default_project: value_of(&self.default_project),
            done_statuses: self
                .done_statuses
                .clone()
                .unwrap_or_else(default_done_statuses),
            permissions: self.permissions.clone(),
        })
    }

    fn apply_global(&mut self, file: GlobalFile, path: &Path) -> Result<(), BalomaError> {
        self.space_url = file.space_url.map(Sourced::file);
        self.api_key = file.api_key.map(Sourced::file);
        self.default_project = file.default_project.map(Sourced::file);
        self.done_statuses = file.done_statuses;
        self.permissions.global = Some(layer(path, file.permissions.as_ref())?);
        Ok(())
    }

    fn apply_env(&mut self, env: &EnvVars) -> Result<(), BalomaError> {
        if let Some(url) = env.get(ENV_SPACE_URL).and_then(non_empty) {
            self.space_url = Some(Sourced::env(normalize_space_url(&url)?));
        }
        if let Some(api_key) = env_api_key(env) {
            self.api_key = Some(Sourced::env(api_key));
        }
        if let Some(project) = env.get(ENV_DEFAULT_PROJECT).and_then(non_empty) {
            self.default_project = Some(Sourced::env(project));
        }
        Ok(())
    }

    fn apply_local(&mut self, content: &str, path: &Path) -> Result<(), BalomaError> {
        let file: LocalFile = toml::from_str(content).map_err(|e| {
            BalomaError::config_invalid(format!(
                "{LOCAL_CONFIG_FILE} の形式が不正です ({}): {e}",
                path.display()
            ))
        })?;
        if file.done_statuses.is_some() {
            self.done_statuses = file.done_statuses;
        }
        self.permissions.local = Some(layer(path, file.permissions.as_ref())?);
        Ok(())
    }
}

/// 環境変数の API キー。空や空白だけなら設定ファイルの値を打ち消さないので `None`。
pub(crate) fn env_api_key(env: &EnvVars) -> Option<ApiKey> {
    env.get(ENV_API_KEY).and_then(non_empty).map(ApiKey::new)
}

fn value_of<T: Clone>(field: &Option<Sourced<T>>) -> Option<T> {
    field.as_ref().map(|sourced| sourced.value.clone())
}

/// `[permissions]` の設定エラーには、どのファイルの誤りかを示すためにパスを付ける。
fn layer(path: &Path, raw: Option<&BTreeMap<String, Vec<String>>>) -> Result<Layer, BalomaError> {
    let permissions = raw
        .map(PermissionConfig::parse)
        .transpose()
        .map_err(|mut error| {
            error.message = format!("{} ({})", error.message, path.display());
            error
        })?;
    Ok(Layer {
        path: path.to_path_buf(),
        permissions,
    })
}

/// グローバル設定ファイル・環境変数・ローカル設定を読み込む。中身のない(空白だけの)
/// ファイルはないものとして扱う。
pub(crate) fn load(paths: &AppPaths, env: &EnvVars) -> Result<LoadedConfig, BalomaError> {
    let mut loaded = LoadedConfig::default();
    if let Some(path) = &paths.config_file
        && let Some(file) = read_global(path)?
    {
        loaded.apply_global(file, path)?;
    }
    loaded.apply_env(env)?;
    if let Some(path) = local_config_path(paths)?
        && let Some(content) = read_optional_config(&path, LOCAL_CONFIG_FILE)?
    {
        loaded.apply_local(&content, &path)?;
    }
    Ok(loaded)
}

/// グローバル設定ファイルのパス。書き込む操作のように、パスがないと進められないときに使う。
pub(crate) fn global_config_file(paths: &AppPaths) -> Result<&Path, BalomaError> {
    paths
        .config_file
        .as_deref()
        .ok_or_else(|| BalomaError::internal_error("設定ディレクトリを解決できません"))
}

/// グローバル設定ファイルを読む。ファイルがない(中身がない)ときは `None`。
pub(crate) fn read_global(path: &Path) -> Result<Option<GlobalFile>, BalomaError> {
    read_optional_config(path, "設定ファイル")?
        .map(|content| parse_global(&content))
        .transpose()
}

fn parse_global(content: &str) -> Result<GlobalFile, BalomaError> {
    let raw: GlobalFile = toml::from_str(content)
        .map_err(|e| BalomaError::config_invalid(format!("設定ファイルの形式が不正です: {e}")))?;
    Ok(GlobalFile {
        space_url: raw
            .space_url
            .as_deref()
            .and_then(non_empty)
            .map(|url| normalize_space_url(&url))
            .transpose()?,
        api_key: raw
            .api_key
            .as_ref()
            .and_then(|key| non_empty(key.expose()))
            .map(ApiKey::new),
        default_project: raw.default_project.as_deref().and_then(non_empty),
        ..raw
    })
}

/// `auth login` の保存。グローバル設定の `space_url` と `api_key` だけを更新し、
/// ほかの設定(コメント・`[permissions]` など)はファイルの記述をそのまま残す。
/// ファイルがなければ新規作成する。
pub(crate) fn save_login(
    space_url: &str,
    api_key: &ApiKey,
    path: &Path,
) -> Result<(), BalomaError> {
    let mut doc = read_document(path)?.unwrap_or_default();
    doc["space_url"] = value(space_url);
    doc["api_key"] = value(api_key.expose());
    write_document(&doc, path)
}

/// `auth logout` の保存。グローバル設定の `api_key` キーだけを削除する
/// (`space_url` を含むほかの設定は残す)。
pub(crate) fn remove_api_key(path: &Path) -> Result<bool, BalomaError> {
    let Some(mut doc) = read_document(path)? else {
        return Ok(false);
    };
    if doc.as_table_mut().remove("api_key").is_none() {
        return Ok(false);
    }
    write_document(&doc, path)?;
    Ok(true)
}

/// 既存ファイルを `DocumentMut` として読み込む。ファイルがなければ `None`。
fn read_document(path: &Path) -> Result<Option<DocumentMut>, BalomaError> {
    read_optional_config(path, "設定ファイル")?
        .map(|content| {
            content.parse::<DocumentMut>().map_err(|e| {
                BalomaError::config_invalid(format!("設定ファイルの形式が不正です: {e}"))
            })
        })
        .transpose()
}

/// グローバル設定の `doc` を `path` へ書き込む。親ディレクトリは 0700、ファイルは 0600 にする。
fn write_document(doc: &DocumentMut, path: &Path) -> Result<(), BalomaError> {
    atomic_write::write_private(path, doc.to_string().as_bytes()).map_err(|e| write_error(path, e))
}

/// リポジトリ内のローカル設定の `doc` を `path` へ書き込む。親ディレクトリには触れず、
/// 既存ファイルのパーミッションを引き継ぐ。新規作成のときは一時ファイルの既定(unix は 0600)になる。
fn write_local_document(doc: &DocumentMut, path: &Path) -> Result<(), BalomaError> {
    let permissions = fs::metadata(path)
        .ok()
        .map(|metadata| metadata.permissions());
    atomic_write::replace(path, doc.to_string().as_bytes(), permissions)
        .map_err(|e| write_error(path, e))
}

fn write_error(path: &Path, error: std::io::Error) -> BalomaError {
    BalomaError::internal_error(format!(
        "設定ファイルを保存できません ({}): {error}",
        path.display()
    ))
}

/// `[permissions]` を書き換える層。ファイルの作り方(パーミッション)が異なる。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigLayer {
    Global,
    Local,
}

impl ConfigLayer {
    fn write(self, doc: &DocumentMut, path: &Path) -> Result<(), BalomaError> {
        match self {
            Self::Global => write_document(doc, path),
            Self::Local => write_local_document(doc, path),
        }
    }
}

/// `path` の `[permissions]` の `target` のキーを `permissions` で置き換える(なければ追加、
/// ファイルがなければ新規作成)。ほかのキーやコメントは残す。配列は権限の定義順で書く。
pub(crate) fn set_permissions_entry(
    layer: ConfigLayer,
    path: &Path,
    target: &PermissionTarget,
    permissions: &BTreeSet<Permission>,
) -> Result<(), BalomaError> {
    let mut doc = read_document(path)?.unwrap_or_default();
    let table = permissions_table_mut(&mut doc, true)?
        .expect("create が true のときは [permissions] を必ず返す");

    let mut array = toml_edit::Array::new();
    for permission in permissions {
        array.push(permission.to_string());
    }
    let mut new_value = toml_edit::Value::from(array);
    if let Some(old) = table
        .get(target.config_key())
        .and_then(|item| item.as_value())
    {
        *new_value.decor_mut() = old.decor().clone();
    }
    table.insert(target.config_key(), toml_edit::Item::Value(new_value));
    layer.write(&doc, path)
}

/// `path` の `[permissions]` から `target` のキーを削除する。ファイル・テーブル・キーの
/// いずれかがなければ何もしない(ファイルに触れない)。
pub(crate) fn remove_permissions_entry(
    layer: ConfigLayer,
    path: &Path,
    target: &PermissionTarget,
) -> Result<(), BalomaError> {
    let Some(mut doc) = read_document(path)? else {
        return Ok(());
    };
    let Some(table) = permissions_table_mut(&mut doc, false)? else {
        return Ok(());
    };
    if table.remove(target.config_key()).is_none() {
        return Ok(());
    }
    layer.write(&doc, path)
}

fn permissions_table_mut(
    doc: &mut DocumentMut,
    create: bool,
) -> Result<Option<&mut dyn toml_edit::TableLike>, BalomaError> {
    if create && doc.get("permissions").is_none() {
        doc["permissions"] = toml_edit::table();
    }
    match doc.get_mut("permissions") {
        None => Ok(None),
        Some(item) => item
            .as_table_like_mut()
            .map(Some)
            .ok_or_else(|| BalomaError::config_invalid("[permissions] がテーブルではありません")),
    }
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

/// カレントディレクトリから探索して見つかった `.baloma.toml` のパス。
fn local_config_path(paths: &AppPaths) -> Result<Option<PathBuf>, BalomaError> {
    let start = paths.cwd.as_deref().ok_or_else(|| {
        BalomaError::config_invalid(format!(
            "{LOCAL_CONFIG_FILE} の場所を解決できません: カレントディレクトリを取得できません"
        ))
    })?;
    Ok(find_local_config_path(start, paths.home.as_deref()))
}

/// `start` から親へ辿り、最初に見つかった `.baloma.toml` のパスを返す。
///
/// 辿るのは `.git`(ディレクトリまたはファイル)を持つ最初の祖先まで(そのディレクトリを
/// 含む)。git 管理外なら `home` まで、`home` 配下でもなければ `start` だけを見る。
/// ファイルシステムを読む(`.baloma.toml` の存在確認)ので純粋関数ではない。
/// 境界判定(`.git` の有無)は `has_git` に切り出してあり、本番は実ファイルシステムを見る
/// `git_ancestor_marker` を渡し、テストでは固定の集合を渡す。
pub(crate) fn find_local_config_path(start: &Path, home: Option<&Path>) -> Option<PathBuf> {
    find_local_config_path_with(start, home, git_ancestor_marker)
}

fn git_ancestor_marker(dir: &Path) -> bool {
    dir.join(".git").exists()
}

fn find_local_config_path_with(
    start: &Path,
    home: Option<&Path>,
    has_git: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let boundary = local_search_boundary(start, home, &has_git);
    let mut dir = start;
    loop {
        let candidate = dir.join(LOCAL_CONFIG_FILE);
        if candidate.is_file() {
            return Some(candidate);
        }
        if dir == boundary {
            return None;
        }
        dir = dir.parent()?;
    }
}

/// 探索の上限ディレクトリを決める。`.git` を持つ最初の祖先(自身を含む)があればそこまで、
/// なければ `start` が `home` 配下であれば `home` まで、どちらでもなければ `start` 自身。
fn local_search_boundary(
    start: &Path,
    home: Option<&Path>,
    has_git: &impl Fn(&Path) -> bool,
) -> PathBuf {
    if let Some(root) = git_root(start, has_git) {
        return root;
    }

    match home {
        Some(home) if start.starts_with(home) => home.to_path_buf(),
        _ => start.to_path_buf(),
    }
}

/// `.git` を持つ最初の祖先(`start` 自身を含む)。
fn git_root(start: &Path, has_git: &impl Fn(&Path) -> bool) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| has_git(dir))
        .map(Path::to_path_buf)
}

/// ローカル設定が見つからないときに新しく作る `.baloma.toml` の場所。
/// git 管理下なら git のルート直下、git 管理外なら `None`。
pub(crate) fn new_local_config_path(start: &Path) -> Option<PathBuf> {
    new_local_config_path_with(start, git_ancestor_marker)
}

fn new_local_config_path_with(start: &Path, has_git: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    git_root(start, &has_git).map(|root| root.join(LOCAL_CONFIG_FILE))
}

/// スペース URL を `<scheme>://<host>[:<port>]` の形に正規化する。
/// 文字列操作で組み立てると空白入りや資格情報付き・クエリ付きの URL がすり抜けるため、
/// `Url` にパースさせてから余計な要素が無いことを確かめる。
pub(crate) fn normalize_space_url(input: &str) -> Result<String, BalomaError> {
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

    fn env(map: &[(&str, &str)]) -> EnvVars {
        map.iter().copied().collect()
    }

    /// グローバル設定と、git リポジトリ直下のローカル設定を一時ディレクトリに置く
    struct Files(tempfile::TempDir);

    impl Files {
        fn new(global: Option<&str>, local: Option<&str>) -> Self {
            let files = Self(tempfile::tempdir().unwrap());
            fs::create_dir_all(files.repo().join(".git")).unwrap();
            if let Some(content) = global {
                fs::write(files.global_path(), content).unwrap();
            }
            if let Some(content) = local {
                fs::write(files.local_path(), content).unwrap();
            }
            files
        }

        fn repo(&self) -> PathBuf {
            self.0.path().join("repo")
        }

        fn global_path(&self) -> PathBuf {
            self.0.path().join("config.toml")
        }

        fn local_path(&self) -> PathBuf {
            self.repo().join(LOCAL_CONFIG_FILE)
        }

        fn load(&self, env: &EnvVars) -> Result<LoadedConfig, BalomaError> {
            let paths = AppPaths {
                config_file: Some(self.global_path()),
                cache_dir: self.0.path().join("cache"),
                log_dir: None,
                home: None,
                cwd: Some(self.repo()),
            };
            load(&paths, env)
        }
    }

    fn load_with(
        global: Option<&str>,
        local: Option<&str>,
        env: &EnvVars,
    ) -> Result<LoadedConfig, BalomaError> {
        Files::new(global, local).load(env)
    }

    fn source<T>(field: &Option<Sourced<T>>) -> Option<ConfigSource> {
        field.as_ref().map(|sourced| sourced.source)
    }

    fn done_statuses(loaded: &LoadedConfig) -> Vec<String> {
        loaded
            .done_statuses
            .clone()
            .unwrap_or_else(default_done_statuses)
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

        let loaded = load_with(Some(file), None, &env).unwrap();
        assert_eq!(
            value_of(&loaded.space_url).as_deref(),
            Some("https://env.backlog.com")
        );
        assert_eq!(
            value_of(&loaded.api_key).as_ref().map(ApiKey::expose),
            Some("env-key")
        );
        assert_eq!(value_of(&loaded.default_project).as_deref(), Some("ENV"));
        assert_eq!(source(&loaded.space_url), Some(ConfigSource::Env));
        assert_eq!(source(&loaded.api_key), Some(ConfigSource::Env));
        assert_eq!(source(&loaded.default_project), Some(ConfigSource::Env));
    }

    #[test]
    fn file_values_used_when_env_missing() {
        let file = r#"
space_url = "https://file.backlog.com"
api_key = "file-key"
"#;
        let loaded = load_with(Some(file), None, &env(&[])).unwrap();
        assert_eq!(
            value_of(&loaded.space_url).as_deref(),
            Some("https://file.backlog.com")
        );
        assert_eq!(
            value_of(&loaded.api_key).as_ref().map(ApiKey::expose),
            Some("file-key")
        );
        assert_eq!(source(&loaded.space_url), Some(ConfigSource::File));
        assert_eq!(source(&loaded.api_key), Some(ConfigSource::File));
    }

    #[test]
    fn empty_env_does_not_override_file() {
        let file = r#"
space_url = "https://file.backlog.com"
api_key = "file-key"
"#;
        let env = env(&[(ENV_API_KEY, ""), (ENV_SPACE_URL, "   ")]);
        let loaded = load_with(Some(file), None, &env).unwrap();
        assert_eq!(
            value_of(&loaded.api_key).as_ref().map(ApiKey::expose),
            Some("file-key")
        );
        assert_eq!(source(&loaded.api_key), Some(ConfigSource::File));
        assert_eq!(
            value_of(&loaded.space_url).as_deref(),
            Some("https://file.backlog.com")
        );
    }

    #[test]
    fn env_api_key_ignores_blank_values() {
        assert!(env_api_key(&env(&[(ENV_API_KEY, "  ")])).is_none());
        assert!(env_api_key(&env(&[])).is_none());
        assert_eq!(
            env_api_key(&env(&[(ENV_API_KEY, " key ")]))
                .as_ref()
                .map(ApiKey::expose),
            Some("key")
        );
    }

    #[test]
    fn partial_env_override() {
        let file = r#"
space_url = "https://file.backlog.com"
api_key = "file-key"
"#;
        let env = env(&[(ENV_API_KEY, "env-key")]);
        let loaded = load_with(Some(file), None, &env).unwrap();
        assert_eq!(
            value_of(&loaded.space_url).as_deref(),
            Some("https://file.backlog.com")
        );
        assert_eq!(
            value_of(&loaded.api_key).as_ref().map(ApiKey::expose),
            Some("env-key")
        );
        assert_eq!(source(&loaded.space_url), Some(ConfigSource::File));
        assert_eq!(source(&loaded.api_key), Some(ConfigSource::Env));
    }

    #[test]
    fn done_statuses_defaults_to_builtin() {
        let loaded = load_with(None, None, &env(&[])).unwrap();
        assert_eq!(done_statuses(&loaded), default_done_statuses());
    }

    #[test]
    fn done_statuses_global_config_replaces_builtin() {
        let file = r#"
done_statuses = ["処理済み", "完了"]
"#;
        let loaded = load_with(Some(file), None, &env(&[])).unwrap();
        assert_eq!(
            done_statuses(&loaded),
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
        let loaded = load_with(Some(file), Some(local), &env(&[])).unwrap();
        assert_eq!(
            done_statuses(&loaded),
            vec!["処理済み".to_string(), "完了".to_string()]
        );
    }

    #[test]
    fn done_statuses_local_config_without_key_keeps_previous() {
        let file = r#"
done_statuses = ["完了"]
"#;
        let local = "# done_statuses is intentionally omitted\n";
        let loaded = load_with(Some(file), Some(local), &env(&[])).unwrap();
        assert_eq!(done_statuses(&loaded), vec!["完了".to_string()]);
    }

    #[test]
    fn done_statuses_empty_local_config_keeps_previous() {
        let loaded = load_with(None, Some("   "), &env(&[])).unwrap();
        assert_eq!(done_statuses(&loaded), default_done_statuses());
    }

    #[test]
    fn local_config_rejects_unknown_fields() {
        let local = r#"
space_url = "https://local.backlog.com"
api_key = "local-key"
done_statuses = ["処理済み"]
"#;
        let error = load_with(None, Some(local), &env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("unknown field"));
    }

    #[test]
    fn global_config_rejects_unknown_fields() {
        let error = load_with(Some("unknown = true\n"), None, &env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("unknown field"));
    }

    #[test]
    fn permissions_are_parsed_and_validated_from_global_config() {
        let file = r#"
[permissions]
default = ["issue:read", "comment:read"]
MYAPP = ["issue:read", "issue:write"]
"#;
        let loaded = load_with(Some(file), None, &env(&[])).unwrap();
        let global = loaded.permissions.global_config().unwrap();
        assert_eq!(
            global.project_permissions(&"MYAPP".parse().unwrap()),
            Some(&permission_set(&["issue:read", "issue:write"]))
        );
    }

    #[test]
    fn loaded_layers_keep_the_paths_of_files_with_content() {
        let files = Files::new(Some("done_statuses = []\n"), Some("   "));
        let loaded = files.load(&env(&[])).unwrap();
        assert_eq!(
            loaded.permissions.global_config_path(),
            Some(files.global_path().as_path())
        );
        assert!(loaded.permissions.global_config().is_none());
        assert_eq!(loaded.permissions.local_config_path(), None);

        let files = Files::new(None, Some("[permissions]\n"));
        let loaded = files.load(&env(&[])).unwrap();
        assert_eq!(loaded.permissions.global_config_path(), None);
        assert_eq!(
            loaded.permissions.local_config_path(),
            Some(files.local_path().as_path())
        );
    }

    #[test]
    fn permissions_invalid_key_is_config_invalid() {
        let file = r#"
[permissions]
myapp = ["issue:read"]
"#;
        let error = load_with(Some(file), None, &env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("myapp"));
    }

    #[test]
    fn permissions_api_in_individual_setting_is_config_invalid() {
        let local = r#"
[permissions]
MYAPP = ["api:read"]
"#;
        let error = load_with(None, Some(local), &env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("MYAPP"));
    }

    #[test]
    fn permissions_error_includes_global_config_file_path() {
        let file = r#"
[permissions]
myapp = ["issue:read"]
"#;
        let files = Files::new(Some(file), None);
        let error = files.load(&env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("myapp"));
        assert!(
            error
                .message
                .contains(&files.global_path().display().to_string())
        );
    }

    #[test]
    fn permissions_error_includes_local_config_file_path() {
        let local = r#"
[permissions]
MYAPP = ["api:read"]
"#;
        let files = Files::new(None, Some(local));
        let error = files.load(&env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("MYAPP"));
        assert!(
            error
                .message
                .contains(&files.local_path().display().to_string())
        );
    }

    #[test]
    fn local_config_is_searched_up_to_git_root() {
        let files = Files::new(None, Some("done_statuses = [\"処理済み\"]\n"));
        let nested = files.repo().join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        let paths = AppPaths {
            config_file: None,
            cache_dir: PathBuf::new(),
            log_dir: None,
            home: None,
            cwd: Some(nested),
        };

        let loaded = load(&paths, &env(&[])).unwrap();
        assert_eq!(
            loaded.permissions.local_config_path(),
            Some(files.local_path().as_path())
        );
        assert_eq!(done_statuses(&loaded), vec!["処理済み".to_string()]);
    }

    #[test]
    fn resolved_config_intersects_global_and_local_permissions() {
        let file = r#"
space_url = "https://example.backlog.com"
api_key = "key"

[permissions]
INFRA = ["issue:read", "issue:write"]
"#;
        let local = r#"
[permissions]
default = ["issue:read", "comment:read"]
"#;
        let loaded = load_with(Some(file), Some(local), &env(&[])).unwrap();
        let resolved = loaded.resolve().unwrap();
        assert_eq!(
            resolved
                .permissions
                .effective_project_permissions(&"INFRA".parse().unwrap()),
            std::collections::BTreeSet::from(["issue:read".parse().unwrap()])
        );
    }

    /// コメント・キーの並び順(default, MYAPP, INFRA)・日本語の値を含む fixture。
    /// login / logout がこれらを壊さないことを確かめるのに使う。
    const FIXTURE_CONFIG: &str = concat!(
        "# baloma のグローバル設定\n",
        "space_url = \"https://old.backlog.com\" # スペース URL\n",
        "api_key = \"old-key\" # API キー\n",
        "default_project = \"MYAPP\" # 既定プロジェクト\n",
        "done_statuses = [\"処理済み\", \"完了\"] # 完了扱いの状態\n",
        "\n",
        "# 権限設定\n",
        "[permissions]\n",
        "default = [\"issue:read\", \"comment:read\"] # 既定権限\n",
        "MYAPP = [\"issue:read\", \"issue:write\"]\n",
        "INFRA = [\"issue:read\"]\n",
    );

    /// fixture 内の `[permissions]` のキー並び順(default, MYAPP, INFRA)が保たれていることを確かめる。
    fn assert_permission_key_order_preserved(content: &str) {
        let default_pos = content
            .find("default = [\"issue:read\", \"comment:read\"]")
            .unwrap();
        let myapp_pos = content
            .find("MYAPP = [\"issue:read\", \"issue:write\"]")
            .unwrap();
        let infra_pos = content.find("INFRA = [\"issue:read\"]").unwrap();
        assert!(
            default_pos < myapp_pos,
            "default が MYAPP より前にありません"
        );
        assert!(myapp_pos < infra_pos, "MYAPP が INFRA より前にありません");
    }

    /// 変更していない値(コメント・default_project・done_statuses・[permissions])が
    /// login 後も残ることを確かめる。
    fn assert_unchanged_values_preserved(content: &str) {
        assert!(content.contains("# baloma のグローバル設定"));
        assert!(content.contains("# 権限設定"));
        assert!(content.contains("# 既定プロジェクト"));
        assert!(content.contains("# 完了扱いの状態"));
        assert!(content.contains(r#"default_project = "MYAPP""#));
        assert!(content.contains(r#"done_statuses = ["処理済み", "完了"]"#));
        assert!(content.contains("# 既定権限"));
        assert_permission_key_order_preserved(content);
    }

    #[test]
    fn login_updates_only_space_url_and_api_key() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, FIXTURE_CONFIG).unwrap();

        save_login("https://new.backlog.com", &ApiKey::new("new-key"), &path).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains(r#"space_url = "https://new.backlog.com""#));
        assert!(content.contains(r#"api_key = "new-key""#));
        assert_unchanged_values_preserved(&content);

        let parsed = parse_global(&content).unwrap();
        assert_eq!(parsed.space_url.as_deref(), Some("https://new.backlog.com"));
        assert_eq!(parsed.api_key.as_ref().map(ApiKey::expose), Some("new-key"));
        assert_eq!(parsed.default_project.as_deref(), Some("MYAPP"));
        assert_eq!(
            parsed.done_statuses,
            Some(vec!["処理済み".to_string(), "完了".to_string()])
        );
    }

    #[test]
    fn login_creates_file_when_missing() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");

        save_login("https://new.backlog.com", &ApiKey::new("new-key"), &path).unwrap();

        let parsed = parse_global(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed.space_url.as_deref(), Some("https://new.backlog.com"));
        assert_eq!(parsed.api_key.as_ref().map(ApiKey::expose), Some("new-key"));
    }

    #[test]
    fn logout_removes_only_api_key() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, FIXTURE_CONFIG).unwrap();

        let removed = remove_api_key(&path).unwrap();
        assert!(removed);

        let content = fs::read_to_string(&path).unwrap();
        assert!(!content.contains("api_key"));
        assert!(content.contains(r#"space_url = "https://old.backlog.com""#));
        assert_unchanged_values_preserved(&content);

        let parsed = parse_global(&content).unwrap();
        assert_eq!(parsed.api_key, None);
        assert_eq!(parsed.space_url.as_deref(), Some("https://old.backlog.com"));
    }

    #[test]
    fn logout_without_api_key_is_noop() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, "space_url = \"https://old.backlog.com\"\n").unwrap();

        let removed = remove_api_key(&path).unwrap();
        assert!(!removed);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "space_url = \"https://old.backlog.com\"\n"
        );
    }

    #[test]
    fn logout_without_existing_file_is_noop() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");

        let removed = remove_api_key(&path).unwrap();
        assert!(!removed);
        assert!(!path.exists());
    }

    fn isolated_tempdir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn project(key: &str) -> PermissionTarget {
        PermissionTarget::Project(key.parse().unwrap())
    }

    fn permission_set(items: &[&str]) -> BTreeSet<Permission> {
        items.iter().map(|s| s.parse().unwrap()).collect()
    }

    #[test]
    fn set_permissions_entry_replaces_only_the_target_key() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, FIXTURE_CONFIG).unwrap();

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &PermissionTarget::Default,
            &permission_set(&["comment:read", "issue:write", "issue:read"]),
        )
        .unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(
            content
                .contains(r#"default = ["issue:read", "issue:write", "comment:read"] # 既定権限"#)
        );
        assert!(content.contains(r#"MYAPP = ["issue:read", "issue:write"]"#));
        assert!(content.contains(r#"INFRA = ["issue:read"]"#));
        assert!(content.contains("# baloma のグローバル設定"));
        assert!(content.contains("# 権限設定"));
        assert!(content.contains(r#"done_statuses = ["処理済み", "完了"] # 完了扱いの状態"#));
        assert!(content.find("default = [\"issue").unwrap() < content.find("MYAPP = [").unwrap());
        parse_global(&content).unwrap();
    }

    #[test]
    fn set_permissions_entry_adds_missing_key_and_table() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, "# 設定\ndone_statuses = [\"完了\"]\n").unwrap();

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &project("NEWAPP"),
            &permission_set(&["attachment:read", "issue:read"]),
        )
        .unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.starts_with("# 設定\n"));
        assert!(content.contains("[permissions]"));
        assert!(content.contains(r#"NEWAPP = ["issue:read", "attachment:read"]"#));

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &project("OTHER"),
            &BTreeSet::new(),
        )
        .unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains(r#"OTHER = []"#));
        assert!(content.contains(r#"NEWAPP = "#));
    }

    #[test]
    fn set_permissions_entry_creates_missing_file() {
        let directory = isolated_tempdir();
        let path = directory.path().join(".baloma.toml");

        set_permissions_entry(
            ConfigLayer::Local,
            &path,
            &PermissionTarget::Default,
            &permission_set(&["issue:read"]),
        )
        .unwrap();

        let parsed = parse_global(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            parsed.permissions,
            Some(BTreeMap::from([(
                "default".to_string(),
                vec!["issue:read".to_string()]
            )]))
        );
    }

    #[test]
    fn remove_permissions_entry_removes_only_the_target_key() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, FIXTURE_CONFIG).unwrap();

        remove_permissions_entry(ConfigLayer::Global, &path, &project("MYAPP")).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(!content.contains("MYAPP = "));
        assert!(content.contains(r#"default = ["issue:read", "comment:read"] # 既定権限"#));
        assert!(content.contains(r#"INFRA = ["issue:read"]"#));
        assert!(content.contains("# 権限設定"));
        assert!(content.contains(r#"default_project = "MYAPP" # 既定プロジェクト"#));
    }

    #[test]
    fn removing_last_individual_entry_leaves_loadable_empty_table() {
        let global = "[permissions]\ndefault = [\"issue:read\"]\n";
        let files = Files::new(
            Some(global),
            Some("[permissions]\nMYAPP = [\"issue:read\"]\n"),
        );

        remove_permissions_entry(ConfigLayer::Local, &files.local_path(), &project("MYAPP"))
            .unwrap();

        let content = fs::read_to_string(files.local_path()).unwrap();
        assert!(content.contains("[permissions]"));
        let layers = files.load(&env(&[])).unwrap().permissions;
        let global_only = Files::new(Some(global), None)
            .load(&env(&[]))
            .unwrap()
            .permissions;
        let key: crate::project_key::ProjectKey = "MYAPP".parse().unwrap();
        assert!(
            layers
                .local_config()
                .unwrap()
                .project_keys()
                .next()
                .is_none()
        );
        assert_eq!(
            layers.effective_project_permissions(&key),
            global_only.effective_project_permissions(&key)
        );
        assert_eq!(
            layers.effective_project_permissions(&key),
            permission_set(&["issue:read"])
        );
    }

    #[test]
    fn remove_permissions_entry_is_noop_without_key_table_or_file() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");

        remove_permissions_entry(ConfigLayer::Global, &path, &project("MYAPP")).unwrap();
        assert!(!path.exists());

        fs::write(&path, "done_statuses = [\"完了\"]\n").unwrap();
        remove_permissions_entry(ConfigLayer::Global, &path, &project("MYAPP")).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "done_statuses = [\"完了\"]\n"
        );

        fs::write(&path, FIXTURE_CONFIG).unwrap();
        remove_permissions_entry(ConfigLayer::Global, &path, &project("ABSENT")).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), FIXTURE_CONFIG);
    }

    #[test]
    fn set_permissions_entry_rejects_non_table_permissions() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, "permissions = 1\n").unwrap();

        let error = set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &PermissionTarget::Default,
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert_eq!(error.code(), "config_invalid");
    }

    #[cfg(unix)]
    #[test]
    fn global_permissions_write_uses_private_modes() {
        use std::os::unix::fs::PermissionsExt;

        let directory = isolated_tempdir();
        let path = directory.path().join("baloma").join("config.toml");

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &PermissionTarget::Default,
            &permission_set(&["issue:read"]),
        )
        .unwrap();

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn local_permissions_write_keeps_existing_modes() {
        use std::os::unix::fs::PermissionsExt;

        let directory = isolated_tempdir();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        fs::set_permissions(&repo, fs::Permissions::from_mode(0o755)).unwrap();
        let path = repo.join(".baloma.toml");
        fs::write(
            &path,
            "[permissions]\ndefault = [\"issue:read\"]\nMYAPP = []\n",
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

        set_permissions_entry(
            ConfigLayer::Local,
            &path,
            &project("MYAPP"),
            &permission_set(&["issue:read"]),
        )
        .unwrap();
        remove_permissions_entry(ConfigLayer::Local, &path, &project("MYAPP")).unwrap();

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o640);
        assert_eq!(mode(&repo), 0o755);
    }

    #[cfg(unix)]
    #[test]
    fn local_permissions_write_creates_file_with_private_mode() {
        use std::os::unix::fs::PermissionsExt;

        let directory = isolated_tempdir();
        let path = directory.path().join(".baloma.toml");
        set_permissions_entry(
            ConfigLayer::Local,
            &path,
            &PermissionTarget::Default,
            &permission_set(&["issue:read"]),
        )
        .unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn new_local_config_path_is_git_root_when_under_git() {
        let root = PathBuf::from("/repo");
        let has_git = |dir: &Path| dir == Path::new("/repo");

        assert_eq!(
            new_local_config_path_with(Path::new("/repo/a/b"), has_git),
            Some(root.join(".baloma.toml"))
        );
        assert_eq!(
            new_local_config_path_with(Path::new("/repo"), has_git),
            Some(root.join(".baloma.toml"))
        );
    }

    #[test]
    fn new_local_config_path_uses_nearest_git_ancestor() {
        let has_git = |dir: &Path| dir == Path::new("/repo") || dir == Path::new("/repo/sub");
        assert_eq!(
            new_local_config_path_with(Path::new("/repo/sub/x"), has_git),
            Some(PathBuf::from("/repo/sub/.baloma.toml"))
        );
    }

    #[test]
    fn new_local_config_path_is_none_without_git() {
        assert_eq!(
            new_local_config_path_with(Path::new("/home/user/work"), |_| false),
            None
        );
    }

    #[test]
    fn find_local_config_path_stops_at_git_directory() {
        let directory = isolated_tempdir();
        let root = directory.path();
        fs::create_dir_all(root.join(".git")).unwrap();
        let nested = root.join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join(".baloma.toml"), "done_statuses = []\n").unwrap();

        let found = find_local_config_path(&nested, None);
        assert_eq!(found, Some(root.join(".baloma.toml")));
    }

    #[test]
    fn find_local_config_path_treats_git_file_as_boundary() {
        // worktree では .git はファイル
        let directory = isolated_tempdir();
        let root = directory.path();
        fs::write(root.join(".git"), "gitdir: /somewhere/else\n").unwrap();
        let nested = root.join("a");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join(".baloma.toml"), "done_statuses = []\n").unwrap();

        let found = find_local_config_path(&nested, None);
        assert_eq!(found, Some(root.join(".baloma.toml")));
    }

    #[test]
    fn find_local_config_path_found_at_intermediate_level() {
        let directory = isolated_tempdir();
        let root = directory.path();
        fs::create_dir_all(root.join(".git")).unwrap();
        let mid = root.join("a");
        let nested = mid.join("b");
        fs::create_dir_all(&nested).unwrap();
        fs::write(mid.join(".baloma.toml"), "done_statuses = []\n").unwrap();

        let found = find_local_config_path(&nested, None);
        assert_eq!(found, Some(mid.join(".baloma.toml")));
    }

    #[test]
    fn find_local_config_path_stops_at_home_when_no_git() {
        let directory = isolated_tempdir();
        let home = directory.path().join("home").join("user");
        let nested = home.join("work").join("repo");
        fs::create_dir_all(&nested).unwrap();
        fs::write(home.join(".baloma.toml"), "done_statuses = []\n").unwrap();

        // どの祖先にも .git は無い(境界判定を実ファイルシステムから切り離しているので、
        // 実行環境に /tmp/.git があっても影響しない)
        let found = find_local_config_path_with(&nested, Some(&home), |_| false);
        assert_eq!(found, Some(home.join(".baloma.toml")));
    }

    #[test]
    fn find_local_config_path_only_current_dir_without_git_or_home() {
        let directory = isolated_tempdir();
        let outside_home = directory.path().join("elsewhere");
        let nested = outside_home.join("work").join("repo");
        fs::create_dir_all(&nested).unwrap();
        let other_home = directory.path().join("home").join("someone-else");
        fs::create_dir_all(&other_home).unwrap();
        // .baloma.toml があっても探索範囲外(カレントだけを見る)なので見つからない
        fs::write(outside_home.join(".baloma.toml"), "done_statuses = []\n").unwrap();

        let found = find_local_config_path_with(&nested, Some(&other_home), |_| false);
        assert_eq!(found, None);
    }

    #[test]
    fn find_local_config_path_current_dir_only_finds_file_there() {
        let directory = isolated_tempdir();
        let outside_home = directory.path().join("elsewhere");
        fs::create_dir_all(&outside_home).unwrap();
        let other_home = directory.path().join("home").join("someone-else");
        fs::create_dir_all(&other_home).unwrap();
        fs::write(outside_home.join(".baloma.toml"), "done_statuses = []\n").unwrap();

        let found = find_local_config_path_with(&outside_home, Some(&other_home), |_| false);
        assert_eq!(found, Some(outside_home.join(".baloma.toml")));
    }

    #[test]
    fn save_failure_keeps_existing_path() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        let marker = path.join("existing");
        fs::create_dir(&path).unwrap();
        fs::write(&marker, "keep me").unwrap();

        // ディレクトリを設定ファイルとして読もうとして失敗する(既存の内容は保持される)
        let error =
            save_login("https://example.backlog.com", &ApiKey::new("key"), &path).unwrap_err();

        assert_eq!(error.code(), "config_invalid");
        assert_eq!(fs::read_to_string(marker).unwrap(), "keep me");
        assert!(path.is_dir());
    }

    #[test]
    fn read_optional_config_distinguishes_missing_and_invalid_utf8() {
        let directory = isolated_tempdir();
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

    #[cfg(unix)]
    #[test]
    fn write_failure_keeps_existing_file() {
        use std::os::unix::fs::PermissionsExt;

        let directory = isolated_tempdir();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let path = repo.join(".baloma.toml");
        let original = "[permissions]\ndefault = [\"issue:read\"]\n";
        fs::write(&path, original).unwrap();
        fs::set_permissions(&repo, fs::Permissions::from_mode(0o500)).unwrap();

        let result = set_permissions_entry(
            ConfigLayer::Local,
            &path,
            &PermissionTarget::Default,
            &BTreeSet::new(),
        );
        fs::set_permissions(&repo, fs::Permissions::from_mode(0o700)).unwrap();

        let error = result.unwrap_err();
        assert_eq!(error.code(), "internal_error");
        assert!(error.message.contains(".baloma.toml"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(fs::read_dir(&repo).unwrap().count(), 1);
    }
}
