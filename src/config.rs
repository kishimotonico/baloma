#[cfg(test)]
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::Deserialize;
use toml_edit::{DocumentMut, value};
use url::Url;

use crate::error::BalomaError;
use crate::permission::{Permission, PermissionConfig, PermissionLayers, PermissionTarget};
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub space_url: Option<String>,
    pub api_key: Option<ApiKey>,
    pub default_project: Option<String>,
    #[serde(default)]
    pub done_statuses: Option<Vec<String>>,
    /// `[permissions]` の生のテーブル(キー→権限文字列の配列)。読み込み時の検証入力として
    /// 使うだけで、書き戻しには使わない(書き戻しは `save_login` / `remove_api_key_from_file`
    /// が toml_edit でファイルを直接編集する)。検証済みの形は `LoadedConfig` が持つ。
    #[serde(default)]
    pub permissions: Option<BTreeMap<String, Vec<String>>>,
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
    pub permissions: PermissionLayers,
}

#[derive(Debug, Clone, Default)]
pub struct LoadedConfig {
    pub config: Config,
    pub space_url_source: Option<ConfigSource>,
    pub api_key_source: Option<ConfigSource>,
    pub default_project_source: Option<ConfigSource>,
    /// `.baloma.toml` 由来の done_statuses 上書き。設定ファイル側の `config.done_statuses` とは別。
    local_done_statuses: Option<Vec<String>>,
    /// グローバル設定ファイルのパス。ファイルが実際に存在する(読める内容がある)ときだけ持つ。
    global_config_path: Option<PathBuf>,
    /// グローバル設定の `[permissions]` を検証した形。`[permissions]` がなければ `None`。
    global_permissions: Option<PermissionConfig>,
    /// 探索で見つかったローカル設定ファイルのパス。見つからなければ `None`。
    local_config_path: Option<PathBuf>,
    /// ローカル設定の `[permissions]` を検証した形。`[permissions]` がなければ `None`。
    local_permissions: Option<PermissionConfig>,
    /// 読み込んだグローバル設定ファイルの内容。なければ(空も含む)`None`。
    global_content: Option<String>,
    /// 読み込んだローカル設定ファイルの内容。なければ(空も含む)`None`。
    local_content: Option<String>,
}

/// 読み込み時点のファイルの内容(なかったことも含む)。保存の直前に今の内容と比べ、
/// 対話中に書き換えられていないかを確かめる。
#[derive(Debug)]
pub struct ConfigSnapshot {
    files: Vec<(PathBuf, Option<String>)>,
}

impl ConfigSnapshot {
    /// どれかのファイルが読み込み時点から変わっていれば `config_changed` を返す。
    pub fn ensure_unchanged(&self) -> Result<(), BalomaError> {
        for (path, content) in &self.files {
            if read_optional_config(path, "設定ファイル")? != *content {
                return Err(BalomaError::config_changed());
            }
        }
        Ok(())
    }
}

impl LoadedConfig {
    /// `global_path` と `local_path`(ない場合は `None`)について、読み込み時点の内容を控える。
    /// 新規作成先のパスを渡したときは、そこにファイルがなかったことを控える。
    pub fn snapshot(&self, global_path: PathBuf, local_path: Option<PathBuf>) -> ConfigSnapshot {
        let mut files = vec![(global_path, self.global_content.clone())];
        if let Some(path) = local_path {
            files.push((path, self.local_content.clone()));
        }
        ConfigSnapshot { files }
    }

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
            permissions: self.permission_layers(),
        })
    }

    /// 認証情報がなくても組み立てられる、権限の層ごとの設定。
    pub fn permission_layers(&self) -> PermissionLayers {
        PermissionLayers::new(
            self.global_config_path.clone(),
            self.global_permissions.clone(),
            self.local_config_path.clone(),
            self.local_permissions.clone(),
        )
    }
}

pub fn config_file_path() -> Option<PathBuf> {
    ProjectDirs::from("", "", "baloma").map(|dirs| dirs.config_dir().join("config.toml"))
}

pub fn load() -> Result<LoadedConfig, BalomaError> {
    let global_path = config_file_path();
    let file_content = global_path
        .as_deref()
        .map(|path| read_optional_config(path, "設定ファイル"))
        .transpose()?
        .flatten();
    let env = std::env::vars().collect::<HashMap<_, _>>();
    let mut loaded = merge_config(file_content.as_deref(), &env, global_path.as_deref())?;
    loaded.global_config_path = if file_content.is_some() {
        global_path
    } else {
        None
    };
    loaded.global_content = file_content;
    if let Some((path, content)) = local_config_file()? {
        apply_local_config(&mut loaded, &content, &path)?;
        loaded.local_config_path = Some(path);
        loaded.local_content = Some(content);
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

/// `auth login` の保存。グローバル設定の `space_url` と `api_key` だけを更新し、
/// ほかの設定(コメント・`[permissions]` など)はファイルの記述をそのまま残す。
/// ファイルがなければ新規作成する。
pub fn save_login(space_url: &str, api_key: &ApiKey) -> Result<PathBuf, BalomaError> {
    let path = config_file_path()
        .ok_or_else(|| BalomaError::internal_error("設定ディレクトリを解決できません"))?;
    write_login_to_path(space_url, api_key, &path)?;
    Ok(path)
}

fn write_login_to_path(space_url: &str, api_key: &ApiKey, path: &Path) -> Result<(), BalomaError> {
    let mut doc = read_document(path)?;
    doc["space_url"] = value(space_url);
    doc["api_key"] = value(api_key.expose());
    write_document(&doc, path)
}

/// `auth logout` の保存。グローバル設定の `api_key` キーだけを削除する
/// (`space_url` を含むほかの設定は残す)。
pub fn remove_api_key_from_file() -> Result<bool, BalomaError> {
    let Some(path) = config_file_path() else {
        return Ok(false);
    };
    remove_api_key_from_path(&path)
}

fn remove_api_key_from_path(path: &Path) -> Result<bool, BalomaError> {
    let Some(content) = read_optional_config(path, "設定ファイル")? else {
        return Ok(false);
    };
    let mut doc = parse_document(&content)?;

    if doc.get("api_key").is_none() {
        return Ok(false);
    }

    doc.as_table_mut().remove("api_key");
    write_document(&doc, path)?;
    Ok(true)
}

/// 既存ファイルを `DocumentMut` として読み込む。ファイルがなければ空のドキュメントを返す。
fn read_document(path: &Path) -> Result<DocumentMut, BalomaError> {
    match read_optional_config(path, "設定ファイル")? {
        Some(content) => parse_document(&content),
        None => Ok(DocumentMut::new()),
    }
}

fn parse_document(content: &str) -> Result<DocumentMut, BalomaError> {
    content
        .parse::<DocumentMut>()
        .map_err(|e| BalomaError::config_invalid(format!("設定ファイルの形式が不正です: {e}")))
}

/// グローバル設定の `doc` を `path` へ書き込む。親ディレクトリは 0700、ファイルは 0600 にする。
fn write_document(doc: &DocumentMut, path: &Path) -> Result<(), BalomaError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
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

    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        fs::Permissions::from_mode(0o600)
    };
    // Windows ではユーザープロファイル配下の既定のアクセス権に任せる
    #[cfg(not(unix))]
    let permissions = fs::Permissions::readonly(false);
    replace_file(path, &doc.to_string(), Some(permissions))
}

/// リポジトリ内のローカル設定の `doc` を `path` へ書き込む。親ディレクトリには触れず、
/// 既存ファイルのパーミッションを引き継ぐ。新規作成のときは umask に任せる。
fn write_local_document(doc: &DocumentMut, path: &Path) -> Result<(), BalomaError> {
    let permissions = fs::metadata(path)
        .ok()
        .map(|metadata| metadata.permissions());
    replace_file(path, &doc.to_string(), permissions)
}

/// `content` を `path` へアトミックに書き込む。一時ファイルへ書いてから置換し、
/// 失敗時は既存のファイルを残す。`permissions` が `None` なら通常の作成(umask 任せ)にする。
fn replace_file(
    path: &Path,
    content: &str,
    permissions: Option<fs::Permissions>,
) -> Result<(), BalomaError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut file = create_temp_file(parent, permissions.as_ref())?;
    write_temp_config(&mut file, content.as_bytes())?;
    if let Some(permissions) = permissions {
        file.as_file_mut()
            .set_permissions(permissions)
            .map_err(|e| {
                BalomaError::internal_error(format!("設定ファイルの権限を設定できません: {e}"))
            })?;
    }
    persist_temp_config(file, path)
}

/// unix では `permissions` を作成時の mode にして、書き込み中も広い権限にならないようにする。
fn create_temp_file(
    parent: &Path,
    permissions: Option<&fs::Permissions>,
) -> Result<tempfile::NamedTempFile, BalomaError> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // 指定がなければ通常のファイルと同じく umask に任せる
        builder.permissions(
            permissions
                .cloned()
                .unwrap_or_else(|| fs::Permissions::from_mode(0o666)),
        );
    }
    #[cfg(not(unix))]
    let _ = permissions;
    builder.tempfile_in(parent).map_err(|e| {
        BalomaError::internal_error(format!("設定ファイルの一時ファイルを作成できません: {e}"))
    })
}

/// `[permissions]` を書き換える層。ファイルの作り方(パーミッション)が異なる。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigLayer {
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
pub fn set_permissions_entry(
    layer: ConfigLayer,
    path: &Path,
    target: &PermissionTarget,
    permissions: &BTreeSet<Permission>,
) -> Result<(), BalomaError> {
    let mut doc = read_document(path)?;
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

/// `path` の `[permissions]` から `target` のキーを削除する。キーがあって削除したときだけ
/// `true`(何も書き換えないときはファイルに触れない)。
pub fn remove_permissions_entry(
    layer: ConfigLayer,
    path: &Path,
    target: &PermissionTarget,
) -> Result<bool, BalomaError> {
    let Some(content) = read_optional_config(path, "設定ファイル")? else {
        return Ok(false);
    };
    let mut doc = parse_document(&content)?;
    let Some(table) = permissions_table_mut(&mut doc, false)? else {
        return Ok(false);
    };
    if table.remove(target.config_key()).is_none() {
        return Ok(false);
    }
    layer.write(&doc, path)?;
    Ok(true)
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

/// `file_path` はグローバル設定ファイルのパス。分かっている場合はエラーの message に付ける
/// (`[permissions]` の設定エラーがどのファイルの誤りかを示すため)。
pub fn merge_config(
    file_content: Option<&str>,
    env: &HashMap<String, String>,
    file_path: Option<&Path>,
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
        loaded.config.permissions = file.permissions.clone();
        if let Some(raw) = &file.permissions {
            loaded.global_permissions =
                Some(PermissionConfig::parse(raw).map_err(|e| attach_config_path(e, file_path))?);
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
    config.permissions = raw.permissions;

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

/// カレントディレクトリから探索を始め、見つかった `.baloma.toml` とその内容を返す。
/// 空のファイル(トリムして空文字)は「見つからなかった」のと同じ扱いにする。
fn local_config_file() -> Result<Option<(PathBuf, String)>, BalomaError> {
    let start = std::env::current_dir().map_err(|error| {
        BalomaError::config_invalid(format!(
            "{LOCAL_CONFIG_FILE} の場所を解決できません: {error}"
        ))
    })?;
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    let Some(path) = find_local_config_path(&start, home.as_deref()) else {
        return Ok(None);
    };
    let content = read_optional_config(&path, LOCAL_CONFIG_FILE)?;
    Ok(content.map(|content| (path, content)))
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
pub fn new_local_config_path(start: &Path) -> Option<PathBuf> {
    new_local_config_path_with(start, git_ancestor_marker)
}

fn new_local_config_path_with(start: &Path, has_git: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    git_root(start, &has_git).map(|root| root.join(LOCAL_CONFIG_FILE))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalConfigFile {
    #[serde(default)]
    done_statuses: Option<Vec<String>>,
    #[serde(default)]
    permissions: Option<BTreeMap<String, Vec<String>>>,
}

/// `path` はエラーメッセージにファイルパスを付けるためだけに使う(`.baloma.toml` の
/// 探索が親ディレクトリまで及ぶようになったので、どのファイルの誤りかを示す)。
fn apply_local_config(
    loaded: &mut LoadedConfig,
    content: &str,
    path: &Path,
) -> Result<(), BalomaError> {
    let local: LocalConfigFile = toml::from_str(content).map_err(|e| {
        BalomaError::config_invalid(format!(
            "{LOCAL_CONFIG_FILE} の形式が不正です ({}): {e}",
            path.display()
        ))
    })?;
    if let Some(done_statuses) = local.done_statuses {
        loaded.local_done_statuses = Some(done_statuses);
    }
    if let Some(raw) = &local.permissions {
        loaded.local_permissions =
            Some(PermissionConfig::parse(raw).map_err(|e| attach_config_path(e, Some(path)))?);
    }
    Ok(())
}

/// `PermissionConfig::parse` の失敗にファイルパスを付ける。`PermissionConfig` 自体は
/// どのファイル由来かを知らないので、呼び出し側のここで包む。
fn attach_config_path(mut error: BalomaError, path: Option<&Path>) -> BalomaError {
    if let Some(path) = path {
        error.message = format!("{} ({})", error.message, path.display());
    }
    error
}

#[cfg(test)]
pub(crate) fn merge_config_with_local(
    file_content: Option<&str>,
    local_content: Option<&str>,
    env: &HashMap<String, String>,
) -> Result<LoadedConfig, BalomaError> {
    let mut loaded = merge_config(file_content, env, None)?;
    if let Some(content) = local_content.filter(|content| !content.trim().is_empty()) {
        apply_local_config(&mut loaded, content, Path::new(LOCAL_CONFIG_FILE))?;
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

        let loaded = merge_config(Some(file), &env, None).unwrap();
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
        let loaded = merge_config(Some(file), &env(&[]), None).unwrap();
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
        let loaded = merge_config(Some(file), &env, None).unwrap();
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
        let loaded = merge_config(Some(file), &env, None).unwrap();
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
        let loaded = merge_config(None, &env(&[]), None).unwrap();
        assert_eq!(loaded.resolved_done_statuses(), default_done_statuses());
    }

    #[test]
    fn done_statuses_global_config_replaces_builtin() {
        let file = r#"
done_statuses = ["処理済み", "完了"]
"#;
        let loaded = merge_config(Some(file), &env(&[]), None).unwrap();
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
        let error = merge_config(Some("unknown = true\n"), &env(&[]), None).unwrap_err();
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
        let loaded = merge_config(Some(file), &env(&[]), None).unwrap();
        assert!(loaded.global_permissions.is_some());
        assert_eq!(
            loaded.config.permissions.as_ref().unwrap().get("MYAPP"),
            Some(&vec!["issue:read".to_string(), "issue:write".to_string()])
        );
    }

    #[test]
    fn permissions_invalid_key_is_config_invalid() {
        let file = r#"
[permissions]
myapp = ["issue:read"]
"#;
        let error = merge_config(Some(file), &env(&[]), None).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("myapp"));
    }

    #[test]
    fn permissions_api_in_individual_setting_is_config_invalid() {
        let local = r#"
[permissions]
MYAPP = ["api:read"]
"#;
        let error = merge_config_with_local(None, Some(local), &env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("MYAPP"));
    }

    #[test]
    fn permissions_error_includes_global_config_file_path() {
        let file = r#"
[permissions]
myapp = ["issue:read"]
"#;
        let path = Path::new("/home/user/.config/baloma/config.toml");
        let error = merge_config(Some(file), &env(&[]), Some(path)).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("myapp"));
        assert!(
            error
                .message
                .contains("/home/user/.config/baloma/config.toml")
        );
    }

    #[test]
    fn permissions_error_includes_local_config_file_path() {
        let local = r#"
[permissions]
MYAPP = ["api:read"]
"#;
        let path = Path::new("/repo/.baloma.toml");
        let mut loaded = merge_config(None, &env(&[]), None).unwrap();
        let error = apply_local_config(&mut loaded, local, path).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("MYAPP"));
        assert!(error.message.contains("/repo/.baloma.toml"));
    }

    #[test]
    fn permissions_error_omits_path_when_unknown() {
        let file = r#"
[permissions]
myapp = ["issue:read"]
"#;
        let error = merge_config(Some(file), &env(&[]), None).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(!error.message.contains(".toml"));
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
        let loaded = merge_config_with_local(Some(file), Some(local), &env(&[])).unwrap();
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

        write_login_to_path("https://new.backlog.com", &ApiKey::new("new-key"), &path).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains(r#"space_url = "https://new.backlog.com""#));
        assert!(content.contains(r#"api_key = "new-key""#));
        assert_unchanged_values_preserved(&content);

        let parsed = parse_file_config(&content).unwrap();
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

        write_login_to_path("https://new.backlog.com", &ApiKey::new("new-key"), &path).unwrap();

        let parsed = parse_file_config(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed.space_url.as_deref(), Some("https://new.backlog.com"));
        assert_eq!(parsed.api_key.as_ref().map(ApiKey::expose), Some("new-key"));
    }

    #[test]
    fn logout_removes_only_api_key() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, FIXTURE_CONFIG).unwrap();

        let removed = remove_api_key_from_path(&path).unwrap();
        assert!(removed);

        let content = fs::read_to_string(&path).unwrap();
        assert!(!content.contains("api_key"));
        assert!(content.contains(r#"space_url = "https://old.backlog.com""#));
        assert_unchanged_values_preserved(&content);

        let parsed = parse_file_config(&content).unwrap();
        assert_eq!(parsed.api_key, None);
        assert_eq!(parsed.space_url.as_deref(), Some("https://old.backlog.com"));
    }

    #[test]
    fn logout_without_api_key_is_noop() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, "space_url = \"https://old.backlog.com\"\n").unwrap();

        let removed = remove_api_key_from_path(&path).unwrap();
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

        let removed = remove_api_key_from_path(&path).unwrap();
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
        parse_file_config(&content).unwrap();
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

        let parsed = parse_file_config(&fs::read_to_string(&path).unwrap()).unwrap();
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

        assert!(remove_permissions_entry(ConfigLayer::Global, &path, &project("MYAPP")).unwrap());

        let content = fs::read_to_string(&path).unwrap();
        assert!(!content.contains("MYAPP = "));
        assert!(content.contains(r#"default = ["issue:read", "comment:read"] # 既定権限"#));
        assert!(content.contains(r#"INFRA = ["issue:read"]"#));
        assert!(content.contains("# 権限設定"));
        assert!(content.contains(r#"default_project = "MYAPP" # 既定プロジェクト"#));
    }

    #[test]
    fn removing_last_individual_entry_leaves_loadable_empty_table() {
        let directory = isolated_tempdir();
        let path = directory.path().join(".baloma.toml");
        fs::write(&path, "[permissions]\nMYAPP = [\"issue:read\"]\n").unwrap();

        assert!(remove_permissions_entry(ConfigLayer::Local, &path, &project("MYAPP")).unwrap());

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("[permissions]"));
        let raw = parse_file_config(&content).unwrap().permissions.unwrap();
        assert!(raw.is_empty());

        let global = PermissionConfig::parse(&BTreeMap::from([(
            "default".to_string(),
            vec!["issue:read".to_string()],
        )]))
        .unwrap();
        let local = PermissionConfig::parse(&raw).unwrap();
        let layers = PermissionLayers::new(None, Some(global.clone()), None, Some(local));
        let global_only = PermissionLayers::new(None, Some(global), None, None);
        let key: crate::project_key::ProjectKey = "MYAPP".parse().unwrap();
        assert_eq!(
            layers.effective_project_permissions(&key),
            global_only.effective_project_permissions(&key)
        );
        assert_eq!(
            layers.effective_project_permissions(&key),
            permission_set(&["issue:read"])
        );
    }

    #[cfg(unix)]
    #[test]
    fn temp_file_is_created_with_the_requested_mode() {
        use std::os::unix::fs::PermissionsExt;

        let directory = isolated_tempdir();
        let mode = |file: &tempfile::NamedTempFile| {
            file.as_file().metadata().unwrap().permissions().mode() & 0o777
        };

        let private = fs::Permissions::from_mode(0o600);
        let file = create_temp_file(directory.path(), Some(&private)).unwrap();
        assert_eq!(mode(&file), 0o600);

        let file = create_temp_file(directory.path(), None).unwrap();
        assert_eq!(mode(&file) & 0o600, 0o600);
    }

    #[test]
    fn remove_permissions_entry_is_noop_without_key_table_or_file() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");

        assert!(!remove_permissions_entry(ConfigLayer::Global, &path, &project("MYAPP")).unwrap());
        assert!(!path.exists());

        fs::write(&path, "done_statuses = [\"完了\"]\n").unwrap();
        assert!(!remove_permissions_entry(ConfigLayer::Global, &path, &project("MYAPP")).unwrap());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "done_statuses = [\"完了\"]\n"
        );

        fs::write(&path, FIXTURE_CONFIG).unwrap();
        assert!(!remove_permissions_entry(ConfigLayer::Global, &path, &project("ABSENT")).unwrap());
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
        assert!(remove_permissions_entry(ConfigLayer::Local, &path, &project("MYAPP")).unwrap());

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o640);
        assert_eq!(mode(&repo), 0o755);
    }

    #[cfg(unix)]
    #[test]
    fn local_permissions_write_creates_file_with_umask_mode() {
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
        let reference = directory.path().join("reference");
        fs::write(&reference, "").unwrap();

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        // umask に従う通常の作成と同じ(0600 に絞らない)
        assert_eq!(mode(&path), mode(&reference));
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
        let error = write_login_to_path("https://example.backlog.com", &ApiKey::new("key"), &path)
            .unwrap_err();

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

    #[test]
    fn injected_write_failure_keeps_existing_file_and_removes_temp_file() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, "original = true\n").unwrap();
        FAIL_NEXT_WRITE.with(|fail| fail.set(true));

        let error = write_login_to_path("https://example.backlog.com", &ApiKey::new("key"), &path)
            .unwrap_err();

        assert_eq!(error.code(), "internal_error");
        assert_eq!(fs::read_to_string(&path).unwrap(), "original = true\n");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn injected_persist_failure_keeps_existing_file_and_removes_temp_file() {
        let directory = isolated_tempdir();
        let path = directory.path().join("config.toml");
        fs::write(&path, "original = true\n").unwrap();
        FAIL_NEXT_PERSIST.with(|fail| fail.set(true));

        let error = write_login_to_path("https://example.backlog.com", &ApiKey::new("key"), &path)
            .unwrap_err();

        assert_eq!(error.code(), "internal_error");
        assert_eq!(fs::read_to_string(&path).unwrap(), "original = true\n");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    fn snapshot_of(files: &[(&Path, Option<&str>)]) -> ConfigSnapshot {
        ConfigSnapshot {
            files: files
                .iter()
                .map(|(path, content)| (path.to_path_buf(), content.map(str::to_string)))
                .collect(),
        }
    }

    #[test]
    fn snapshot_passes_when_nothing_changed() {
        let directory = isolated_tempdir();
        let global = directory.path().join("config.toml");
        let local = directory.path().join(LOCAL_CONFIG_FILE);
        fs::write(&global, "a = 1\n").unwrap();

        let snapshot = snapshot_of(&[(&global, Some("a = 1\n")), (&local, None)]);

        snapshot.ensure_unchanged().unwrap();
    }

    #[test]
    fn snapshot_detects_changed_global() {
        let directory = isolated_tempdir();
        let global = directory.path().join("config.toml");
        let local = directory.path().join(LOCAL_CONFIG_FILE);
        fs::write(&global, "a = 2\n").unwrap();

        let snapshot = snapshot_of(&[(&global, Some("a = 1\n")), (&local, None)]);

        assert_eq!(
            snapshot.ensure_unchanged().unwrap_err().code(),
            "config_changed"
        );
    }

    #[test]
    fn snapshot_detects_changed_local() {
        let directory = isolated_tempdir();
        let global = directory.path().join("config.toml");
        let local = directory.path().join(LOCAL_CONFIG_FILE);
        fs::write(&global, "a = 1\n").unwrap();
        fs::write(&local, "b = 2\n").unwrap();

        let snapshot = snapshot_of(&[(&global, Some("a = 1\n")), (&local, Some("b = 1\n"))]);

        assert_eq!(
            snapshot.ensure_unchanged().unwrap_err().code(),
            "config_changed"
        );
    }

    #[test]
    fn snapshot_detects_file_created_after_loading() {
        let directory = isolated_tempdir();
        let global = directory.path().join("config.toml");
        let local = directory.path().join(LOCAL_CONFIG_FILE);
        fs::write(&local, "b = 1\n").unwrap();

        let snapshot = snapshot_of(&[(&global, None), (&local, None)]);

        assert_eq!(
            snapshot.ensure_unchanged().unwrap_err().code(),
            "config_changed"
        );
    }

    #[test]
    fn snapshot_detects_file_removed_after_loading() {
        let directory = isolated_tempdir();
        let global = directory.path().join("config.toml");

        let snapshot = snapshot_of(&[(&global, Some("a = 1\n"))]);

        assert_eq!(
            snapshot.ensure_unchanged().unwrap_err().code(),
            "config_changed"
        );
    }
}
