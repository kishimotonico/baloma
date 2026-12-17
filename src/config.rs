//! 設定(credentials.toml・config.toml・.baloma.toml・環境変数)の読み込みと、層×範囲の解決。
//! 設定ファイルの書き込みは [`write`]。

mod write;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::environment::{AppPaths, EnvVars};
use crate::error::{BalomaError, Reason};
use crate::permission::{
    Layer, PermissionConfig, PermissionLayers, PermissionTarget, parse_permissions,
};
use crate::project_key::ProjectKey;
use crate::secrets::ApiKey;
use crate::space::SpaceHost;

pub(crate) use write::{
    ConfigLayer, remove_credential, remove_permissions_entry, save_credential,
    set_permissions_entry,
};

pub(crate) const ENV_SPACE_URL: &str = "BALOMA_SPACE_URL";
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

/// 認証情報の出どころ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigSource {
    Env,
    File,
}

/// 使えるスペース1つ分の認証情報。
#[derive(Debug, Clone)]
pub(crate) struct SpaceCredential {
    pub host: SpaceHost,
    pub api_key: ApiKey,
    pub source: ConfigSource,
}

/// 使えるスペースの一覧(ホスト順)。環境変数があればそのスペース1つだけで、`credentials.toml` は読まない。
#[derive(Debug, Clone, Default)]
pub(crate) struct Credentials {
    spaces: Vec<SpaceCredential>,
    /// `usable_in` の外で使えないスペースが登録されている
    has_outside: bool,
}

impl Credentials {
    /// 使えるスペースがないときのエラー。登録はあるが場所の外なら、その旨を伝える。
    pub(crate) fn none_usable_error(&self) -> BalomaError {
        if self.has_outside {
            BalomaError::new(
                crate::error::ErrorKind::ConfigMissing,
                "この場所で使えるスペースがありません",
                None,
            )
            .with_reason(Reason::NoUsableSpaceHere)
        } else {
            credentials_missing()
        }
    }

    pub(crate) fn spaces(&self) -> &[SpaceCredential] {
        &self.spaces
    }

    pub(crate) fn hosts(&self) -> impl Iterator<Item = &SpaceHost> {
        self.spaces.iter().map(|space| &space.host)
    }
}

/// 使えるスペースが1つもないときのエラー。hint は CLI 側(cli/hint.rs)で付ける。
pub(crate) fn credentials_missing() -> BalomaError {
    BalomaError::new(
        crate::error::ErrorKind::ConfigMissing,
        "スペースの認証情報が未設定です",
        None,
    )
}

/// 環境変数の URL と API キーの組。どちらも空や空白だけなら `None`、片方だけなら設定エラー。
pub(crate) fn env_credential(env: &EnvVars) -> Result<Option<SpaceCredential>, BalomaError> {
    let url = env.get(ENV_SPACE_URL).and_then(non_empty);
    let api_key = env.get(ENV_API_KEY).and_then(non_empty);
    match (url, api_key) {
        (Some(url), Some(api_key)) => Ok(Some(SpaceCredential {
            host: SpaceHost::parse_input(&url).map_err(|mut error| {
                error.message = format!("環境変数 {ENV_SPACE_URL} が不正です: {url}");
                error
            })?,
            api_key: ApiKey::new(api_key),
            source: ConfigSource::Env,
        })),
        (None, None) => Ok(None),
        _ => Err(BalomaError::config_invalid_with_hint(
            format!("環境変数 {ENV_SPACE_URL} と {ENV_API_KEY} は片方だけでは使えません"),
            "両方を設定するか、両方とも外してください",
        )),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialsFile {
    #[serde(default)]
    spaces: BTreeMap<String, CredentialsEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialsEntry {
    api_key: ApiKey,
    usable_in: Option<Vec<PathBuf>>,
}

/// `credentials.toml` の1スペース分。
#[derive(Debug, Clone)]
pub(crate) struct FileCredential {
    pub api_key: ApiKey,
    /// 使える場所。`None` ならどこでも使える
    pub usable_in: Option<Vec<PathBuf>>,
}

/// `credentials.toml` の中身(ホスト順)。ファイルがなければ空。環境変数は見ない。
pub(crate) fn read_credentials_file(
    path: &Path,
) -> Result<BTreeMap<SpaceHost, FileCredential>, BalomaError> {
    let Some(content) = read_optional_config(path, "認証情報ファイル")? else {
        return Ok(BTreeMap::new());
    };
    let file: CredentialsFile =
        toml::from_str(&content).map_err(|e| credentials_format_error(path, &content, e.span()))?;
    file.spaces
        .into_iter()
        .map(|(host, entry)| {
            let host = SpaceHost::parse_config(&host).map_err(|mut error| {
                error.message = format!("{} ({})", error.message, path.display());
                error
            })?;
            if entry.api_key.expose().trim().is_empty() {
                return Err(credentials_invalid(
                    path,
                    &format!("{host} の api_key が空です"),
                ));
            }
            if let Some(places) = &entry.usable_in {
                if places.is_empty() {
                    return Err(credentials_invalid(
                        path,
                        &format!("{host} の usable_in が空です"),
                    ));
                }
                if let Some(place) = places.iter().find(|place| !place.is_absolute()) {
                    return Err(credentials_invalid(
                        path,
                        &format!(
                            "{host} の usable_in は絶対パスで書いてください: {}",
                            place.display()
                        ),
                    ));
                }
            }
            Ok((
                host,
                FileCredential {
                    api_key: entry.api_key,
                    usable_in: entry.usable_in,
                },
            ))
        })
        .collect()
}

/// 認証情報ファイルの読み込み失敗。API キーが混ざりうるので、ライブラリのメッセージは使わず位置だけを示す。
pub(crate) fn credentials_format_error(
    path: &Path,
    content: &str,
    span: Option<std::ops::Range<usize>>,
) -> BalomaError {
    let Some(start) = span.map(|span| span.start.min(content.len())) else {
        return credentials_invalid(path, "TOML として読めません");
    };
    let before = content.get(..start).unwrap_or_default();
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |line| line.chars().count())
        + 1;
    credentials_invalid(path, &format!("{line} 行目 {column} 桁目"))
}

fn credentials_invalid(path: &Path, detail: &str) -> BalomaError {
    BalomaError::config_invalid_with_hint(
        format!(
            "認証情報ファイルの形式が不正です ({}): {detail}",
            path.display()
        ),
        "`[spaces.\"<ホスト>\"]` の下に `api_key = \"...\"` の形で書いてください。`usable_in` を書くなら絶対パスの空でない配列にしてください",
    )
}

/// 登録したスペース1つ分。使える場所の判定結果を持つ。
#[derive(Debug, Clone)]
pub(crate) struct RegisteredSpace {
    pub credential: SpaceCredential,
    pub usable_in: Option<Vec<PathBuf>>,
    pub usable_here: bool,
}

/// 登録したスペースを、使える場所の外も含めてすべて返す(ホスト順)。環境変数があればそのスペース
/// 1つで、`usable_in` は関係ない。
pub(crate) fn registered_spaces(
    paths: &AppPaths,
    env: &EnvVars,
) -> Result<Vec<RegisteredSpace>, BalomaError> {
    if let Some(credential) = env_credential(env)? {
        return Ok(vec![RegisteredSpace {
            credential,
            usable_in: None,
            usable_here: true,
        }]);
    }
    let file = match &paths.credentials_file {
        Some(path) => read_credentials_file(path)?,
        None => BTreeMap::new(),
    };
    // 解決できないまま使えない扱いにすると、探索の送り先が変わりうるので失敗させる
    let cwd = if file.values().any(|entry| entry.usable_in.is_some()) {
        Some(resolved_cwd(paths)?)
    } else {
        None
    };
    file.into_iter()
        .map(|(host, entry)| {
            let usable_here = match (&entry.usable_in, &cwd) {
                (Some(places), Some(cwd)) => is_under_any(places, cwd)?,
                _ => true,
            };
            Ok(RegisteredSpace {
                usable_here,
                usable_in: entry.usable_in,
                credential: SpaceCredential {
                    host,
                    api_key: entry.api_key,
                    source: ConfigSource::File,
                },
            })
        })
        .collect()
}

fn resolved_cwd(paths: &AppPaths) -> Result<PathBuf, BalomaError> {
    let cwd = paths.cwd.as_deref().ok_or_else(|| {
        BalomaError::config_invalid(
            "usable_in を判定できません: カレントディレクトリを取得できません",
        )
    })?;
    dunce::canonicalize(cwd).map_err(|e| {
        BalomaError::config_invalid(format!(
            "usable_in を判定できません: カレントディレクトリを解決できません ({}): {e}",
            cwd.display()
        ))
    })
}

/// 解決済みの `cwd` が `places` のどれかの配下(要素単位)にあるか。存在しないパスは一致しないだけで、
/// それ以外の解決の失敗はエラー。
fn is_under_any(places: &[PathBuf], cwd: &Path) -> Result<bool, BalomaError> {
    let mut matched = false;
    for place in places {
        match dunce::canonicalize(place) {
            Ok(resolved) => matched |= cwd.starts_with(&resolved),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(e) => {
                return Err(BalomaError::config_invalid(format!(
                    "usable_in のパスを解決できません ({}): {e}",
                    place.display()
                )));
            }
        }
    }
    Ok(matched)
}

/// 使えるスペースの認証情報。`auth` のコマンドはこれだけを使い、設定ファイルは読まない。
pub(crate) fn load_credentials(
    paths: &AppPaths,
    env: &EnvVars,
) -> Result<Credentials, BalomaError> {
    let (usable, outside): (Vec<_>, Vec<_>) = registered_spaces(paths, env)?
        .into_iter()
        .partition(|space| space.usable_here);
    Ok(Credentials {
        spaces: usable.into_iter().map(|space| space.credential).collect(),
        has_outside: !outside.is_empty(),
    })
}

/// 認証情報ファイルのパス。書き込む操作のように、パスがないと進められないときに使う。
pub(crate) fn credentials_file(paths: &AppPaths) -> Result<&Path, BalomaError> {
    paths
        .credentials_file
        .as_deref()
        .ok_or_else(|| BalomaError::internal_error("設定ディレクトリを解決できません"))
}

/// config.toml と .baloma.toml の記述。同じ型で読む。
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    default_project: Option<String>,
    done_statuses: Option<Vec<String>>,
    permissions: Option<Vec<String>>,
    spaces: Option<BTreeMap<String, SpaceSection>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpaceSection {
    permissions: Option<Vec<String>>,
    done_statuses: Option<Vec<String>>,
    projects: Option<BTreeMap<String, ProjectSection>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectSection {
    permissions: Option<Vec<String>>,
}

/// 1つのファイルの `done_statuses`。全体とスペースごと。
#[derive(Debug, Clone, Default)]
struct DoneStatuses {
    common: Option<Vec<String>>,
    spaces: BTreeMap<SpaceHost, Vec<String>>,
}

impl DoneStatuses {
    /// スペースの記述 → 全体の記述の順に最初に見つかったもの。
    fn for_host(&self, host: &SpaceHost) -> Option<&Vec<String>> {
        self.spaces.get(host).or(self.common.as_ref())
    }
}

/// 検証済みの設定ファイル1つ分。
#[derive(Debug, Clone)]
struct ParsedFile {
    default_project: Option<String>,
    done_statuses: DoneStatuses,
    permissions: Layer,
    /// `[spaces."<ホスト>"]` のあるスペース
    hosts: BTreeSet<SpaceHost>,
}

/// 認証情報・環境変数・グローバル設定・ローカル設定を読み込んだ結果。
#[derive(Debug, Clone, Default)]
pub(crate) struct Settings {
    pub credentials: Credentials,
    pub permissions: PermissionLayers,
    env_default_project: Option<String>,
    global_default_project: Option<String>,
    local_default_project: Option<String>,
    global_done_statuses: DoneStatuses,
    local_done_statuses: DoneStatuses,
}

impl Settings {
    /// 既定のプロジェクト。環境変数 → ローカル → グローバルの順。
    pub(crate) fn default_project(&self) -> Option<&str> {
        [
            &self.env_default_project,
            &self.local_default_project,
            &self.global_default_project,
        ]
        .into_iter()
        .find_map(|project| project.as_deref())
    }

    /// `host` で完了扱いにする状態名。ローカルに書いてあればローカルの中でスペース → 全体の順、
    /// なければグローバルで同じ順、どちらにもなければ組み込みの既定。
    pub(crate) fn done_statuses(&self, host: &SpaceHost) -> Vec<String> {
        self.local_done_statuses
            .for_host(host)
            .or_else(|| self.global_done_statuses.for_host(host))
            .cloned()
            .unwrap_or_else(default_done_statuses)
    }
}

/// 認証情報・環境変数・グローバル設定・ローカル設定を読み込む。中身のないファイルも、
/// あれば空の設定として読む。
pub(crate) fn load(paths: &AppPaths, env: &EnvVars) -> Result<Settings, BalomaError> {
    let credentials = load_credentials(paths, env)?;
    let global = match &paths.config_file {
        Some(path) => read_config_file(path, "設定ファイル")?,
        None => None,
    };
    let local = match local_config_path(paths)? {
        Some(path) => read_config_file(&path, LOCAL_CONFIG_FILE)?,
        None => None,
    };
    let config_hosts = global
        .iter()
        .chain(&local)
        .flat_map(|file| file.hosts.iter().cloned())
        .collect();

    Ok(Settings {
        credentials,
        permissions: PermissionLayers {
            global: global.as_ref().map(|file| file.permissions.clone()),
            local: local.as_ref().map(|file| file.permissions.clone()),
            config_hosts,
        },
        env_default_project: env.get(ENV_DEFAULT_PROJECT).and_then(non_empty),
        global_default_project: global
            .as_ref()
            .and_then(|file| file.default_project.clone()),
        local_default_project: local.as_ref().and_then(|file| file.default_project.clone()),
        global_done_statuses: global.map(|file| file.done_statuses).unwrap_or_default(),
        local_done_statuses: local.map(|file| file.done_statuses).unwrap_or_default(),
    })
}

/// グローバル設定ファイルのパス。書き込む操作のように、パスがないと進められないときに使う。
pub(crate) fn global_config_file(paths: &AppPaths) -> Result<&Path, BalomaError> {
    paths
        .config_file
        .as_deref()
        .ok_or_else(|| BalomaError::internal_error("設定ディレクトリを解決できません"))
}

/// 設定ファイルを読んで検証する。ファイルがないときは `None`。
fn read_config_file(path: &Path, label: &str) -> Result<Option<ParsedFile>, BalomaError> {
    read_optional_config(path, label)?
        .map(|content| parse_config_file(&content, path, label))
        .transpose()
}

fn parse_config_file(content: &str, path: &Path, label: &str) -> Result<ParsedFile, BalomaError> {
    let invalid = |detail: &dyn std::fmt::Display| {
        BalomaError::config_invalid(format!(
            "{label}の形式が不正です ({}): {detail}",
            path.display()
        ))
    };
    let table: toml::Table = toml::from_str(content).map_err(|e| invalid(&e))?;
    reject_legacy_format(&table, path, label)?;
    let raw: ConfigFile = table.try_into().map_err(|e| invalid(&e))?;

    // 値の誤りには、どのファイルかを示すためにパスを付ける
    let with_path = |mut error: BalomaError| {
        error.message = format!("{} ({})", error.message, path.display());
        error
    };
    let mut permissions = PermissionConfig::default();
    let mut done_statuses = DoneStatuses {
        common: raw.done_statuses,
        spaces: BTreeMap::new(),
    };
    let mut hosts = BTreeSet::new();

    if let Some(values) = &raw.permissions {
        let set = parse_permissions(values, true, "permissions").map_err(with_path)?;
        permissions.set_entry(&PermissionTarget::Common, set);
    }
    for (host_key, section) in raw.spaces.unwrap_or_default() {
        let host = SpaceHost::parse_config(&host_key).map_err(with_path)?;
        hosts.insert(host.clone());
        if let Some(values) = &section.permissions {
            let location = format!("[spaces.\"{host}\"] の permissions");
            let set = parse_permissions(values, true, &location).map_err(with_path)?;
            permissions.set_entry(&PermissionTarget::Space(host.clone()), set);
        }
        if let Some(statuses) = section.done_statuses {
            done_statuses.spaces.insert(host.clone(), statuses);
        }
        for (key, project) in section.projects.unwrap_or_default() {
            let project_key = ProjectKey::parse_strict(&key).map_err(|_| {
                with_path(BalomaError::config_invalid_with_hint(
                    format!("[spaces.\"{host}\"] のプロジェクトキーが不正です: {key}"),
                    "英大文字で始まり英大文字・数字・_ からなるプロジェクトキーを指定してください",
                ))
            })?;
            if let Some(values) = &project.permissions {
                let location = format!("[spaces.\"{host}\".projects.{key}] の permissions");
                let set = parse_permissions(values, false, &location).map_err(with_path)?;
                permissions.set_entry(&PermissionTarget::Project(host.clone(), project_key), set);
            }
        }
    }

    Ok(ParsedFile {
        default_project: raw.default_project.as_deref().and_then(non_empty),
        done_statuses,
        permissions: Layer {
            path: path.to_path_buf(),
            permissions,
        },
        hosts,
    })
}

/// 旧形式(`space_url`・`api_key`・`[permissions]` 表)は、移行せず設定エラーにする。
/// 黙って無視すると制限が知らないうちに外れるため、型エラーより分かりやすい案内を付ける。
fn reject_legacy_format(table: &toml::Table, path: &Path, label: &str) -> Result<(), BalomaError> {
    let legacy = |detail: &str, hint: &str| {
        BalomaError::config_invalid_with_hint(
            format!("{label}が旧形式です ({}): {detail}", path.display()),
            hint,
        )
    };
    for key in ["space_url", "api_key"] {
        if table.contains_key(key) {
            return Err(legacy(
                &format!("{key} は設定ファイルに書けなくなりました"),
                "認証情報は baloma auth login で登録してください。設定ファイルから該当の行を削除してください",
            ));
        }
    }
    if table.get("permissions").is_some_and(toml::Value::is_table) {
        return Err(legacy(
            "[permissions] 表は使えなくなりました",
            "permissions = [\"issue:read\"] の配列で、全体・[spaces.\"<ホスト>\"]・projects.<キー> の範囲ごとに書いてください",
        ));
    }
    Ok(())
}

fn read_optional_config(path: &Path, label: &str) -> Result<Option<String>, BalomaError> {
    match fs::read_to_string(path) {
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

/// `auth login` で「この場所」として登録するディレクトリ。git のルート、git 管理外なら `start`。
pub(crate) fn login_place(start: &Path) -> PathBuf {
    git_root(start, &git_ancestor_marker).unwrap_or_else(|| start.to_path_buf())
}

fn new_local_config_path_with(start: &Path, has_git: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    git_root(start, &has_git).map(|root| root.join(LOCAL_CONFIG_FILE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::Permission;

    fn env(map: &[(&str, &str)]) -> EnvVars {
        map.iter().copied().collect()
    }

    fn host(value: &str) -> SpaceHost {
        SpaceHost::parse_config(value).unwrap()
    }

    fn pk(value: &str) -> ProjectKey {
        ProjectKey::parse_strict(value).unwrap()
    }

    fn set(items: &[&str]) -> std::collections::BTreeSet<Permission> {
        items.iter().map(|s| s.parse().unwrap()).collect()
    }

    /// 認証情報・グローバル設定と、git リポジトリ直下のローカル設定を一時ディレクトリに置く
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

        fn credentials_path(&self) -> PathBuf {
            self.0.path().join("credentials.toml")
        }

        fn local_path(&self) -> PathBuf {
            self.repo().join(LOCAL_CONFIG_FILE)
        }

        fn with_credentials(self, content: &str) -> Self {
            fs::write(self.credentials_path(), content).unwrap();
            self
        }

        fn paths(&self) -> AppPaths {
            AppPaths {
                config_file: Some(self.global_path()),
                credentials_file: Some(self.credentials_path()),
                cache_dir: Some(self.0.path().join("cache")),
                log_dir: None,
                home: None,
                cwd: Some(self.repo()),
            }
        }

        fn load(&self, env: &EnvVars) -> Result<Settings, BalomaError> {
            load(&self.paths(), env)
        }
    }

    fn load_with(
        global: Option<&str>,
        local: Option<&str>,
        env: &EnvVars,
    ) -> Result<Settings, BalomaError> {
        Files::new(global, local).load(env)
    }

    const CREDENTIALS: &str = r#"
[spaces."myco.backlog.com"]
api_key = "xxxx"

[spaces."acme.backlog.jp"]
api_key = "yyyy"
"#;

    #[test]
    fn credentials_are_read_from_file_in_host_order() {
        let files = Files::new(None, None).with_credentials(CREDENTIALS);

        let credentials = load_credentials(&files.paths(), &env(&[])).unwrap();

        let spaces = credentials.spaces();
        assert_eq!(spaces.len(), 2);
        assert_eq!(spaces[0].host, host("acme.backlog.jp"));
        assert_eq!(spaces[0].api_key.expose(), "yyyy");
        assert_eq!(spaces[1].host, host("myco.backlog.com"));
        assert!(spaces.iter().all(|s| s.source == ConfigSource::File));
    }

    #[test]
    fn credentials_are_empty_without_file() {
        let files = Files::new(None, None);
        let credentials = load_credentials(&files.paths(), &env(&[])).unwrap();
        assert!(credentials.spaces().is_empty());
    }

    #[test]
    fn env_pair_replaces_credentials_file() {
        let files = Files::new(None, None).with_credentials(CREDENTIALS);
        let env = env(&[
            (ENV_SPACE_URL, "https://Env.backlog.com/"),
            (ENV_API_KEY, "env-key"),
        ]);

        let credentials = load_credentials(&files.paths(), &env).unwrap();

        let [space] = credentials.spaces() else {
            panic!("環境変数の1スペースだけのはず");
        };
        assert_eq!(space.host, host("env.backlog.com"));
        assert_eq!(space.api_key.expose(), "env-key");
        assert_eq!(space.source, ConfigSource::Env);
    }

    #[test]
    fn blank_half_of_env_pair_counts_as_missing() {
        let files = Files::new(None, None).with_credentials(CREDENTIALS);
        let env = env(&[(ENV_SPACE_URL, "env.backlog.com"), (ENV_API_KEY, "  ")]);

        let error = load_credentials(&files.paths(), &env).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
    }

    #[test]
    fn blank_env_values_are_treated_as_unset() {
        let files = Files::new(None, None).with_credentials(CREDENTIALS);
        let env = env(&[(ENV_SPACE_URL, "   "), (ENV_API_KEY, "")]);

        let credentials = load_credentials(&files.paths(), &env).unwrap();

        assert_eq!(credentials.spaces().len(), 2);
    }

    #[test]
    fn env_with_invalid_url_is_config_invalid() {
        let files = Files::new(None, None);
        for url in ["http://acme.backlog.jp", "https://acme.backlog.jp/view/X-1"] {
            let error = load_credentials(
                &files.paths(),
                &env(&[(ENV_SPACE_URL, url), (ENV_API_KEY, "k")]),
            )
            .unwrap_err();
            assert_eq!(error.code(), "config_invalid", "{url}");
            assert!(error.message.contains(ENV_SPACE_URL), "{url}");
        }
    }

    #[test]
    fn credentials_file_rejects_unnormalized_host_and_unknown_keys() {
        for content in [
            "[spaces.\"Acme.backlog.jp\"]\napi_key = \"k\"\n",
            "[spaces.\"https://acme.backlog.jp\"]\napi_key = \"k\"\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"k\"\nurl = \"x\"\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"\"\n",
            "[spaces.\"acme.backlog.jp\"]\n",
            "api_key = \"k\"\n",
        ] {
            let files = Files::new(None, None).with_credentials(content);
            let error = load_credentials(&files.paths(), &env(&[])).unwrap_err();
            assert_eq!(error.code(), "config_invalid", "{content}");
            assert!(
                error.message.contains("credentials.toml"),
                "{content}: {}",
                error.message
            );
        }
    }

    #[test]
    fn credentials_parse_errors_do_not_quote_the_source() {
        for content in [
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"SECRET\" oops\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"SECRET\"\nurl = \"x\"\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"SECRET\"\n[spaces.\"acme.backlog.jp\"]\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"SECRET\"\napi_key = \"SECRET\"\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"SECRET\n",
            "[spaces]\n\"acme.backlog.jp\" = \"SECRET\"\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = 9876543210\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = [\"SECRET\"]\n",
        ] {
            let files = Files::new(None, None).with_credentials(content);
            let error = load_credentials(&files.paths(), &env(&[])).unwrap_err();
            assert_eq!(error.code(), "config_invalid", "{content}");
            for text in [&error.message, error.hint.as_ref().unwrap()] {
                assert!(!text.contains("SECRET"), "{text}");
                assert!(!text.contains("9876543210"), "{text}");
            }
            assert!(error.message.contains("行目"), "{}", error.message);
        }
    }

    #[test]
    fn empty_credentials_file_has_no_spaces() {
        let files = Files::new(None, None).with_credentials("  \n");
        let credentials = load_credentials(&files.paths(), &env(&[])).unwrap();
        assert!(credentials.spaces().is_empty());
    }

    #[test]
    fn default_project_resolves_env_then_local_then_global() {
        let global = "default_project = \"GLOBAL\"\n";
        let local = "default_project = \"LOCAL\"\n";
        let with_env = env(&[(ENV_DEFAULT_PROJECT, "ENV")]);

        let settings = load_with(Some(global), Some(local), &with_env).unwrap();
        assert_eq!(settings.default_project(), Some("ENV"));
        let settings = load_with(Some(global), Some(local), &env(&[])).unwrap();
        assert_eq!(settings.default_project(), Some("LOCAL"));
        let settings = load_with(Some(global), None, &env(&[])).unwrap();
        assert_eq!(settings.default_project(), Some("GLOBAL"));
        let settings = load_with(None, None, &env(&[])).unwrap();
        assert_eq!(settings.default_project(), None);
    }

    #[test]
    fn blank_default_project_is_unset() {
        let settings = load_with(
            Some("default_project = \"GLOBAL\"\n"),
            Some("default_project = \"  \"\n"),
            &env(&[(ENV_DEFAULT_PROJECT, "")]),
        )
        .unwrap();
        assert_eq!(settings.default_project(), Some("GLOBAL"));
    }

    const GLOBAL_DONE: &str = r#"
done_statuses = ["g-common"]

[spaces."acme.backlog.jp"]
done_statuses = ["g-acme"]
"#;

    const LOCAL_DONE: &str = r#"
[spaces."acme.backlog.jp"]
done_statuses = ["l-acme"]
"#;

    #[test]
    fn done_statuses_default_to_builtin() {
        let settings = load_with(None, None, &env(&[])).unwrap();
        assert_eq!(
            settings.done_statuses(&host("acme.backlog.jp")),
            vec!["完了"]
        );
    }

    #[test]
    fn done_statuses_prefer_space_over_common_within_a_layer() {
        let settings = load_with(Some(GLOBAL_DONE), None, &env(&[])).unwrap();

        assert_eq!(
            settings.done_statuses(&host("acme.backlog.jp")),
            vec!["g-acme"]
        );
        assert_eq!(
            settings.done_statuses(&host("myco.backlog.com")),
            vec!["g-common"]
        );
    }

    #[test]
    fn done_statuses_prefer_local_layer_when_it_has_a_matching_value() {
        let settings = load_with(Some(GLOBAL_DONE), Some(LOCAL_DONE), &env(&[])).unwrap();

        assert_eq!(
            settings.done_statuses(&host("acme.backlog.jp")),
            vec!["l-acme"]
        );
        // ローカルに myco の記述がなければグローバルの全体に落ちる(ローカルの中に全体もなければ)
        assert_eq!(
            settings.done_statuses(&host("myco.backlog.com")),
            vec!["g-common"]
        );
    }

    #[test]
    fn done_statuses_local_common_beats_global_space() {
        let local = "done_statuses = [\"l-common\"]\n";
        let settings = load_with(Some(GLOBAL_DONE), Some(local), &env(&[])).unwrap();

        assert_eq!(
            settings.done_statuses(&host("acme.backlog.jp")),
            vec!["l-common"]
        );
    }

    #[test]
    fn done_statuses_empty_list_is_a_value() {
        let settings = load_with(None, Some("done_statuses = []\n"), &env(&[])).unwrap();
        assert!(settings.done_statuses(&host("acme.backlog.jp")).is_empty());
    }

    #[test]
    fn config_files_reject_unknown_keys() {
        for content in [
            "unknown = 1\n",
            "[spaces.\"acme.backlog.jp\"]\nurl = \"x\"\n",
            "[spaces.\"acme.backlog.jp\".projects.CLIENT]\ndone_statuses = []\n",
            "[unknown]\nx = 1\n",
        ] {
            for (global, local) in [(Some(content), None), (None, Some(content))] {
                let error = load_with(global, local, &env(&[])).unwrap_err();
                assert_eq!(error.code(), "config_invalid", "{content}");
            }
        }
    }

    #[test]
    fn legacy_format_is_config_invalid_with_explanation() {
        for (content, detail) in [
            ("space_url = \"https://acme.backlog.jp\"\n", "space_url"),
            ("api_key = \"k\"\n", "api_key"),
            (
                "[permissions]\ndefault = [\"issue:read\"]\n",
                "[permissions] 表",
            ),
        ] {
            for (global, local) in [(Some(content), None), (None, Some(content))] {
                let error = load_with(global, local, &env(&[])).unwrap_err();
                assert_eq!(error.code(), "config_invalid", "{content}");
                assert!(error.message.contains("旧形式"), "{}", error.message);
                assert!(error.message.contains(detail), "{}", error.message);
            }
        }
    }

    #[test]
    fn config_error_includes_the_file_path() {
        let files = Files::new(
            Some("[spaces.\"Acme.backlog.jp\"]\n"),
            Some("permissions = [\"issue:delete\"]\n"),
        );
        let error = files.load(&env(&[])).unwrap_err();
        assert!(
            error
                .message
                .contains(&files.global_path().display().to_string())
        );

        let files = Files::new(None, Some("permissions = [\"issue:delete\"]\n"));
        let error = files.load(&env(&[])).unwrap_err();
        assert!(error.message.contains("issue:delete"));
        assert!(
            error
                .message
                .contains(&files.local_path().display().to_string())
        );
    }

    #[test]
    fn invalid_space_host_key_is_config_invalid_with_normalized_form() {
        for key in [
            "Acme.backlog.jp",
            "https://acme.backlog.jp",
            "acme.backlog.jp:443",
        ] {
            let content = format!("[spaces.\"{key}\"]\npermissions = []\n");
            let error = load_with(Some(&content), None, &env(&[])).unwrap_err();
            assert_eq!(error.code(), "config_invalid", "{key}");
            assert_eq!(
                error.hint.as_deref(),
                Some("acme.backlog.jp と書いてください")
            );
        }
    }

    #[test]
    fn invalid_project_key_is_config_invalid() {
        let content = "[spaces.\"acme.backlog.jp\"]\nprojects.client.permissions = []\n";
        let error = load_with(Some(content), None, &env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("client"));
    }

    #[test]
    fn api_permission_in_project_setting_is_config_invalid() {
        let content =
            "[spaces.\"acme.backlog.jp\"]\nprojects.CLIENT.permissions = [\"api:read\"]\n";
        let error = load_with(Some(content), None, &env(&[])).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("api:read"));
        assert!(error.message.contains("CLIENT"));
    }

    #[test]
    fn api_permission_is_allowed_in_common_and_space() {
        let content = r#"
permissions = ["api:read"]
[spaces."acme.backlog.jp"]
permissions = ["api:read", "api:write"]
"#;
        assert!(load_with(Some(content), None, &env(&[])).is_ok());
    }

    #[test]
    fn dotted_and_table_forms_of_project_settings_are_equivalent() {
        let dotted =
            "[spaces.\"acme.backlog.jp\"]\nprojects.CLIENT.permissions = [\"issue:read\"]\n";
        let table =
            "[spaces.\"acme.backlog.jp\".projects.CLIENT]\npermissions = [\"issue:read\"]\n";

        for content in [dotted, table] {
            let settings = load_with(Some(content), None, &env(&[])).unwrap();
            let target = PermissionTarget::Project(host("acme.backlog.jp"), pk("CLIENT"));
            let global = settings.permissions.global_config().unwrap();
            assert_eq!(
                global.entry(&target),
                Some(&set(&["issue:read"])),
                "{content}"
            );
        }
    }

    #[test]
    fn permissions_map_to_scopes_of_each_file() {
        let global = r#"
permissions = ["issue:read", "api:read"]
[spaces."acme.backlog.jp"]
permissions = ["issue:read", "comment:read"]
projects.CLIENT.permissions = ["comment:write"]
"#;
        let local = "permissions = []\n";
        let settings = load_with(Some(global), Some(local), &env(&[])).unwrap();
        let acme = host("acme.backlog.jp");

        let global = settings.permissions.global_config().unwrap();
        assert_eq!(
            global.entry(&PermissionTarget::Common),
            Some(&set(&["issue:read", "api:read"]))
        );
        assert_eq!(
            global.entry(&PermissionTarget::Space(acme.clone())),
            Some(&set(&["issue:read", "comment:read"]))
        );
        assert_eq!(
            global.entry(&PermissionTarget::Project(acme.clone(), pk("CLIENT"))),
            Some(&set(&["comment:write"]))
        );

        let local = settings.permissions.local_config().unwrap();
        assert_eq!(local.entry(&PermissionTarget::Common), Some(&set(&[])));
        assert_eq!(local.entry(&PermissionTarget::Space(acme)), None);
    }

    #[test]
    fn top_level_project_permissions_are_config_invalid() {
        let content = "projects.CLIENT.permissions = [\"issue:read\"]\n";
        for (global, local) in [(Some(content), None), (None, Some(content))] {
            let error = load_with(global, local, &env(&[])).unwrap_err();
            assert_eq!(error.code(), "config_invalid");
        }
    }

    #[test]
    fn spaces_with_only_done_statuses_are_listed_as_config_hosts() {
        let global = "[spaces.\"acme.backlog.jp\"]\ndone_statuses = [\"完了\"]\n";
        let local = "[spaces.\"myco.backlog.com\"]\npermissions = [\"issue:read\"]\n";
        let settings = load_with(Some(global), Some(local), &env(&[])).unwrap();

        assert_eq!(
            settings.permissions.hosts(),
            [host("acme.backlog.jp"), host("myco.backlog.com")].into()
        );
    }

    #[test]
    fn empty_config_files_are_layers_with_their_paths() {
        let files = Files::new(Some(""), Some("   \n"));
        let settings = files.load(&env(&[])).unwrap();
        assert_eq!(
            settings.permissions.global_config_path(),
            Some(files.global_path().as_path())
        );
        assert_eq!(
            settings.permissions.local_config_path(),
            Some(files.local_path().as_path())
        );
        assert_eq!(
            settings.permissions.local_config(),
            Some(&PermissionConfig::default())
        );

        let files = Files::new(None, None);
        let settings = files.load(&env(&[])).unwrap();
        assert_eq!(settings.permissions.global_config_path(), None);
        assert_eq!(settings.permissions.local_config_path(), None);
    }

    #[test]
    fn empty_local_config_in_subdirectory_is_the_local_layer() {
        let files = Files::new(None, Some("permissions = []\n"));
        let sub = files.repo().join("sub");
        fs::create_dir_all(&sub).unwrap();
        let sub_config = sub.join(LOCAL_CONFIG_FILE);
        fs::write(&sub_config, "").unwrap();
        let mut paths = files.paths();
        paths.cwd = Some(sub);

        let settings = load(&paths, &env(&[])).unwrap();
        assert_eq!(
            settings.permissions.local_config_path(),
            Some(sub_config.as_path())
        );

        let target = PermissionTarget::Space(host("acme.backlog.jp"));
        set_permissions_entry(
            ConfigLayer::Local,
            &sub_config,
            &target,
            &set(&["issue:read"]),
        )
        .unwrap();
        let settings = load(&paths, &env(&[])).unwrap();
        assert_eq!(
            settings.permissions.local_config().unwrap().entry(&target),
            Some(&set(&["issue:read"]))
        );
    }

    #[test]
    fn local_config_is_searched_up_to_git_root() {
        let files = Files::new(None, Some("done_statuses = [\"l\"]\n"));
        let nested = files.repo().join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        let mut paths = files.paths();
        paths.cwd = Some(nested);

        let settings = load(&paths, &env(&[])).unwrap();

        assert_eq!(settings.done_statuses(&host("acme.backlog.jp")), vec!["l"]);
    }

    fn isolated_tempdir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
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

        // Windows では親がファイルでも NotFound になり、ファイルなしと同じ扱いになる
        if cfg!(unix) {
            let parent_file = directory.path().join("not-a-directory");
            fs::write(&parent_file, "content").unwrap();
            let error =
                read_optional_config(&parent_file.join("config.toml"), "設定ファイル").unwrap_err();
            assert_eq!(error.code(), "config_invalid");
        }
    }
}

#[cfg(test)]
mod usable_in_tests {
    use super::*;

    fn host(value: &str) -> SpaceHost {
        SpaceHost::parse_config(value).unwrap()
    }

    fn paths_in(dir: &Path, cwd: Option<PathBuf>, credentials: &str) -> AppPaths {
        let credentials_file = dir.join("credentials.toml");
        fs::write(&credentials_file, credentials).unwrap();
        AppPaths {
            config_file: None,
            credentials_file: Some(credentials_file),
            cache_dir: None,
            log_dir: None,
            home: None,
            cwd,
        }
    }

    fn usable_hosts(paths: &AppPaths, env: &EnvVars) -> Vec<String> {
        load_credentials(paths, env)
            .unwrap()
            .hosts()
            .map(ToString::to_string)
            .collect()
    }

    fn entry(usable_in: &[&Path]) -> String {
        let places: Vec<String> = usable_in
            .iter()
            .map(|p| format!("{:?}", p.to_str().unwrap()))
            .collect();
        format!(
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"k\"\nusable_in = [{}]\n",
            places.join(", ")
        )
    }

    fn dirs(names: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for name in names {
            fs::create_dir_all(root.path().join(name)).unwrap();
        }
        root
    }

    #[test]
    fn usable_in_is_parsed() {
        let dir = dirs(&[]);
        let a = dir.path().join("a").join("b");
        let c = dir.path().join("c");
        let paths = paths_in(dir.path(), None, &entry(&[&a, &c]));
        let entries = read_credentials_file(paths.credentials_file.as_deref().unwrap()).unwrap();
        assert_eq!(
            entries[&host("acme.backlog.jp")].usable_in,
            Some(vec![a, c])
        );
    }

    #[test]
    fn empty_or_relative_usable_in_is_config_invalid() {
        for value in ["[]", "[\"work/acme\"]", "[\"/abs\", \"\"]", "\"/abs\""] {
            let dir = dirs(&[]);
            let paths = paths_in(
                dir.path(),
                None,
                &format!("[spaces.\"acme.backlog.jp\"]\napi_key = \"k\"\nusable_in = {value}\n"),
            );
            let error = load_credentials(&paths, &EnvVars::default()).unwrap_err();
            assert_eq!(error.code(), "config_invalid", "{value}");
            assert!(error.message.contains("credentials.toml"), "{value}");
        }
    }

    #[test]
    fn usable_inside_the_place_and_below_but_not_siblings() {
        let root = dirs(&["a/acme/web", "a/acme2", "a/other"]);
        let acme = root.path().join("a/acme");
        let credentials = entry(&[&acme]);
        for (cwd, expected) in [
            ("a/acme", true),
            ("a/acme/web", true),
            ("a/acme2", false),
            ("a/other", false),
            ("a", false),
        ] {
            let paths = paths_in(root.path(), Some(root.path().join(cwd)), &credentials);
            assert_eq!(
                usable_hosts(&paths, &EnvVars::default()).len(),
                usize::from(expected),
                "{cwd}"
            );
        }
    }

    #[test]
    fn any_of_several_places_matches() {
        let root = dirs(&["x", "y", "z"]);
        let credentials = entry(&[&root.path().join("x"), &root.path().join("y")]);
        let paths = paths_in(root.path(), Some(root.path().join("y")), &credentials);
        assert_eq!(usable_hosts(&paths, &EnvVars::default()).len(), 1);
        let paths = paths_in(root.path(), Some(root.path().join("z")), &credentials);
        assert!(usable_hosts(&paths, &EnvVars::default()).is_empty());
    }

    #[test]
    fn japanese_paths_are_compared() {
        let root = dirs(&["案件/顧客A/src", "案件/顧客B"]);
        let credentials = entry(&[&root.path().join("案件/顧客A")]);
        let inside = paths_in(
            root.path(),
            Some(root.path().join("案件/顧客A/src")),
            &credentials,
        );
        assert_eq!(usable_hosts(&inside, &EnvVars::default()).len(), 1);
        let outside = paths_in(
            root.path(),
            Some(root.path().join("案件/顧客B")),
            &credentials,
        );
        assert!(usable_hosts(&outside, &EnvVars::default()).is_empty());
    }

    #[test]
    fn missing_place_does_not_match_and_is_not_an_error() {
        let root = dirs(&["here"]);
        let credentials = entry(&[&root.path().join("gone")]);
        let paths = paths_in(root.path(), Some(root.path().join("here")), &credentials);
        assert!(usable_hosts(&paths, &EnvVars::default()).is_empty());
    }

    #[test]
    fn spaces_without_usable_in_are_usable_anywhere() {
        let root = dirs(&["here"]);
        let paths = paths_in(
            root.path(),
            Some(root.path().join("here")),
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"k\"\n",
        );
        assert_eq!(usable_hosts(&paths, &EnvVars::default()).len(), 1);
    }

    #[test]
    fn unknown_cwd_fails_only_when_usable_in_exists() {
        let root = dirs(&["p"]);
        let paths = paths_in(root.path(), None, &entry(&[&root.path().join("p")]));
        let error = load_credentials(&paths, &EnvVars::default()).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("カレントディレクトリ"));

        let paths = paths_in(
            root.path(),
            None,
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"k\"\n",
        );
        assert_eq!(usable_hosts(&paths, &EnvVars::default()).len(), 1);
    }

    #[test]
    fn unresolvable_cwd_fails_when_usable_in_exists() {
        let root = dirs(&["p"]);
        let paths = paths_in(
            root.path(),
            Some(root.path().join("deleted")),
            &entry(&[&root.path().join("p")]),
        );
        let error = load_credentials(&paths, &EnvVars::default()).unwrap_err();
        assert!(error.message.contains("deleted"), "{}", error.message);
    }

    #[test]
    fn env_pair_ignores_usable_in() {
        let root = dirs(&["p", "q"]);
        let paths = paths_in(root.path(), None, &entry(&[&root.path().join("p")]));
        let env: EnvVars = [
            (ENV_SPACE_URL, "https://env.backlog.com"),
            (ENV_API_KEY, "k"),
        ]
        .into_iter()
        .collect();
        assert_eq!(usable_hosts(&paths, &env), vec!["env.backlog.com"]);
        let registered = registered_spaces(&paths, &env).unwrap();
        assert!(registered[0].usable_here && registered[0].usable_in.is_none());
    }

    #[test]
    fn registered_spaces_include_those_outside() {
        let root = dirs(&["p", "q"]);
        let paths = paths_in(
            root.path(),
            Some(root.path().join("q")),
            &entry(&[&root.path().join("p")]),
        );
        let registered = registered_spaces(&paths, &EnvVars::default()).unwrap();
        assert_eq!(registered.len(), 1);
        assert!(!registered[0].usable_here);
        assert!(registered[0].usable_in.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_resolved_on_both_sides() {
        use std::os::unix::fs::symlink;
        let root = dirs(&["real/acme/web"]);
        symlink(root.path().join("real"), root.path().join("link")).unwrap();

        // 登録パスがリンク、カレントが実体
        let paths = paths_in(
            root.path(),
            Some(root.path().join("real/acme/web")),
            &entry(&[&root.path().join("link/acme")]),
        );
        assert_eq!(usable_hosts(&paths, &EnvVars::default()).len(), 1);

        // 登録パスが実体、カレントがリンク経由
        let paths = paths_in(
            root.path(),
            Some(root.path().join("link/acme/web")),
            &entry(&[&root.path().join("real/acme")]),
        );
        assert_eq!(usable_hosts(&paths, &EnvVars::default()).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn unresolvable_place_other_than_not_found_fails() {
        use std::os::unix::fs::symlink;
        let root = dirs(&["here"]);
        symlink(root.path().join("loop"), root.path().join("loop")).unwrap();
        let paths = paths_in(
            root.path(),
            Some(root.path().join("here")),
            &entry(&[&root.path().join("loop")]),
        );
        let error = load_credentials(&paths, &EnvVars::default()).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("loop"), "{}", error.message);
    }

    #[cfg(unix)]
    #[test]
    fn unresolvable_place_fails_in_either_order_even_after_a_match() {
        use std::os::unix::fs::symlink;
        let root = dirs(&["here"]);
        symlink(root.path().join("loop"), root.path().join("loop")).unwrap();
        let here = root.path().join("here");
        let looped = root.path().join("loop");
        for places in [[&here, &looped], [&looped, &here]] {
            let places = places.map(PathBuf::as_path);
            let paths = paths_in(root.path(), Some(here.clone()), &entry(&places));
            let error = load_credentials(&paths, &EnvVars::default()).unwrap_err();
            assert_eq!(error.code(), "config_invalid");
        }
    }

    #[test]
    fn place_through_a_file_does_not_match_and_is_not_an_error() {
        let root = dirs(&["here"]);
        fs::write(root.path().join("file"), "").unwrap();
        let credentials = entry(&[&root.path().join("file/sub")]);
        let paths = paths_in(root.path(), Some(root.path().join("here")), &credentials);
        assert!(usable_hosts(&paths, &EnvVars::default()).is_empty());
    }

    #[test]
    fn login_place_is_git_root_or_start() {
        let root = dirs(&["repo/.git", "repo/src/deep", "plain/sub"]);
        assert_eq!(
            login_place(&root.path().join("repo/src/deep")),
            root.path().join("repo")
        );
        assert_eq!(
            login_place(&root.path().join("plain/sub")),
            root.path().join("plain/sub")
        );
    }
}
