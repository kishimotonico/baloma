//! 権限制御のモデル。仕様は [docs/config.md](../docs/config.md) の「権限制御」を参照。
//!
//! `Permission` は `issue:read` のような `リソース:操作` 形式の1つの許可、
//! `PermissionConfig` は1つの設定ファイル内の `[permissions]`(既定権限 + 個別設定)、
//! `PermissionLayers` はグローバル層とローカル層から実効権限を求めて検査する型。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::error::BalomaError;
use crate::project_key::ProjectKey;

/// 権限の対象リソース。並び順(issue → comment → attachment → api)は
/// `Ord` の導出に使うため、宣言順を変えないこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Resource {
    Issue,
    Comment,
    Attachment,
    Api,
}

impl fmt::Display for Resource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Issue => "issue",
            Self::Comment => "comment",
            Self::Attachment => "attachment",
            Self::Api => "api",
        };
        f.write_str(s)
    }
}

impl FromStr for Resource {
    type Err = PermissionParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "issue" => Ok(Self::Issue),
            "comment" => Ok(Self::Comment),
            "attachment" => Ok(Self::Attachment),
            "api" => Ok(Self::Api),
            _ => Err(PermissionParseError(s.to_string())),
        }
    }
}

/// 権限の操作。read と write は独立していて、write は read を含まない。
/// 並び順(read → write)は `Ord` の導出に使うため、宣言順を変えないこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    Read,
    Write,
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Read => "read",
            Self::Write => "write",
        };
        f.write_str(s)
    }
}

impl FromStr for Action {
    type Err = PermissionParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "read" => Ok(Self::Read),
            "write" => Ok(Self::Write),
            _ => Err(PermissionParseError(s.to_string())),
        }
    }
}

/// `issue:read` のような `リソース:操作` 形式の、一つの許可。
/// フィールド順(resource → action)が `Ord` の導出結果を決めるため変えないこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Permission {
    resource: Resource,
    action: Action,
}

impl Permission {
    pub const fn new(resource: Resource, action: Action) -> Self {
        Self { resource, action }
    }

    pub fn resource(&self) -> Resource {
        self.resource
    }

    pub fn action(&self) -> Action {
        self.action
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.resource, self.action)
    }
}

/// `Permission::from_str` の失敗。`リソース:操作` 以外の文字列が渡されたときに返る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionParseError(String);

impl fmt::Display for PermissionParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "不正な権限です: {}", self.0)
    }
}

impl std::error::Error for PermissionParseError {}

impl FromStr for Permission {
    type Err = PermissionParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts = s.splitn(2, ':');
        let resource = parts.next().unwrap_or("");
        let action = parts
            .next()
            .ok_or_else(|| PermissionParseError(s.to_string()))?;
        let resource =
            Resource::from_str(resource).map_err(|_| PermissionParseError(s.to_string()))?;
        let action = Action::from_str(action).map_err(|_| PermissionParseError(s.to_string()))?;
        Ok(Self::new(resource, action))
    }
}

/// すべてのリソースの全権限を宣言順で列挙する。`builtin_default_permissions` と
/// `all_permissions` の重複を避けるための共通部分。
fn all_resource_action_pairs() -> impl Iterator<Item = Permission> {
    use Action::{Read, Write};
    use Resource::{Api, Attachment, Comment, Issue};

    [Issue, Comment, Attachment, Api]
        .into_iter()
        .flat_map(|resource| {
            [
                Permission::new(resource, Read),
                Permission::new(resource, Write),
            ]
        })
}

/// グローバル設定に既定権限がないときの組み込みの既定権限。
/// 課題・コメント・添付の読み書きと `api:read` を許し、`api:write` だけを許さない。
pub fn builtin_default_permissions() -> BTreeSet<Permission> {
    all_resource_action_pairs()
        .filter(|permission| permission != &Permission::new(Resource::Api, Action::Write))
        .collect()
}

/// すべての権限。ローカル設定で `default` が省略されたときの「制限なし」に使う。
fn all_permissions() -> BTreeSet<Permission> {
    all_resource_action_pairs().collect()
}

const DEFAULT_KEY: &str = "default";

/// 1つの設定ファイル内の `[permissions]`。既定権限 `default` と、プロジェクトキーごとの
/// 個別設定(既定権限を丸ごと置き換える)を持つ。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionConfig {
    default: Option<BTreeSet<Permission>>,
    projects: BTreeMap<ProjectKey, BTreeSet<Permission>>,
}

impl PermissionConfig {
    /// TOML から読んだ生の `[permissions]`(キー→権限文字列の配列)を検証して構築する。
    ///
    /// 検証規則(config.md 準拠):
    /// - キーは `default`(小文字のみ予約。大文字化の前に判定する)か、Backlog の
    ///   プロジェクトキー(英大文字始まり、英大文字・数字・`_`。大文字化はしない)。
    ///   それ以外は設定エラー
    /// - 権限文字列は `リソース:操作` の形式で、未知の値は設定エラー
    /// - `api:*` は `default` にだけ書ける。個別設定に書くと設定エラー
    /// - 権限の重複は許容する(`BTreeSet` で吸収)。`[]` は全拒否として扱う
    pub fn parse(raw: &BTreeMap<String, Vec<String>>) -> Result<Self, BalomaError> {
        let mut config = Self::default();

        for (key, values) in raw {
            let is_default = key == DEFAULT_KEY;
            let project_key = if is_default {
                None
            } else {
                Some(ProjectKey::parse_strict(key).map_err(|_| {
                    BalomaError::config_invalid_with_hint(
                        format!("[permissions] のキーが不正です: {key}"),
                        "default か、英大文字で始まり英大文字・数字・_ からなるプロジェクトキーを指定してください",
                    )
                })?)
            };

            let mut set = BTreeSet::new();
            for value in values {
                let permission: Permission = value.parse().map_err(|_| {
                    BalomaError::config_invalid_with_hint(
                        format!("[permissions] の {key} に不正な権限があります: {value}"),
                        "issue:read のような <リソース>:<操作> 形式で、リソースは issue/comment/attachment/api、操作は read/write を指定してください",
                    )
                })?;
                if !is_default && permission.resource() == Resource::Api {
                    return Err(BalomaError::config_invalid_with_hint(
                        format!("[permissions] の {key} に api の権限は指定できません: {value}"),
                        "api の権限は default にだけ指定できます",
                    ));
                }
                set.insert(permission);
            }

            if let Some(project_key) = project_key {
                config.projects.insert(project_key, set);
            } else {
                config.default = Some(set);
            }
        }

        Ok(config)
    }

    pub fn default_permissions(&self) -> Option<&BTreeSet<Permission>> {
        self.default.as_ref()
    }

    pub fn project_permissions(&self, project_key: &ProjectKey) -> Option<&BTreeSet<Permission>> {
        self.projects.get(project_key)
    }

    pub fn project_keys(&self) -> impl Iterator<Item = &ProjectKey> {
        self.projects.keys()
    }
}

/// グローバル層とローカル層の `[permissions]` から実効権限を求め、検査する。
///
/// - あるプロジェクトの実効権限は、グローバルとローカルそれぞれで求めた権限の積集合
/// - api の実効権限は、それぞれの `default` から求めた積集合の `api:*` 部分。個別設定は影響しない
#[derive(Debug, Clone, Default)]
pub struct PermissionLayers {
    global_path: Option<PathBuf>,
    global: Option<PermissionConfig>,
    local_path: Option<PathBuf>,
    local: Option<PermissionConfig>,
}

impl PermissionLayers {
    pub fn new(
        global_path: Option<PathBuf>,
        global: Option<PermissionConfig>,
        local_path: Option<PathBuf>,
        local: Option<PermissionConfig>,
    ) -> Self {
        Self {
            global_path,
            global,
            local_path,
            local,
        }
    }

    /// 効いているグローバル設定ファイルのパス。
    pub fn global_config_path(&self) -> Option<&Path> {
        self.global_path.as_deref()
    }

    /// 効いているローカル設定ファイルのパス(`.baloma.toml` が見つからなければ `None`)。
    pub fn local_config_path(&self) -> Option<&Path> {
        self.local_path.as_deref()
    }

    /// グローバル層でのプロジェクト `project_key` の権限。個別設定 → `default` →
    /// 組み込みの初期値の順に解決する。
    fn global_project_permissions(&self, project_key: &ProjectKey) -> BTreeSet<Permission> {
        match &self.global {
            Some(config) => config
                .project_permissions(project_key)
                .cloned()
                .or_else(|| config.default_permissions().cloned())
                .unwrap_or_else(builtin_default_permissions),
            None => builtin_default_permissions(),
        }
    }

    /// ローカル層でのプロジェクト `project_key` の権限。個別設定 → `default` → 制限なしの順に解決する。
    fn local_project_permissions(&self, project_key: &ProjectKey) -> BTreeSet<Permission> {
        match &self.local {
            Some(config) => config
                .project_permissions(project_key)
                .cloned()
                .or_else(|| config.default_permissions().cloned())
                .unwrap_or_else(all_permissions),
            None => all_permissions(),
        }
    }

    /// プロジェクト `project_key` の実効権限(グローバルとローカルの積集合)。
    pub fn effective_project_permissions(&self, project_key: &ProjectKey) -> BTreeSet<Permission> {
        let global = self.global_project_permissions(project_key);
        let local = self.local_project_permissions(project_key);
        global.intersection(&local).copied().collect()
    }

    fn global_default_permissions(&self) -> BTreeSet<Permission> {
        self.global
            .as_ref()
            .and_then(|config| config.default_permissions().cloned())
            .unwrap_or_else(builtin_default_permissions)
    }

    fn local_default_permissions(&self) -> BTreeSet<Permission> {
        self.local
            .as_ref()
            .and_then(|config| config.default_permissions().cloned())
            .unwrap_or_else(all_permissions)
    }

    /// 既定権限の実効権限(グローバルの `default` か組み込みの初期値 と、
    /// ローカルの `default` か制限なし の積集合)。
    pub fn effective_default_permissions(&self) -> BTreeSet<Permission> {
        let global = self.global_default_permissions();
        let local = self.local_default_permissions();
        global.intersection(&local).copied().collect()
    }

    /// api の実効権限(既定権限の実効権限のうち `api:*` の部分)。
    pub fn effective_api_permissions(&self) -> BTreeSet<Permission> {
        self.effective_default_permissions()
            .into_iter()
            .filter(|permission| permission.resource() == Resource::Api)
            .collect()
    }

    /// グローバル・ローカルのいずれかで個別設定が書かれているプロジェクトキーの一覧。
    pub fn configured_project_keys(&self) -> BTreeSet<ProjectKey> {
        let mut keys = BTreeSet::new();
        if let Some(config) = &self.global {
            keys.extend(config.project_keys().cloned());
        }
        if let Some(config) = &self.local {
            keys.extend(config.project_keys().cloned());
        }
        keys
    }

    /// プロジェクト `project_key` に対して `required` の権限をすべて満たすか確かめる。
    pub fn check_project(
        &self,
        project_key: &ProjectKey,
        required: &[Permission],
    ) -> Result<(), BalomaError> {
        let effective = self.effective_project_permissions(project_key);
        let missing: Vec<Permission> = required
            .iter()
            .copied()
            .filter(|permission| !effective.contains(permission))
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(BalomaError::permission_denied_project(
                project_key.as_str(),
                &missing,
            ))
        }
    }

    /// api の権限 `required` を満たすか確かめる。
    pub fn check_api(&self, required: Permission) -> Result<(), BalomaError> {
        let effective = self.effective_api_permissions();
        if effective.contains(&required) {
            Ok(())
        } else {
            Err(BalomaError::permission_denied_api(&[required]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn perm(s: &str) -> Permission {
        s.parse().unwrap()
    }

    fn pk(s: &str) -> ProjectKey {
        ProjectKey::parse_strict(s).unwrap()
    }

    fn map(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    v.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                )
            })
            .collect()
    }

    #[test]
    fn parses_permission_strings() {
        assert_eq!(
            "issue:read".parse::<Permission>().unwrap(),
            Permission::new(Resource::Issue, Action::Read)
        );
        assert_eq!(
            "api:write".parse::<Permission>().unwrap(),
            Permission::new(Resource::Api, Action::Write)
        );
        assert_eq!(
            "issue:read".parse::<Permission>().unwrap().to_string(),
            "issue:read"
        );
    }

    #[test]
    fn rejects_unknown_permission_strings() {
        for input in ["issue", "issue:", ":read", "issue:delete", "bogus:read", ""] {
            assert!(
                input.parse::<Permission>().is_err(),
                "should reject {input:?}"
            );
        }
    }

    #[test]
    fn rejects_permission_strings_with_whitespace() {
        for input in [" issue:read", "issue:read ", "issue: read", "issue :read"] {
            assert!(
                input.parse::<Permission>().is_err(),
                "should reject {input:?}"
            );
        }
    }

    #[test]
    fn parse_config_accepts_default_and_project_keys() {
        let raw = map(&[
            ("default", &["issue:read", "comment:read"]),
            ("MYAPP", &["issue:read", "issue:write"]),
            ("DEFAULT", &["issue:read"]),
        ]);
        let config = PermissionConfig::parse(&raw).unwrap();
        assert_eq!(
            config.default_permissions().unwrap(),
            &BTreeSet::from([perm("issue:read"), perm("comment:read")])
        );
        assert_eq!(
            config.project_permissions(&pk("MYAPP")).unwrap(),
            &BTreeSet::from([perm("issue:read"), perm("issue:write")])
        );
        // DEFAULT is a valid project key distinct from the reserved lowercase "default"
        assert_eq!(
            config.project_permissions(&pk("DEFAULT")).unwrap(),
            &BTreeSet::from([perm("issue:read")])
        );
    }

    #[test]
    fn parse_config_rejects_lowercase_project_key() {
        let raw = map(&[("myapp", &["issue:read"])]);
        let error = PermissionConfig::parse(&raw).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("myapp"));
    }

    #[test]
    fn parse_config_rejects_unknown_permission() {
        let raw = map(&[("MYAPP", &["issue:delete"])]);
        let error = PermissionConfig::parse(&raw).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("issue:delete"));
    }

    #[test]
    fn parse_config_rejects_api_in_individual_setting() {
        let raw = map(&[("MYAPP", &["api:read"])]);
        let error = PermissionConfig::parse(&raw).unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("MYAPP"));
        assert!(error.message.contains("api:read"));
    }

    #[test]
    fn parse_config_allows_duplicates_and_empty_list() {
        let raw = map(&[("default", &["issue:read", "issue:read"]), ("MYAPP", &[])]);
        let config = PermissionConfig::parse(&raw).unwrap();
        assert_eq!(
            config.default_permissions().unwrap(),
            &BTreeSet::from([perm("issue:read")])
        );
        assert_eq!(
            config.project_permissions(&pk("MYAPP")).unwrap(),
            &BTreeSet::new()
        );
    }

    #[test]
    fn effective_permissions_use_builtin_default_when_global_unconfigured() {
        let layers = PermissionLayers::default();
        assert_eq!(
            layers.effective_project_permissions(&pk("MYAPP")),
            builtin_default_permissions()
        );
        assert_eq!(
            layers.effective_api_permissions(),
            BTreeSet::from([perm("api:read")])
        );
    }

    #[test]
    fn effective_permissions_project_override_replaces_default() {
        let global = PermissionConfig::parse(&map(&[
            ("default", &["issue:read", "issue:write", "comment:read"]),
            ("INFRA", &["issue:read"]),
        ]))
        .unwrap();
        let layers = PermissionLayers::new(None, Some(global), None, None);

        assert_eq!(
            layers.effective_project_permissions(&pk("INFRA")),
            BTreeSet::from([perm("issue:read")])
        );
        // MYAPP has no individual setting, falls back to default
        assert_eq!(
            layers.effective_project_permissions(&pk("MYAPP")),
            BTreeSet::from([
                perm("issue:read"),
                perm("issue:write"),
                perm("comment:read")
            ])
        );
    }

    #[test]
    fn local_without_default_is_unrestricted() {
        let local = PermissionConfig::parse(&map(&[("MYAPP", &["issue:read"])])).unwrap();
        let layers = PermissionLayers::new(None, None, None, Some(local));

        // MYAPP is restricted by its individual local setting
        assert_eq!(
            layers.effective_project_permissions(&pk("MYAPP")),
            BTreeSet::from([perm("issue:read")])
        );
        // other projects are unrestricted locally, so global builtin default applies
        assert_eq!(
            layers.effective_project_permissions(&pk("OTHER")),
            builtin_default_permissions()
        );
    }

    #[test]
    fn effective_permissions_are_intersection_of_layers() {
        let global = PermissionConfig::parse(&map(&[("INFRA", &["issue:read"])])).unwrap();
        let local = PermissionConfig::parse(&map(&[(
            "default",
            &["issue:read", "issue:write", "comment:read", "comment:write"],
        )]))
        .unwrap();
        let layers = PermissionLayers::new(None, Some(global), None, Some(local));

        assert_eq!(
            layers.effective_project_permissions(&pk("INFRA")),
            BTreeSet::from([perm("issue:read")])
        );
    }

    #[test]
    fn effective_api_permissions_ignore_individual_settings() {
        let global =
            PermissionConfig::parse(&map(&[("default", &["api:read", "api:write"])])).unwrap();
        let layers = PermissionLayers::new(None, Some(global), None, None);

        // local layer has no config, so it is unrestricted; global default allows both
        assert_eq!(
            layers.effective_api_permissions(),
            BTreeSet::from([perm("api:read"), perm("api:write")])
        );
    }

    #[test]
    fn check_project_returns_permission_denied_when_missing() {
        let global = PermissionConfig::parse(&map(&[("MYAPP", &["issue:read"])])).unwrap();
        let layers = PermissionLayers::new(None, Some(global), None, None);

        let error = layers
            .check_project(&pk("MYAPP"), &[perm("issue:read"), perm("issue:write")])
            .unwrap_err();
        assert_eq!(error.code(), "permission_denied");
        assert!(error.message.contains("MYAPP"));
        assert!(error.message.contains("issue:write"));
        assert!(!error.message.contains("issue:read"));
    }

    #[test]
    fn check_project_ok_when_satisfied() {
        let layers = PermissionLayers::default();
        assert!(
            layers
                .check_project(&pk("MYAPP"), &[perm("issue:read"), perm("issue:write")])
                .is_ok()
        );
    }

    #[test]
    fn check_api_denies_write_by_default() {
        let layers = PermissionLayers::default();
        assert!(layers.check_api(perm("api:read")).is_ok());
        let error = layers.check_api(perm("api:write")).unwrap_err();
        assert_eq!(error.code(), "permission_denied");
        assert!(error.message.contains("api:write"));
    }

    #[test]
    fn accessors_expose_config_paths_and_project_keys() {
        let global_path = PathBuf::from("/home/user/.config/baloma/config.toml");
        let local_path = PathBuf::from("/repo/.baloma.toml");
        let global = PermissionConfig::parse(&map(&[("MYAPP", &["issue:read"])])).unwrap();
        let local = PermissionConfig::parse(&map(&[("INFRA", &["issue:read"])])).unwrap();
        let layers = PermissionLayers::new(
            Some(global_path.clone()),
            Some(global),
            Some(local_path.clone()),
            Some(local),
        );

        assert_eq!(layers.global_config_path(), Some(global_path.as_path()));
        assert_eq!(layers.local_config_path(), Some(local_path.as_path()));
        assert_eq!(
            layers.configured_project_keys(),
            BTreeSet::from([pk("MYAPP"), pk("INFRA")])
        );
    }

    #[test]
    fn accessors_report_absence_when_unconfigured() {
        let layers = PermissionLayers::default();
        assert_eq!(layers.global_config_path(), None);
        assert_eq!(layers.local_config_path(), None);
        assert!(layers.configured_project_keys().is_empty());
    }

    #[test]
    fn project_keys_lists_individual_settings() {
        let config = PermissionConfig::parse(&map(&[
            ("default", &["issue:read"]),
            ("MYAPP", &["issue:read"]),
            ("INFRA", &["issue:read"]),
        ]))
        .unwrap();
        let mut keys: Vec<&ProjectKey> = config.project_keys().collect();
        keys.sort();
        assert_eq!(keys, vec![&pk("INFRA"), &pk("MYAPP")]);
    }
}
