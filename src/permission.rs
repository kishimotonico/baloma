//! 権限制御のモデル。仕様は [docs/config.md](../docs/config.md) の「権限制御」を参照。
//!
//! `Permission` は `issue:read` のような `リソース:操作` 形式の1つの許可、
//! `PermissionConfig` は1つの設定ファイル内の権限(全体・スペース・プロジェクトの3範囲)、
//! `PermissionLayers` はグローバル層とローカル層から実効権限を求めて検査する型。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::error::{BalomaError, ErrorKind};
use crate::project_key::ProjectKey;
use crate::space::SpaceHost;

/// 権限の対象リソース。並び順(issue → comment → attachment → api)は
/// `Ord` の導出に使うため、宣言順を変えないこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Resource {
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
pub(crate) enum Action {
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
pub(crate) struct Permission {
    resource: Resource,
    action: Action,
}

impl Permission {
    pub(crate) const fn new(resource: Resource, action: Action) -> Self {
        Self { resource, action }
    }

    pub(crate) fn resource(&self) -> Resource {
        self.resource
    }

    pub(crate) fn action(&self) -> Action {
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
pub(crate) struct PermissionParseError(String);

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

/// グローバル設定にどの範囲の権限もないときの組み込みの初期値。
/// 課題・コメント・添付の読み書きと `api:read` を許し、`api:write` だけを許さない。
pub(crate) fn builtin_default_permissions() -> BTreeSet<Permission> {
    all_resource_action_pairs()
        .filter(|permission| permission != &Permission::new(Resource::Api, Action::Write))
        .collect()
}

/// すべての権限。表の行や選択肢の列挙に使う。
pub(crate) fn all_permissions() -> BTreeSet<Permission> {
    all_resource_action_pairs().collect()
}

/// 設定ファイルの `permissions` の配列を検証して権限の集合にする。`location` はエラーの message に使う。
///
/// - `リソース:操作` 形式で、未知の値は設定エラー
/// - `api:*` はスペース全体の権限なので、`allow_api` が偽(プロジェクトの個別設定)なら設定エラー
/// - 権限の重複は許容する。`[]` は全拒否として扱う
pub(crate) fn parse_permissions(
    values: &[String],
    allow_api: bool,
    location: &str,
) -> Result<BTreeSet<Permission>, BalomaError> {
    let mut set = BTreeSet::new();
    for value in values {
        let permission: Permission = value.parse().map_err(|_| {
            BalomaError::config_invalid_with_hint(
                format!("{location} に不正な権限があります: {value}"),
                "issue:read のような <リソース>:<操作> 形式で、リソースは issue/comment/attachment/api、操作は read/write を指定してください",
            )
        })?;
        if !allow_api && permission.resource() == Resource::Api {
            return Err(BalomaError::config_invalid_with_hint(
                format!("{location} に api の権限は指定できません: {value}"),
                "api の権限は全体とスペースの permissions にだけ指定できます",
            ));
        }
        set.insert(permission);
    }
    Ok(set)
}

/// 権限の確認・編集の対象。全体の既定・スペースの既定・プロジェクトの個別設定。
/// 派生した並び順は全体 → スペース → プロジェクトで、スペースごとにまとめる並びは `PermissionLayers::targets` が作る。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PermissionTarget {
    Common,
    Space(SpaceHost),
    Project(SpaceHost, ProjectKey),
}

impl PermissionTarget {
    pub(crate) fn space(&self) -> Option<&SpaceHost> {
        match self {
            Self::Common => None,
            Self::Space(host) | Self::Project(host, _) => Some(host),
        }
    }

    pub(crate) fn project(&self) -> Option<&ProjectKey> {
        match self {
            Self::Project(_, key) => Some(key),
            _ => None,
        }
    }

    /// この対象自身の範囲を表す出どころ。
    fn own_source(&self) -> LayerSource {
        match self {
            Self::Common => LayerSource::Common,
            Self::Space(_) => LayerSource::Space,
            Self::Project(..) => LayerSource::Project,
        }
    }
}

impl fmt::Display for PermissionTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Common => f.write_str("全体の既定"),
            Self::Space(host) => write!(f, "{host}: 既定"),
            Self::Project(host, key) => write!(f, "{host}: {key}"),
        }
    }
}

/// スペース1つ分の権限の記述。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SpacePermissions {
    default: Option<BTreeSet<Permission>>,
    projects: BTreeMap<ProjectKey, BTreeSet<Permission>>,
}

/// 1つの設定ファイル内の権限。全体の既定権限と、スペースごとの既定権限・プロジェクトの個別設定を持つ。
/// 範囲の狭い設定は広い設定を丸ごと置き換える。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PermissionConfig {
    common: Option<BTreeSet<Permission>>,
    spaces: BTreeMap<SpaceHost, SpacePermissions>,
}

impl PermissionConfig {
    /// `target` の記述。
    pub(crate) fn entry(&self, target: &PermissionTarget) -> Option<&BTreeSet<Permission>> {
        match target {
            PermissionTarget::Common => self.common.as_ref(),
            PermissionTarget::Space(host) => self.spaces.get(host)?.default.as_ref(),
            PermissionTarget::Project(host, key) => self.spaces.get(host)?.projects.get(key),
        }
    }

    pub(crate) fn set_entry(
        &mut self,
        target: &PermissionTarget,
        permissions: BTreeSet<Permission>,
    ) {
        match target {
            PermissionTarget::Common => self.common = Some(permissions),
            PermissionTarget::Space(host) => {
                self.spaces.entry(host.clone()).or_default().default = Some(permissions);
            }
            PermissionTarget::Project(host, key) => {
                self.spaces
                    .entry(host.clone())
                    .or_default()
                    .projects
                    .insert(key.clone(), permissions);
            }
        }
    }

    /// `target` の記述を消す。既定権限も個別設定もなくなったスペースは取り除く。
    pub(crate) fn remove_entry(&mut self, target: &PermissionTarget) {
        let Some(host) = target.space() else {
            self.common = None;
            return;
        };
        let Some(space) = self.spaces.get_mut(host) else {
            return;
        };
        match target.project() {
            Some(key) => {
                space.projects.remove(key);
            }
            None => space.default = None,
        }
        if *space == SpacePermissions::default() {
            self.spaces.remove(host);
        }
    }

    /// 記述のあるスペース。既定権限も個別設定もないスペースは含まない。
    pub(crate) fn hosts(&self) -> impl Iterator<Item = &SpaceHost> {
        self.spaces.keys()
    }

    /// `host` の個別設定のキー(キー順)。
    pub(crate) fn project_keys(&self, host: &SpaceHost) -> impl Iterator<Item = &ProjectKey> {
        self.spaces
            .get(host)
            .into_iter()
            .flat_map(|space| space.projects.keys())
    }

    /// `target` の権限。個別設定 → スペースの既定 → 全体の既定の順に、最初に見つかったもの。
    fn resolve(&self, target: &PermissionTarget) -> Option<LayerPermissions> {
        let space = target.space().and_then(|host| self.spaces.get(host));
        let project = target
            .project()
            .and_then(|key| space?.projects.get(key))
            .map(|set| (set, LayerSource::Project));
        let space_default = space
            .and_then(|space| space.default.as_ref())
            .map(|set| (set, LayerSource::Space));
        let common = self.common.as_ref().map(|set| (set, LayerSource::Common));
        project
            .or(space_default)
            .or(common)
            .map(|(set, source)| LayerPermissions::new(set.clone(), source))
    }
}

/// 層の権限が、どの範囲の設定(またはグローバルの組み込みの初期値)から来たか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayerSource {
    Project,
    Space,
    Common,
    Builtin,
}

impl LayerSource {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Space => "space",
            Self::Common => "common",
            Self::Builtin => "builtin",
        }
    }

    /// 表の注記に使う呼び名。
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Project => "個別設定",
            Self::Space => "スペースの既定",
            Self::Common => "全体の既定",
            Self::Builtin => "組み込みの初期値",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LayerPermissions {
    pub permissions: BTreeSet<Permission>,
    pub source: LayerSource,
}

impl LayerPermissions {
    fn new(permissions: BTreeSet<Permission>, source: LayerSource) -> Self {
        Self {
            permissions,
            source,
        }
    }

    /// 対象自身の範囲より広い範囲(または組み込みの初期値)から来ているか。
    pub(crate) fn is_inherited_by(&self, target: &PermissionTarget) -> bool {
        self.source != target.own_source()
    }
}

/// 1つの対象についての層ごとの権限と実効権限。
/// `local` が `None` のときはローカル層が制限しない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PermissionBreakdown {
    pub global: LayerPermissions,
    pub local: Option<LayerPermissions>,
    pub effective: BTreeSet<Permission>,
}

/// グローバル層とローカル層の権限から実効権限を求め、検査する。
///
/// - あるプロジェクトの実効権限は、グローバルとローカルそれぞれで求めた権限の積集合
/// - api の実効権限は、スペースの対象について求めた積集合の `api:*` 部分。個別設定は影響しない
#[derive(Debug, Clone, Default)]
pub(crate) struct PermissionLayers {
    /// 読み込んだグローバル設定。ファイルがなければ `None`
    pub global: Option<Layer>,
    /// 読み込んだローカル設定。`.baloma.toml` が見つからなければ `None`
    pub local: Option<Layer>,
    /// 設定ファイルに `[spaces."<ホスト>"]` のあるスペース。権限の記述がないものも含む
    pub config_hosts: BTreeSet<SpaceHost>,
}

/// 設定ファイル1つ分の権限。
#[derive(Debug, Clone)]
pub(crate) struct Layer {
    pub path: PathBuf,
    pub permissions: PermissionConfig,
}

impl PermissionLayers {
    pub(crate) fn global_config_path(&self) -> Option<&Path> {
        self.global.as_ref().map(|layer| layer.path.as_path())
    }

    pub(crate) fn local_config_path(&self) -> Option<&Path> {
        self.local.as_ref().map(|layer| layer.path.as_path())
    }

    pub(crate) fn global_config(&self) -> Option<&PermissionConfig> {
        self.global.as_ref().map(|layer| &layer.permissions)
    }

    pub(crate) fn local_config(&self) -> Option<&PermissionConfig> {
        self.local.as_ref().map(|layer| &layer.permissions)
    }

    /// グローバル層での `target` の権限。見つからなければ組み込みの初期値。
    fn global_layer(&self, target: &PermissionTarget) -> LayerPermissions {
        self.global_config()
            .and_then(|config| config.resolve(target))
            .unwrap_or_else(|| {
                LayerPermissions::new(builtin_default_permissions(), LayerSource::Builtin)
            })
    }

    /// ローカル層での `target` の権限。見つからなければ制限なし(`None`)。
    fn local_layer(&self, target: &PermissionTarget) -> Option<LayerPermissions> {
        self.local_config()?.resolve(target)
    }

    /// `target` の層ごとの内訳と実効権限。プロジェクト対象には `api:*` を含めない
    /// (api の権限はスペース全体のもの)。
    pub(crate) fn breakdown(&self, target: &PermissionTarget) -> PermissionBreakdown {
        let mut global = self.global_layer(target);
        let mut local = self.local_layer(target);
        if matches!(target, PermissionTarget::Project(..)) {
            let layers = std::iter::once(&mut global).chain(local.as_mut());
            for layer in layers {
                layer
                    .permissions
                    .retain(|permission| permission.resource() != Resource::Api);
            }
        }
        let effective = match &local {
            Some(local) => global
                .permissions
                .intersection(&local.permissions)
                .copied()
                .collect(),
            None => global.permissions.clone(),
        };
        PermissionBreakdown {
            global,
            local,
            effective,
        }
    }

    /// 設定ファイルに現れるスペース。権限の記述のあるものと `config_hosts`。
    pub(crate) fn hosts(&self) -> BTreeSet<SpaceHost> {
        [self.global_config(), self.local_config()]
            .into_iter()
            .flatten()
            .flat_map(|config| config.hosts().cloned())
            .chain(self.config_hosts.iter().cloned())
            .collect()
    }

    /// 両層のどちらかで `host` の個別設定が書かれているプロジェクトキー。
    pub(crate) fn configured_project_keys(&self, host: &SpaceHost) -> BTreeSet<ProjectKey> {
        [self.global_config(), self.local_config()]
            .into_iter()
            .flatten()
            .flat_map(|config| config.project_keys(host).cloned())
            .collect()
    }

    /// 表示対象の一覧。全体の既定に続けて、スペース(`known_hosts` と設定に現れるものの和集合)ごとに
    /// スペースの既定と個別設定をキー順に並べる。
    pub(crate) fn targets<'a>(
        &self,
        known_hosts: impl IntoIterator<Item = &'a SpaceHost>,
    ) -> Vec<PermissionTarget> {
        let mut hosts = self.hosts();
        hosts.extend(known_hosts.into_iter().cloned());

        let mut targets = vec![PermissionTarget::Common];
        for host in hosts {
            targets.push(PermissionTarget::Space(host.clone()));
            targets.extend(
                self.configured_project_keys(&host)
                    .into_iter()
                    .map(|key| PermissionTarget::Project(host.clone(), key)),
            );
        }
        targets
    }

    /// `host` ひとつに絞った表示対象。そのスペースの既定と個別設定(全体の既定は含めない)。
    pub(crate) fn space_targets(&self, host: &SpaceHost) -> Vec<PermissionTarget> {
        self.targets([host])
            .into_iter()
            .filter(|target| target.space() == Some(host))
            .collect()
    }

    /// プロジェクト `project_key` の実効権限(グローバルとローカルの積集合)。
    pub(crate) fn effective_project_permissions(
        &self,
        host: &SpaceHost,
        project_key: &ProjectKey,
    ) -> BTreeSet<Permission> {
        self.breakdown(&PermissionTarget::Project(
            host.clone(),
            project_key.clone(),
        ))
        .effective
    }

    /// api の実効権限(スペースの実効権限のうち `api:*` の部分)。
    pub(crate) fn effective_api_permissions(&self, host: &SpaceHost) -> BTreeSet<Permission> {
        self.breakdown(&PermissionTarget::Space(host.clone()))
            .effective
            .into_iter()
            .filter(|permission| permission.resource() == Resource::Api)
            .collect()
    }

    /// スペース `host` のプロジェクト `project_key` に対して `required` の権限をすべて満たすか確かめる。
    pub(crate) fn check_project(
        &self,
        host: &SpaceHost,
        project_key: &ProjectKey,
        required: &[Permission],
    ) -> Result<(), BalomaError> {
        let effective = self.effective_project_permissions(host, project_key);
        let missing: Vec<Permission> = required
            .iter()
            .copied()
            .filter(|permission| !effective.contains(permission))
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(permission_denied(format!(
                "{host} の {project_key} では {} が許可されていません",
                format_permission_list(&missing)
            )))
        }
    }

    /// スペース `host` で api の権限 `required` を満たすか確かめる。
    pub(crate) fn check_api(
        &self,
        host: &SpaceHost,
        required: Permission,
    ) -> Result<(), BalomaError> {
        if self.effective_api_permissions(host).contains(&required) {
            Ok(())
        } else {
            Err(permission_denied(format!(
                "{host} では {required} が許可されていません"
            )))
        }
    }
}

/// エージェントに設定ファイルの書き換えを誘わないよう、hint に設定ファイルのパスは出さない(config.md 参照)。
fn permission_denied(message: String) -> BalomaError {
    BalomaError::new(
        ErrorKind::PermissionDenied,
        message,
        Some("必要なら利用者に許可を依頼してください".to_string()),
    )
}

fn format_permission_list(permissions: &[Permission]) -> String {
    permissions
        .iter()
        .map(Permission::to_string)
        .collect::<Vec<_>>()
        .join(", ")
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

    fn host(s: &str) -> SpaceHost {
        SpaceHost::parse_config(s).unwrap()
    }

    fn acme() -> SpaceHost {
        host("acme.backlog.jp")
    }

    fn myco() -> SpaceHost {
        host("myco.backlog.com")
    }

    fn common() -> PermissionTarget {
        PermissionTarget::Common
    }

    fn space(h: &SpaceHost) -> PermissionTarget {
        PermissionTarget::Space(h.clone())
    }

    fn project(h: &SpaceHost, key: &str) -> PermissionTarget {
        PermissionTarget::Project(h.clone(), pk(key))
    }

    fn set(items: &[&str]) -> BTreeSet<Permission> {
        items.iter().map(|s| perm(s)).collect()
    }

    fn config(entries: &[(PermissionTarget, &[&str])]) -> PermissionConfig {
        let mut config = PermissionConfig::default();
        for (target, items) in entries {
            config.set_entry(target, set(items));
        }
        config
    }

    fn layers(
        global: Option<&[(PermissionTarget, &[&str])]>,
        local: Option<&[(PermissionTarget, &[&str])]>,
    ) -> PermissionLayers {
        let layer = |entries: &[(PermissionTarget, &[&str])]| Layer {
            path: PathBuf::from("config.toml"),
            permissions: config(entries),
        };
        PermissionLayers {
            global: global.map(layer),
            local: local.map(layer),
            ..PermissionLayers::default()
        }
    }

    fn without_api(set: BTreeSet<Permission>) -> BTreeSet<Permission> {
        set.into_iter()
            .filter(|permission| permission.resource() != Resource::Api)
            .collect()
    }

    fn effective(layers: &PermissionLayers, target: &PermissionTarget) -> BTreeSet<Permission> {
        layers.breakdown(target).effective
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

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_permissions_accepts_duplicates_and_empty_list() {
        assert_eq!(
            parse_permissions(&strings(&["issue:read", "issue:read"]), true, "x").unwrap(),
            set(&["issue:read"])
        );
        assert_eq!(parse_permissions(&[], false, "x").unwrap(), BTreeSet::new());
    }

    #[test]
    fn parse_permissions_rejects_unknown_permission() {
        let error = parse_permissions(&strings(&["issue:delete"]), true, "場所").unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("場所"));
        assert!(error.message.contains("issue:delete"));
    }

    #[test]
    fn parse_permissions_rejects_api_when_not_allowed() {
        let error = parse_permissions(&strings(&["api:read"]), false, "場所").unwrap_err();
        assert_eq!(error.code(), "config_invalid");
        assert!(error.message.contains("場所"));
        assert!(error.message.contains("api:read"));
        assert!(parse_permissions(&strings(&["api:read"]), true, "場所").is_ok());
    }

    #[test]
    fn builtin_default_is_used_when_global_unconfigured() {
        let layers = PermissionLayers::default();
        assert_eq!(
            layers.effective_project_permissions(&acme(), &pk("CLIENT")),
            without_api(builtin_default_permissions())
        );
        assert_eq!(
            layers.effective_api_permissions(&acme()),
            set(&["api:read"])
        );
        let breakdown = layers.breakdown(&project(&acme(), "CLIENT"));
        assert_eq!(breakdown.global.source, LayerSource::Builtin);
        assert_eq!(breakdown.local, None);
    }

    #[test]
    fn narrower_scope_replaces_wider_scope() {
        let layers = layers(
            Some(&[
                (common(), &["issue:read", "issue:write", "comment:read"]),
                (space(&acme()), &["issue:read", "comment:read"]),
                (project(&acme(), "CLIENT"), &["issue:read"]),
            ]),
            None,
        );

        // 個別設定 → スペースの既定 → 全体の既定の順
        assert_eq!(
            effective(&layers, &project(&acme(), "CLIENT")),
            set(&["issue:read"])
        );
        assert_eq!(
            effective(&layers, &project(&acme(), "OTHER")),
            set(&["issue:read", "comment:read"])
        );
        assert_eq!(
            effective(&layers, &project(&myco(), "OTHER")),
            set(&["issue:read", "issue:write", "comment:read"])
        );
    }

    #[test]
    fn project_setting_of_one_space_does_not_apply_to_another_space() {
        let layers = layers(Some(&[(project(&acme(), "CLIENT"), &["issue:read"])]), None);

        assert_eq!(
            effective(&layers, &project(&myco(), "CLIENT")),
            without_api(builtin_default_permissions())
        );
    }

    #[test]
    fn breakdown_reports_source_per_layer() {
        let layers = layers(
            Some(&[
                (common(), &["issue:read", "issue:write"]),
                (project(&acme(), "CLIENT"), &["issue:read"]),
            ]),
            Some(&[(space(&acme()), &["issue:read", "comment:read"])]),
        );

        let client = layers.breakdown(&project(&acme(), "CLIENT"));
        assert_eq!(client.global.source, LayerSource::Project);
        let local = client.local.unwrap();
        assert_eq!(local.source, LayerSource::Space);
        assert_eq!(local.permissions, set(&["issue:read", "comment:read"]));
        assert_eq!(client.effective, set(&["issue:read"]));

        let other = layers.breakdown(&project(&acme(), "OTHER"));
        assert_eq!(other.global.source, LayerSource::Common);
        assert_eq!(other.effective, set(&["issue:read"]));

        let myco_space = layers.breakdown(&space(&myco()));
        assert_eq!(myco_space.global.source, LayerSource::Common);
        assert_eq!(myco_space.local, None);
    }

    #[test]
    fn local_layer_without_matching_scope_is_unrestricted() {
        // ローカルに acme の設定だけを書けば、myco はローカルでは制限されない
        let layers = layers(None, Some(&[(project(&acme(), "CLIENT"), &["issue:read"])]));

        assert_eq!(
            effective(&layers, &project(&acme(), "CLIENT")),
            set(&["issue:read"])
        );
        let myco_project = layers.breakdown(&project(&myco(), "CLIENT"));
        assert_eq!(myco_project.local, None);
        assert_eq!(
            myco_project.effective,
            without_api(builtin_default_permissions())
        );
        // acme のほかのプロジェクトも、ローカルに該当する記述がなければ制限されない
        assert_eq!(layers.breakdown(&project(&acme(), "OTHER")).local, None);
        assert_eq!(layers.breakdown(&space(&acme())).local, None);
    }

    #[test]
    fn empty_local_common_denies_everything_without_individual_setting() {
        let layers = layers(
            None,
            Some(&[
                (common(), &[]),
                (project(&acme(), "CLIENT"), &["issue:read"]),
            ]),
        );

        assert_eq!(
            effective(&layers, &project(&acme(), "CLIENT")),
            set(&["issue:read"])
        );
        assert_eq!(effective(&layers, &project(&acme(), "OTHER")), set(&[]));
        assert_eq!(effective(&layers, &project(&myco(), "CLIENT")), set(&[]));
        assert_eq!(layers.effective_api_permissions(&acme()), set(&[]));
        assert!(layers.check_api(&acme(), perm("api:read")).is_err());
    }

    #[test]
    fn effective_permissions_are_intersection_of_layers() {
        let layers = layers(
            Some(&[(project(&acme(), "INFRA"), &["issue:read"])]),
            Some(&[(
                common(),
                &["issue:read", "issue:write", "comment:read", "comment:write"],
            )]),
        );

        assert_eq!(
            effective(&layers, &project(&acme(), "INFRA")),
            set(&["issue:read"])
        );
        // ローカルにない権限は、グローバルで許されていても外れる
        assert_eq!(
            effective(&layers, &project(&acme(), "OTHER")),
            set(&["issue:read", "issue:write", "comment:read", "comment:write"])
        );
    }

    #[test]
    fn api_permissions_follow_space_scope_and_ignore_project_settings() {
        let layers = layers(
            Some(&[
                (common(), &["api:read"]),
                (space(&acme()), &["api:read", "api:write"]),
                (project(&acme(), "CLIENT"), &["issue:read"]),
            ]),
            None,
        );

        assert_eq!(
            layers.effective_api_permissions(&acme()),
            set(&["api:read", "api:write"])
        );
        assert_eq!(
            layers.effective_api_permissions(&myco()),
            set(&["api:read"])
        );
    }

    #[test]
    fn project_breakdown_excludes_api_permissions() {
        let layers = layers(
            Some(&[(common(), &["issue:read", "api:read", "api:write"])]),
            Some(&[(common(), &["issue:read", "api:read"])]),
        );

        let project = layers.breakdown(&project(&acme(), "CLIENT"));
        for layer_set in [
            &project.global.permissions,
            &project.local.unwrap().permissions,
            &project.effective,
        ] {
            assert_eq!(layer_set, &set(&["issue:read"]));
        }

        let common_target = layers.breakdown(&common());
        assert_eq!(common_target.effective, set(&["issue:read", "api:read"]));
    }

    #[test]
    fn check_project_returns_permission_denied_with_space_and_project() {
        let layers = layers(Some(&[(project(&acme(), "CLIENT"), &["issue:read"])]), None);

        let error = layers
            .check_project(
                &acme(),
                &pk("CLIENT"),
                &[perm("issue:read"), perm("issue:write")],
            )
            .unwrap_err();
        assert_eq!(error.code(), "permission_denied");
        assert_eq!(
            error.message,
            "acme.backlog.jp の CLIENT では issue:write が許可されていません"
        );
        assert_eq!(
            error.hint.as_deref(),
            Some("必要なら利用者に許可を依頼してください")
        );
    }

    #[test]
    fn check_project_is_checked_against_the_given_space() {
        let layers = layers(Some(&[(space(&acme()), &["issue:read"])]), None);

        assert!(
            layers
                .check_project(&myco(), &pk("CLIENT"), &[perm("issue:write")])
                .is_ok()
        );
        assert!(
            layers
                .check_project(&acme(), &pk("CLIENT"), &[perm("issue:write")])
                .is_err()
        );
    }

    #[test]
    fn check_api_denies_write_by_default() {
        let layers = PermissionLayers::default();
        assert!(layers.check_api(&acme(), perm("api:read")).is_ok());
        let error = layers.check_api(&acme(), perm("api:write")).unwrap_err();
        assert_eq!(error.code(), "permission_denied");
        assert_eq!(
            error.message,
            "acme.backlog.jp では api:write が許可されていません"
        );
    }

    #[test]
    fn targets_group_space_default_and_projects_after_common() {
        let layers = layers(
            Some(&[(project(&myco(), "MYAPP"), &["issue:read"])]),
            Some(&[
                (project(&acme(), "INFRA"), &["issue:read"]),
                (project(&acme(), "CLIENT"), &[]),
            ]),
        );
        let known = [host("zeta.backlog.com")];

        assert_eq!(
            layers.targets(&known),
            vec![
                common(),
                space(&acme()),
                project(&acme(), "CLIENT"),
                project(&acme(), "INFRA"),
                space(&myco()),
                project(&myco(), "MYAPP"),
                space(&known[0]),
            ]
        );
    }

    #[test]
    fn targets_include_config_hosts_without_permission_entries() {
        let mut layers = layers(Some(&[(project(&acme(), "CLIENT"), &["issue:read"])]), None);
        layers.config_hosts = [acme(), myco()].into();

        assert_eq!(
            layers.targets([]),
            vec![
                common(),
                space(&acme()),
                project(&acme(), "CLIENT"),
                space(&myco()),
            ]
        );
    }

    #[test]
    fn target_display_names() {
        assert_eq!(common().to_string(), "全体の既定");
        assert_eq!(space(&acme()).to_string(), "acme.backlog.jp: 既定");
        assert_eq!(
            project(&acme(), "CLIENT").to_string(),
            "acme.backlog.jp: CLIENT"
        );
    }

    #[test]
    fn config_entry_round_trip() {
        let mut config = PermissionConfig::default();
        let target = project(&acme(), "CLIENT");
        assert_eq!(config.entry(&target), None);

        config.set_entry(&target, set(&["issue:read"]));
        assert_eq!(config.entry(&target), Some(&set(&["issue:read"])));
        assert_eq!(config.entry(&space(&acme())), None);
        assert_eq!(
            config.project_keys(&acme()).collect::<Vec<_>>(),
            vec![&pk("CLIENT")]
        );

        config.remove_entry(&target);
        assert_eq!(config.entry(&target), None);
        assert_eq!(config.hosts().count(), 0);
    }

    #[test]
    fn remove_entry_keeps_space_while_it_has_other_entries() {
        let mut config = config(&[
            (space(&acme()), &["issue:read"]),
            (project(&acme(), "CLIENT"), &["issue:read"]),
        ]);

        config.remove_entry(&space(&acme()));
        assert_eq!(config.hosts().collect::<Vec<_>>(), vec![&acme()]);
        config.remove_entry(&project(&acme(), "CLIENT"));
        assert_eq!(config.hosts().count(), 0);
    }
}
