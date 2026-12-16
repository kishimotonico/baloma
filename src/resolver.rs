use std::collections::{HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::atomic_write;
use crate::client::BacklogClient;
use crate::error::{BalomaError, ErrorKind};
use crate::models::{self, TextFormattingRule};
use crate::project_key::ProjectKey;
use crate::secrets::ApiKey;
use crate::space::SpaceHost;

const CACHE_TTL_SECS: u64 = 24 * 60 * 60;
/// キャッシュのフォーマットバージョン。構造を変えたらインクリメントする。
/// 不一致(フィールド欠落含む)のキャッシュは全体を破棄して再取得する
const CACHE_FORMAT_VERSION: u32 = 9;

/// 名前で指定する値(状態・種別・優先度など)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Named {
    pub id: u64,
    pub name: String,
}

macro_rules! named_from {
    ($($model:ty),*) => {$(
        impl From<$model> for Named {
            fn from(value: $model) -> Self {
                Self { id: value.id, name: value.name }
            }
        }
    )*};
}

named_from!(
    models::Status,
    models::IssueType,
    models::Category,
    models::Version,
    models::Priority,
    models::Resolution,
    models::Team,
    models::CustomFieldItem
);

/// プロジェクトのメンバー
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Member {
    pub id: u64,
    /// ログイン ID。Nulab アカウント統合済みスペースでは null になりうる
    pub user_id: Option<String>,
    pub name: String,
    /// Nulab アカウントの uniqueId。クラシックアカウントでは null
    pub unique_id: Option<String>,
}

impl From<models::User> for Member {
    fn from(user: models::User) -> Self {
        Self {
            id: user.id,
            user_id: user.user_id,
            name: user.name,
            unique_id: user.nulab_account.map(|account| account.unique_id),
        }
    }
}

impl Member {
    /// 候補一覧やエラーメッセージでの表示用。ログイン ID → uniqueId の順で使い、
    /// どちらもなければ数値 ID を出す
    pub(crate) fn display_id(&self) -> String {
        self.user_id
            .clone()
            .or_else(|| self.unique_id.clone())
            .unwrap_or_else(|| self.id.to_string())
    }

    /// 指定に使える名前(表示名・ログイン ID・uniqueId)
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        [
            Some(&self.name),
            self.user_id.as_ref(),
            self.unique_id.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CustomFieldDef {
    pub id: u64,
    pub type_id: u64,
    pub name: String,
    pub required: bool,
    pub use_issue_type: bool,
    pub applicable_issue_types: Vec<u64>,
    pub items: Vec<Named>,
}

impl CustomFieldDef {
    /// 作成時に値が要る属性か。`useIssueType` が偽なら全種別に当てはまる
    pub(crate) fn is_required_for(&self, issue_type_id: u64) -> bool {
        self.required
            && (!self.use_issue_type || self.applicable_issue_types.contains(&issue_type_id))
    }

    pub(crate) fn field_type(&self) -> CustomFieldType {
        CustomFieldType::from(self.type_id)
    }
}

/// カスタム属性の型(Backlog の `typeId`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CustomFieldType {
    Text,
    TextArea,
    Numeric,
    Date,
    SingleList,
    MultipleList,
    Checkbox,
    Radio,
    /// Backlog が後から増やした型
    Unknown(u64),
}

impl From<u64> for CustomFieldType {
    fn from(type_id: u64) -> Self {
        match type_id {
            1 => Self::Text,
            2 => Self::TextArea,
            3 => Self::Numeric,
            4 => Self::Date,
            5 => Self::SingleList,
            6 => Self::MultipleList,
            7 => Self::Checkbox,
            8 => Self::Radio,
            other => Self::Unknown(other),
        }
    }
}

impl CustomFieldType {
    pub(crate) fn allows_multiple(self) -> bool {
        matches!(self, Self::MultipleList | Self::Checkbox)
    }
}

impl From<models::CustomFieldDefinition> for CustomFieldDef {
    fn from(field: models::CustomFieldDefinition) -> Self {
        Self {
            id: field.id,
            type_id: field.type_id,
            name: field.name,
            required: field.required,
            use_issue_type: field.use_issue_type,
            applicable_issue_types: field.applicable_issue_types,
            items: field.items.into_iter().map(Named::from).collect(),
        }
    }
}

/// 名前で引ける一覧の要素
trait Lookup {
    fn name(&self) -> &str;

    fn matches(&self, query: &str) -> bool {
        self.name() == query
    }

    /// 見つからないときの候補で `query` を含むものを先に並べるための判定
    fn contains(&self, query: &str) -> bool {
        contains_ignore_ascii_case(self.name(), query)
    }
}

fn contains_ignore_ascii_case(text: &str, query: &str) -> bool {
    text.to_ascii_lowercase()
        .contains(&query.to_ascii_lowercase())
}

/// 候補の表示名。`query` を含むものを先に、残りを元の順で後ろに並べる
fn ordered_candidates<I: Lookup>(items: &[I], query: &str) -> Vec<String> {
    let (hits, rest): (Vec<&I>, Vec<&I>) = items.iter().partition(|item| item.contains(query));
    hits.into_iter()
        .chain(rest)
        .map(|item| item.name().to_string())
        .collect()
}

impl Lookup for Named {
    fn name(&self) -> &str {
        &self.name
    }
}

impl Lookup for CustomFieldDef {
    fn name(&self) -> &str {
        &self.name
    }
}

impl Lookup for Member {
    fn name(&self) -> &str {
        &self.name
    }

    fn matches(&self, query: &str) -> bool {
        self.names().any(|name| name == query) || self.id.to_string() == query
    }

    fn contains(&self, query: &str) -> bool {
        self.names()
            .any(|name| contains_ignore_ascii_case(name, query))
    }
}

/// メンション変換の宛先に使うメンバーとチーム
#[derive(Debug, Clone)]
pub(crate) struct ProjectMembers {
    pub users: Vec<Member>,
    pub teams: Vec<Named>,
    /// どちらかをキャッシュから返したか
    pub cached: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectInfo {
    id: u64,
    text_formatting_rule: TextFormattingRule,
}

/// 取得時刻つきの値。種類ごとに TTL を判定する
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cached<T> {
    value: T,
    fetched_at: u64,
}

impl<T> Cached<T> {
    fn now(value: T) -> Self {
        Self {
            value,
            fetched_at: now_secs(),
        }
    }

    fn fresh(&self) -> Option<&T> {
        let expired = now_secs().saturating_sub(self.fetched_at) > CACHE_TTL_SECS;
        (!expired).then_some(&self.value)
    }
}

type Slot<T> = Option<Cached<T>>;

/// 一覧は API の表示順を保つ。候補一覧のエラーメッセージが毎回同じ順で出るようにするため
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectCache {
    project: Slot<ProjectInfo>,
    statuses: Slot<Vec<Named>>,
    users: Slot<Vec<Member>>,
    teams: Slot<Vec<Named>>,
    issue_types: Slot<Vec<Named>>,
    categories: Slot<Vec<Named>>,
    /// マイルストーンと発生バージョンは同じバージョン一覧から引く
    versions: Slot<Vec<Named>>,
    custom_fields: Slot<Vec<CustomFieldDef>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheData {
    /// フィールド欠落時はパース失敗となり、キャッシュ全体が破棄される
    version: u32,
    /// 現在の API キーの SHA-256 指紋。不一致なら myself_id 等が別ユーザーのものになり得るため
    /// キャッシュ全体を破棄する。生の API キーは保存しない
    api_key_fingerprint: String,
    myself_id: Slot<u64>,
    priorities: Slot<Vec<Named>>,
    resolutions: Slot<Vec<Named>>,
    /// 参加しているプロジェクトのキー一覧(スペースの探索用)
    project_keys: Slot<Vec<String>>,
    projects: HashMap<String, ProjectCache>,
}

impl CacheData {
    fn empty(api_key_fingerprint: String) -> Self {
        Self {
            version: CACHE_FORMAT_VERSION,
            api_key_fingerprint,
            myself_id: None,
            priorities: None,
            resolutions: None,
            project_keys: None,
            projects: HashMap::new(),
        }
    }

    fn project(&mut self, key: &ProjectKey) -> &mut ProjectCache {
        self.projects.entry(key.to_string()).or_default()
    }
}

#[derive(Debug)]
struct ResolverCache {
    /// 保存先。`None` ならファイルを使わない
    path: Option<PathBuf>,
    data: CacheData,
    /// API から取り直した値があり、保存が必要か
    dirty: bool,
}

impl ResolverCache {
    fn load(path: Option<PathBuf>, api_key: &ApiKey) -> Self {
        let fingerprint = api_key_fingerprint(api_key);
        let data = match &path {
            Some(path) => load_from_file(path, &fingerprint),
            None => CacheData::empty(fingerprint),
        };
        Self {
            path,
            data,
            dirty: false,
        }
    }

    fn save(&mut self) {
        if self.dirty {
            if let Some(path) = &self.path {
                write_cache_to_disk(path, &self.data);
            }
            self.dirty = false;
        }
    }
}

/// 名前を ID に解決する。取り直したキャッシュは Drop 時(コマンドの終わり)に1回だけ保存する
pub(crate) struct Resolver {
    client: BacklogClient,
    host: SpaceHost,
    cache: Mutex<ResolverCache>,
}

impl Drop for Resolver {
    fn drop(&mut self) {
        self.cache().save();
    }
}

impl Resolver {
    /// キャッシュはスペースごとに `cache_dir` 配下のファイルへ保存する。
    /// `cache_dir` が `None` ならファイルは読み書きせず、プロセス内だけで持つ
    pub(crate) fn new(
        client: BacklogClient,
        cache_dir: Option<&Path>,
        host: &SpaceHost,
        api_key: &ApiKey,
    ) -> Self {
        let path = cache_dir.map(|dir| dir.join(cache_file_name(host)));
        Self {
            client,
            host: host.clone(),
            cache: Mutex::new(ResolverCache::load(path, api_key)),
        }
    }

    fn cache(&self) -> MutexGuard<'_, ResolverCache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// キャッシュが新しければその値を返す。無いか古いか `refresh` なら API から取り直す。
    /// 2つ目の値はキャッシュから返したか
    async fn load<T, F>(
        &self,
        refresh: bool,
        slot: impl Fn(&mut CacheData) -> &mut Slot<T>,
        fetch: impl FnOnce() -> F,
    ) -> Result<(T, bool), BalomaError>
    where
        T: Clone,
        F: Future<Output = Result<T, BalomaError>>,
    {
        if !refresh
            && let Some(value) = slot(&mut self.cache().data)
                .as_ref()
                .and_then(Cached::fresh)
        {
            return Ok((value.clone(), true));
        }

        let value = fetch().await?;
        let mut cache = self.cache();
        *slot(&mut cache.data) = Some(Cached::now(value.clone()));
        cache.dirty = true;
        Ok((value, false))
    }

    /// 一覧から `query` に一致するものを探す。キャッシュに無ければ一覧を1回だけ取り直して
    /// 探し直し、それでも無ければ候補つきのエラーにする。戻り値は空でない
    #[tracing::instrument(skip_all, fields(kind = kind.label(), name = %query))]
    async fn find<I, F>(
        &self,
        kind: ResolverKind,
        list_command: Option<&str>,
        query: &str,
        slot: impl Fn(&mut CacheData) -> &mut Slot<Vec<I>>,
        fetch: impl Fn() -> F,
    ) -> Result<Vec<I>, BalomaError>
    where
        I: Lookup + Clone,
        F: Future<Output = Result<Vec<I>, BalomaError>>,
    {
        let (mut items, cached) = self.load(false, &slot, &fetch).await?;
        let mut source = if cached { "cache" } else { "api" };
        if cached && !items.iter().any(|item| item.matches(query)) {
            (items, _) = self.load(true, &slot, &fetch).await?;
            source = "api";
        }

        let matches: Vec<I> = items
            .iter()
            .filter(|item| item.matches(query))
            .cloned()
            .collect();
        if matches.is_empty() {
            let candidates = ordered_candidates(&items, query);
            return Err(not_found(kind, list_command, query, &candidates));
        }
        tracing::debug!(source, matches = matches.len(), "resolved");
        Ok(matches)
    }

    /// このスペースのプロジェクトのキー一覧(アーカイブ済みを含む)。`refresh` なら API から取り直す。
    /// 2つ目の値はキャッシュから返したか
    #[tracing::instrument(skip_all, fields(space = %self.host, refresh = refresh))]
    pub(crate) async fn project_keys(
        &self,
        refresh: bool,
    ) -> Result<(Vec<ProjectKey>, bool), BalomaError> {
        let (keys, cached) = self
            .load(
                refresh,
                |data| &mut data.project_keys,
                || async {
                    let projects = self.client.get_projects().await?;
                    Ok(projects
                        .into_iter()
                        .map(|project| project.project_key)
                        .collect())
                },
            )
            .await?;
        let keys: Vec<ProjectKey> = keys
            .iter()
            .filter_map(|key| ProjectKey::parse_relaxed(key).ok())
            .collect();
        tracing::debug!(
            count = keys.len(),
            source = if cached { "cache" } else { "api" },
            "loaded project keys"
        );
        Ok((keys, cached))
    }

    async fn project(&self, project: &ProjectKey) -> Result<ProjectInfo, BalomaError> {
        let fetch = || async {
            let found = self
                .client
                .get_project(project.as_str())
                .await
                .map_err(|err| match err.kind {
                    ErrorKind::NotFound => {
                        not_found(ResolverKind::Project, None, project.as_str(), &[])
                    }
                    _ => err,
                })?;
            Ok(ProjectInfo {
                id: found.id,
                text_formatting_rule: found.text_formatting_rule,
            })
        };
        let (info, _) = self
            .load(false, |data| &mut data.project(project).project, fetch)
            .await?;
        Ok(info)
    }

    #[tracing::instrument(skip_all, fields(project = %project))]
    pub(crate) async fn resolve_project_id(
        &self,
        project: &ProjectKey,
    ) -> Result<u64, BalomaError> {
        Ok(self.project(project).await?.id)
    }

    #[tracing::instrument(skip_all, fields(project = %project))]
    pub(crate) async fn resolve_text_formatting_rule(
        &self,
        project: &ProjectKey,
    ) -> Result<TextFormattingRule, BalomaError> {
        Ok(self.project(project).await?.text_formatting_rule)
    }

    pub(crate) async fn resolve_status_id(
        &self,
        project: &ProjectKey,
        name: &str,
    ) -> Result<u64, BalomaError> {
        let found = self
            .find(
                ResolverKind::Status,
                None,
                name,
                |data| &mut data.project(project).statuses,
                || convert(self.client.get_project_statuses(project.as_str())),
            )
            .await?;
        Ok(found[0].id)
    }

    /// `excluded_names` 以外の状態の ID。一覧に無い名前は無視する
    pub(crate) async fn status_ids_excluding(
        &self,
        project: &ProjectKey,
        excluded_names: &[String],
    ) -> Result<Vec<u64>, BalomaError> {
        let (statuses, _) = self
            .load(
                false,
                |data| &mut data.project(project).statuses,
                || convert(self.client.get_project_statuses(project.as_str())),
            )
            .await?;
        let excluded: HashSet<&str> = excluded_names.iter().map(String::as_str).collect();
        let ids: Vec<u64> = statuses
            .iter()
            .filter(|status| !excluded.contains(status.name.as_str()))
            .map(|status| status.id)
            .collect();
        tracing::debug!(
            excluded = excluded_names.len(),
            remaining = ids.len(),
            "collected status ids excluding done"
        );
        Ok(ids)
    }

    pub(crate) async fn resolve_issue_type_id(
        &self,
        project: &ProjectKey,
        name: &str,
    ) -> Result<u64, BalomaError> {
        let found = self
            .find(
                ResolverKind::IssueType,
                None,
                name,
                |data| &mut data.project(project).issue_types,
                || convert(self.client.get_project_issue_types(project.as_str())),
            )
            .await?;
        Ok(found[0].id)
    }

    pub(crate) async fn resolve_category_id(
        &self,
        project: &ProjectKey,
        name: &str,
    ) -> Result<u64, BalomaError> {
        let found = self
            .find(
                ResolverKind::Category,
                None,
                name,
                |data| &mut data.project(project).categories,
                || convert(self.client.get_project_categories(project.as_str())),
            )
            .await?;
        Ok(found[0].id)
    }

    /// `kind` はエラーメッセージで報告する用途(`Milestone` または `Version`)
    pub(crate) async fn resolve_version_id(
        &self,
        project: &ProjectKey,
        name: &str,
        kind: ResolverKind,
    ) -> Result<u64, BalomaError> {
        let found = self
            .find(
                kind,
                None,
                name,
                |data| &mut data.project(project).versions,
                || convert(self.client.get_project_versions(project.as_str())),
            )
            .await?;
        Ok(found[0].id)
    }

    pub(crate) async fn resolve_priority_id(&self, name: &str) -> Result<u64, BalomaError> {
        let found = self
            .find(
                ResolverKind::Priority,
                None,
                name,
                |data| &mut data.priorities,
                || convert(self.client.get_priorities()),
            )
            .await?;
        Ok(found[0].id)
    }

    pub(crate) async fn resolve_resolution_id(&self, name: &str) -> Result<u64, BalomaError> {
        let found = self
            .find(
                ResolverKind::Resolution,
                None,
                name,
                |data| &mut data.resolutions,
                || convert(self.client.get_resolutions()),
            )
            .await?;
        Ok(found[0].id)
    }

    /// プロジェクトのカスタム属性の定義の一覧。`refresh` なら API から取り直す。
    /// 2つ目の値はキャッシュから返したか
    pub(crate) async fn project_custom_fields(
        &self,
        project: &ProjectKey,
        refresh: bool,
    ) -> Result<(Vec<CustomFieldDef>, bool), BalomaError> {
        self.load(
            refresh,
            |data| &mut data.project(project).custom_fields,
            || convert(self.client.get_project_custom_fields(project.as_str())),
        )
        .await
    }

    pub(crate) async fn resolve_custom_field(
        &self,
        project: &ProjectKey,
        name: &str,
    ) -> Result<CustomFieldDef, BalomaError> {
        let mut found = self
            .find(
                ResolverKind::CustomField,
                None,
                name,
                |data| &mut data.project(project).custom_fields,
                || convert(self.client.get_project_custom_fields(project.as_str())),
            )
            .await?;
        Ok(found.swap_remove(0))
    }

    /// 表示名・ログイン ID・uniqueId・数値 ID のいずれかで一致するユーザー。`@me` は自分。
    /// `kind` はエラーメッセージで報告する用途(担当者、通知先など)
    pub(crate) async fn resolve_user_id(
        &self,
        project: &ProjectKey,
        name: &str,
        kind: ResolverKind,
    ) -> Result<u64, BalomaError> {
        if name.eq_ignore_ascii_case("@me") {
            return self.resolve_myself_id().await;
        }

        let list_command = format!("baloma api --space {} /projects/{project}/users", self.host);
        let found = self
            .find(
                kind,
                Some(&list_command),
                name,
                |data| &mut data.project(project).users,
                || convert(self.client.get_project_users(project.as_str())),
            )
            .await?;
        match found.as_slice() {
            [user] => Ok(user.id),
            _ => {
                let login_ids: Vec<String> = found.iter().map(Member::display_id).collect();
                Err(ambiguous(kind, name, &login_ids))
            }
        }
    }

    /// メンション変換の宛先(ユーザーとチーム)。`refresh` なら API から取り直す
    #[tracing::instrument(skip_all, fields(project = %project, refresh = refresh))]
    pub(crate) async fn project_members(
        &self,
        project: &ProjectKey,
        refresh: bool,
    ) -> Result<ProjectMembers, BalomaError> {
        let (users, users_cached) = self
            .load(
                refresh,
                |data| &mut data.project(project).users,
                || convert(self.client.get_project_users(project.as_str())),
            )
            .await?;
        let (teams, teams_cached) = self
            .load(
                refresh,
                |data| &mut data.project(project).teams,
                || convert(self.client.get_project_teams(project.as_str())),
            )
            .await?;
        tracing::debug!(
            users = users.len(),
            teams = teams.len(),
            users_cached,
            teams_cached,
            "loaded project members"
        );
        Ok(ProjectMembers {
            users,
            teams,
            cached: users_cached || teams_cached,
        })
    }

    #[tracing::instrument(skip_all)]
    pub(crate) async fn resolve_myself_id(&self) -> Result<u64, BalomaError> {
        let (id, cached) = self
            .load(
                false,
                |data| &mut data.myself_id,
                || async { Ok(self.client.get_myself().await?.id) },
            )
            .await?;
        tracing::debug!(
            id,
            source = if cached { "cache" } else { "api" },
            "resolved myself"
        );
        Ok(id)
    }
}

async fn convert<T, U>(
    fetch: impl Future<Output = Result<Vec<T>, BalomaError>>,
) -> Result<Vec<U>, BalomaError>
where
    T: Into<U>,
{
    Ok(fetch.await?.into_iter().map(Into::into).collect())
}

/// 空白を除いた文字列。名前の照合で空白の有無と種類の違いを無視するために使う
pub(crate) fn without_whitespace(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// リスト属性の項目名を項目 ID に解決する。完全一致を優先し、なければ空白の違いを無視して探す。
/// 項目は属性の定義に含まれているので、`resolve_custom_field` で引いた定義があれば
/// API もキャッシュも触らずに決まる。
pub(crate) fn custom_field_item_id(
    field: &CustomFieldDef,
    item_name: &str,
) -> Result<u64, BalomaError> {
    if let Some(item) = field.items.iter().find(|i| i.name == item_name) {
        return Ok(item.id);
    }

    let key = without_whitespace(item_name);
    let loose: Vec<&Named> = field
        .items
        .iter()
        .filter(|i| without_whitespace(&i.name) == key)
        .collect();
    match loose.as_slice() {
        [item] => return Ok(item.id),
        [] => {}
        _ => {
            let names: Vec<String> = loose.iter().map(|i| i.name.clone()).collect();
            return Err(ambiguous(ResolverKind::CustomFieldItem, item_name, &names));
        }
    }

    let candidates = ordered_candidates(&field.items, item_name);
    Err(not_found(
        ResolverKind::CustomFieldItem,
        None,
        item_name,
        &candidates,
    ))
}

/// スペースごとにキャッシュファイルを分けるためのファイル名。
fn cache_file_name(host: &SpaceHost) -> String {
    format!("resolver-{}.json", host.file_name_component())
}

/// 現在の API キーの SHA-256 指紋(16進)。生の値はキャッシュに保存しない
fn api_key_fingerprint(api_key: &ApiKey) -> String {
    let mut hasher = Sha256::new();
    hasher.update(api_key.expose().as_bytes());
    format!("{:x}", hasher.finalize())
}

fn load_from_file(path: &Path, expected_fingerprint: &str) -> CacheData {
    let content = fs::read_to_string(path).unwrap_or_default();
    match serde_json::from_str::<CacheData>(&content) {
        Ok(data)
            if data.version == CACHE_FORMAT_VERSION
                && data.api_key_fingerprint == expected_fingerprint =>
        {
            data
        }
        _ => CacheData::empty(expected_fingerprint.to_string()),
    }
}

/// 保存失敗はコマンドを失敗させず、`tracing::warn!` に残すだけにする
fn write_cache_to_disk(path: &Path, data: &CacheData) {
    let result = serde_json::to_string_pretty(data)
        .map_err(std::io::Error::other)
        .and_then(|json| atomic_write::write_private(path, json.as_bytes()));
    if let Err(error) = result {
        tracing::warn!(%error, path = %path.display(), "resolver キャッシュの保存に失敗しました");
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

const MAX_HINT_CANDIDATES: usize = 20;

/// 名前解決の対象。ヒントの組み立てを文字列比較に頼ると、
/// 表記を書き間違えたときにヒントが黙って消えるため型で区別する。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolverKind {
    Project,
    Status,
    Assignee,
    NotifyTarget,
    IssueType,
    Priority,
    Resolution,
    CustomField,
    CustomFieldItem,
    Category,
    Milestone,
    Version,
}

impl ResolverKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Project => "プロジェクト",
            Self::Status => "状態",
            Self::Assignee => "担当者",
            Self::NotifyTarget => "通知先",
            Self::IssueType => "種別",
            Self::Priority => "優先度",
            Self::Resolution => "完了理由",
            Self::CustomField => "カスタム属性",
            Self::CustomFieldItem => "カスタム属性の項目",
            Self::Category => "カテゴリー",
            Self::Milestone => "マイルストーン",
            Self::Version => "発生バージョン",
        }
    }

    fn not_found_hint(self, list_command: Option<&str>, candidates: &[String]) -> Option<String> {
        if self == Self::Project {
            return Some(
                "プロジェクトキーが正しいか、そのプロジェクトに参加しているかを確認してください"
                    .to_string(),
            );
        }
        if candidates.is_empty() {
            return None;
        }
        let list = format_candidates(candidates);
        let mut hint = match self {
            Self::Priority | Self::Resolution => format!("{}: {list}", self.label()),
            Self::CustomFieldItem => format!("この属性で指定できる値: {list}"),
            _ => format!("このプロジェクトの{}: {list}", self.label()),
        };
        if let Some(command) = list_command
            && candidates.len() > MAX_HINT_CANDIDATES
        {
            hint.push_str(&format!("。すべての候補は {command} で確認できます"));
        }
        Some(hint)
    }

    fn ambiguous_hint(self, candidates: &[String]) -> Option<String> {
        if candidates.is_empty() {
            return None;
        }
        let list = format_candidates(candidates);
        Some(match self {
            Self::Assignee | Self::NotifyTarget => {
                format!("ログイン ID で指定すると一意に決まります: {list}")
            }
            _ => format!("候補: {list}"),
        })
    }
}

/// 名前が見つからないときのエラー。有効な候補をヒントに並べ、省略したときは
/// `list_command` があればすべての候補を見るコマンドを添える
pub(crate) fn not_found(
    kind: ResolverKind,
    list_command: Option<&str>,
    name: &str,
    candidates: &[String],
) -> BalomaError {
    BalomaError::new(
        ErrorKind::NotFound,
        format!("{}が見つかりません: {name}", kind.label()),
        kind.not_found_hint(list_command, candidates),
    )
}

fn ambiguous(kind: ResolverKind, name: &str, candidates: &[String]) -> BalomaError {
    BalomaError::new(
        ErrorKind::NotFound,
        format!("{}が複数一致しました: {name}", kind.label()),
        kind.ambiguous_hint(candidates),
    )
}

/// ヒントに並べる候補。多すぎるときは先頭だけにして残りの件数を添える
pub(crate) fn format_candidates(candidates: &[String]) -> String {
    let shown = &candidates[..candidates.len().min(MAX_HINT_CANDIDATES)];
    let mut text = shown.join(", ");
    let rest = candidates.len() - shown.len();
    if rest > 0 {
        text.push_str(&format!("、ほか {rest} 件"));
    }
    text
}

#[cfg(test)]
mod tests {
    use httpmock::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::test_util::{http_base_url, projects_json};

    #[test]
    fn not_found_puts_candidates_in_hint() {
        let err = not_found(
            ResolverKind::Status,
            None,
            "対応中",
            &["未対応".to_string(), "処理中".to_string()],
        );
        assert_eq!(err.message, "状態が見つかりません: 対応中");
        assert_eq!(
            err.hint.as_deref(),
            Some("このプロジェクトの状態: 未対応, 処理中")
        );
    }

    #[test]
    fn project_not_found_has_fixed_hint_without_candidates() {
        let err = not_found(ResolverKind::Project, None, "PROJ", &[]);
        assert_eq!(err.message, "プロジェクトが見つかりません: PROJ");
        assert_eq!(
            err.hint.as_deref(),
            Some("プロジェクトキーが正しいか、そのプロジェクトに参加しているかを確認してください")
        );
    }

    #[test]
    fn not_found_omits_hint_without_candidates() {
        let err = not_found(ResolverKind::Status, None, "対応中", &[]);
        assert!(err.hint.is_none());
    }

    #[test]
    fn hint_truncates_many_candidates() {
        let candidates: Vec<String> = (1..=25).map(|i| format!("候補{i}")).collect();
        let hint = not_found(ResolverKind::Assignee, None, "不明", &candidates)
            .hint
            .expect("expected hint");
        assert!(hint.contains("候補1"));
        assert!(hint.contains("候補20"));
        assert!(!hint.contains("候補21"));
        assert!(hint.contains("ほか 5 件"));
    }

    fn member(name: &str, user_id: &str) -> Member {
        Member {
            id: 1,
            user_id: Some(user_id.to_string()),
            name: name.to_string(),
            unique_id: None,
        }
    }

    #[test]
    fn ordered_candidates_put_containing_names_first_and_keep_order() {
        let items: Vec<Named> = ["未対応", "処理中 Alpha", "完了", "alpha 確認"]
            .iter()
            .enumerate()
            .map(|(i, name)| Named {
                id: i as u64,
                name: name.to_string(),
            })
            .collect();
        assert_eq!(
            ordered_candidates(&items, "ALPHA"),
            ["処理中 Alpha", "alpha 確認", "未対応", "完了"]
        );
    }

    #[test]
    fn ordered_member_candidates_match_login_id_but_show_display_name() {
        let members = vec![
            member("田中 花子", "hanako"),
            member("営業部佐藤", "sato.sales"),
            member("佐藤 太郎", "taro"),
            member("鈴木 一郎", "ichiro"),
        ];
        assert_eq!(
            ordered_candidates(&members, "佐藤"),
            ["営業部佐藤", "佐藤 太郎", "田中 花子", "鈴木 一郎"]
        );
        assert_eq!(
            ordered_candidates(&members, "ICHI"),
            ["鈴木 一郎", "田中 花子", "営業部佐藤", "佐藤 太郎"]
        );
    }

    #[test]
    fn hint_adds_list_command_only_when_truncated() {
        let many: Vec<String> = (1..=21).map(|i| format!("候補{i}")).collect();
        let few: Vec<String> = (1..=20).map(|i| format!("候補{i}")).collect();
        let hint = |command, candidates: &[String]| {
            not_found(ResolverKind::Assignee, command, "不明", candidates)
                .hint
                .expect("expected hint")
        };

        assert!(
            hint(Some("baloma api /x"), &many)
                .ends_with("、ほか 1 件。すべての候補は baloma api /x で確認できます")
        );
        assert!(!hint(Some("baloma api /x"), &few).contains("baloma api"));
        assert!(!hint(None, &many).contains("baloma api"));
    }

    #[test]
    fn ambiguous_notify_target_hint_uses_login_ids() {
        let err = ambiguous(
            ResolverKind::NotifyTarget,
            "山田",
            &["yamada".to_string(), "yamada2".to_string()],
        );
        assert_eq!(err.message, "通知先が複数一致しました: 山田");
        assert_eq!(
            err.hint.as_deref(),
            Some("ログイン ID で指定すると一意に決まります: yamada, yamada2")
        );
    }

    fn pk(key: &str) -> ProjectKey {
        key.parse().unwrap()
    }

    fn test_api_key() -> ApiKey {
        ApiKey::new("test-key")
    }

    fn test_host() -> SpaceHost {
        SpaceHost::parse_input("test.backlog.jp").unwrap()
    }

    /// テスト用のスペースに対応するキャッシュファイル
    fn cache_path(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join(cache_file_name(&test_host()))
    }

    fn resolver(server: &MockServer, dir: &tempfile::TempDir) -> Resolver {
        let client = BacklogClient::new(&http_base_url(server), &test_api_key()).unwrap();
        Resolver::new(client, Some(dir.path()), &test_host(), &test_api_key())
    }

    fn mock_get<'a>(
        server: &'a MockServer,
        path: &str,
        body: serde_json::Value,
    ) -> httpmock::Mock<'a> {
        server.mock(|when, then| {
            when.method(GET)
                .path(format!("/api/v2/{path}"))
                .query_param("apiKey", "test-key");
            then.status(200).json_body(body);
        })
    }

    fn saved_cache(dir: &tempfile::TempDir, api_key: &ApiKey) -> CacheData {
        ResolverCache::load(Some(cache_path(dir)), api_key).data
    }

    #[test]
    fn cached_value_expires_after_24_hours() {
        assert_eq!(Cached::now(1).fresh(), Some(&1));
        let expired = Cached {
            value: 1,
            fetched_at: now_secs() - CACHE_TTL_SECS - 1,
        };
        assert_eq!(expired.fresh(), None);
    }

    #[test]
    fn cache_is_saved_only_when_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = ResolverCache::load(Some(cache_path(&dir)), &test_api_key());
        cache.data.myself_id = Some(Cached::now(2));
        cache.save();
        assert!(!cache_path(&dir).exists());

        cache.dirty = true;
        cache.save();
        assert!(cache_path(&dir).exists());
        assert!(!cache.dirty);
    }

    #[test]
    fn cache_without_path_is_never_written() {
        let mut cache = ResolverCache::load(None, &test_api_key());
        cache.data.myself_id = Some(Cached::now(2));
        cache.dirty = true;
        cache.save();
        assert!(!cache.dirty);
        assert!(cache.data.myself_id.is_some());
    }

    #[tokio::test]
    async fn resolver_without_cache_dir_keeps_values_in_process_only() {
        let server = MockServer::start();
        let mock = mock_get(
            &server,
            "users/myself",
            serde_json::json!({ "id": 7, "name": "me" }),
        );
        let client = BacklogClient::new(&http_base_url(&server), &test_api_key()).unwrap();
        let resolver = Resolver::new(client, None, &test_host(), &test_api_key());
        resolver.resolve_myself_id().await.unwrap();
        resolver.resolve_myself_id().await.unwrap();
        mock.assert_calls(1);
    }

    /// API キーやフォーマットのバージョンが違えば、TTL 内でもキャッシュ全体を破棄する
    #[test]
    fn cache_is_discarded_on_api_key_or_version_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let key_a = ApiKey::new("key-a");
        let mut cache = ResolverCache::load(Some(cache_path(&dir)), &key_a);
        cache.data.myself_id = Some(Cached::now(2));
        cache.dirty = true;
        cache.save();

        assert!(saved_cache(&dir, &key_a).myself_id.is_some());
        assert!(saved_cache(&dir, &ApiKey::new("key-b")).myself_id.is_none());

        let mut data = saved_cache(&dir, &key_a);
        data.version = CACHE_FORMAT_VERSION + 1;
        fs::write(cache_path(&dir), serde_json::to_string(&data).unwrap()).unwrap();
        assert!(saved_cache(&dir, &key_a).myself_id.is_none());
    }

    #[test]
    fn corrupt_cache_file_is_treated_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(cache_path(&dir), "not json").unwrap();
        assert!(saved_cache(&dir, &test_api_key()).projects.is_empty());
    }

    /// スペース(ホスト)ごとにキャッシュファイル名が分かれ、混ざらない
    #[test]
    fn cache_file_name_differs_per_space() {
        let name = |host: &str| cache_file_name(&SpaceHost::parse_input(host).unwrap());
        assert_eq!(name("a.backlog.com"), "resolver-a.backlog.com.json");
        assert_eq!(name("b.backlog.jp"), "resolver-b.backlog.jp.json");
        assert_eq!(
            name("backlog.example.com:8443"),
            "resolver-backlog.example.com%3A8443.json"
        );
    }

    #[test]
    fn member_names_skip_missing_ids() {
        let member = Member {
            id: 2,
            user_id: None,
            name: "山田太郎".to_string(),
            unique_id: Some("taro_yamada".to_string()),
        };
        assert_eq!(member.display_id(), "taro_yamada");
        assert_eq!(
            member.names().collect::<Vec<_>>(),
            ["山田太郎", "taro_yamada"]
        );
    }

    #[tokio::test]
    async fn status_ids_excluding_ignores_unknown_done_statuses() {
        let server = MockServer::start();
        mock_get(
            &server,
            "projects/PROJ/statuses",
            json!([
                {"id": 1, "projectId": 1, "name": "未対応"},
                {"id": 2, "projectId": 1, "name": "処理中"},
                {"id": 3, "projectId": 1, "name": "完了"},
            ]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        let ids = resolver
            .status_ids_excluding(
                &pk("PROJ"),
                &["完了".to_string(), "存在しない状態".to_string()],
            )
            .await
            .unwrap();
        assert_eq!(ids, vec![1, 2]);
    }

    #[tokio::test]
    async fn resolve_issue_type_id_reports_candidates() {
        let server = MockServer::start();
        let issue_types = mock_get(
            &server,
            "projects/PROJ/issueTypes",
            json!([{"id": 1, "name": "タスク"}, {"id": 2, "name": "バグ"}]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        assert_eq!(
            resolver
                .resolve_issue_type_id(&pk("PROJ"), "タスク")
                .await
                .unwrap(),
            1
        );

        let err = resolver
            .resolve_issue_type_id(&pk("PROJ"), "不明")
            .await
            .unwrap_err();
        assert_eq!(err.message, "種別が見つかりません: 不明");
        assert_eq!(
            err.hint.as_deref(),
            Some("このプロジェクトの種別: タスク, バグ")
        );
        // キャッシュで見つからなかったときに1回だけ取り直す
        issue_types.assert_calls(2);
    }

    #[tokio::test]
    async fn resolve_priority_and_resolution_report_candidates() {
        let server = MockServer::start();
        mock_get(
            &server,
            "priorities",
            json!([{"id": 2, "name": "高"}, {"id": 3, "name": "中"}, {"id": 4, "name": "低"}]),
        );
        mock_get(
            &server,
            "resolutions",
            json!([{"id": 0, "name": "対応済み"}, {"id": 1, "name": "対応しない"}]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        assert_eq!(resolver.resolve_priority_id("中").await.unwrap(), 3);
        let err = resolver.resolve_priority_id("不明").await.unwrap_err();
        assert_eq!(err.message, "優先度が見つかりません: 不明");
        assert_eq!(err.hint.as_deref(), Some("優先度: 高, 中, 低"));

        assert_eq!(resolver.resolve_resolution_id("対応済み").await.unwrap(), 0);
        let err = resolver.resolve_resolution_id("不明").await.unwrap_err();
        assert_eq!(err.message, "完了理由が見つかりません: 不明");
        assert_eq!(err.hint.as_deref(), Some("完了理由: 対応済み, 対応しない"));
    }

    #[test]
    fn custom_field_item_ignores_whitespace_differences() {
        let item = |id, name: &str| Named {
            id,
            name: name.to_string(),
        };
        let field = CustomFieldDef {
            id: 10,
            type_id: 5,
            name: "作業".to_string(),
            required: false,
            use_issue_type: false,
            applicable_issue_types: vec![],
            items: vec![
                item(1, "22060\t作業名"),
                item(2, "A B"),
                item(3, "AB"),
                item(4, "C　D"),
                item(5, "C D"),
            ],
        };

        assert_eq!(custom_field_item_id(&field, "22060 作業名").unwrap(), 1);
        assert_eq!(custom_field_item_id(&field, "22060作業名").unwrap(), 1);
        assert_eq!(custom_field_item_id(&field, "AB").unwrap(), 3);
        assert_eq!(custom_field_item_id(&field, "A B").unwrap(), 2);
        let err = custom_field_item_id(&field, "CD").unwrap_err();
        assert_eq!(err.message, "カスタム属性の項目が複数一致しました: CD");
        assert_eq!(err.hint.as_deref(), Some("候補: C　D, C D"));
    }

    #[tokio::test]
    async fn resolve_custom_field_and_item_id() {
        let server = MockServer::start();
        mock_get(
            &server,
            "projects/PROJ/customFields",
            json!([{
                "id": 10,
                "typeId": 5,
                "name": "環境",
                "items": [{"id": 1, "name": "本番"}, {"id": 2, "name": "ステージング"}]
            }]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        let field = resolver
            .resolve_custom_field(&pk("PROJ"), "環境")
            .await
            .unwrap();
        assert_eq!(field.id, 10);
        assert_eq!(field.type_id, 5);
        assert_eq!(custom_field_item_id(&field, "本番").unwrap(), 1);

        let err = custom_field_item_id(&field, "不明").unwrap_err();
        assert_eq!(err.message, "カスタム属性の項目が見つかりません: 不明");
        assert_eq!(
            err.hint.as_deref(),
            Some("この属性で指定できる値: 本番, ステージング")
        );

        let err = resolver
            .resolve_custom_field(&pk("PROJ"), "存在しない属性")
            .await
            .unwrap_err();
        assert_eq!(err.message, "カスタム属性が見つかりません: 存在しない属性");
        assert_eq!(
            err.hint.as_deref(),
            Some("このプロジェクトのカスタム属性: 環境")
        );
    }

    #[tokio::test]
    async fn user_matches_by_name_login_id_or_unique_id() {
        let server = MockServer::start();
        mock_get(
            &server,
            "projects/PROJ/users",
            json!([
                {"id": 2, "userId": "yamada", "name": "山田太郎",
                 "nulabAccount": {"nulabId": "x", "name": "山田太郎", "uniqueId": "taro_yamada"}},
                {"id": 3, "userId": "yamada2", "name": "山田"},
                {"id": 4, "userId": "yamada3", "name": "山田"},
            ]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);
        let project = pk("PROJ");

        for name in ["山田太郎", "yamada", "taro_yamada"] {
            let id = resolver
                .resolve_user_id(&project, name, ResolverKind::Assignee)
                .await
                .unwrap();
            assert_eq!(id, 2);
        }

        let err = resolver
            .resolve_user_id(&project, "山田", ResolverKind::Assignee)
            .await
            .unwrap_err();
        assert_eq!(err.message, "担当者が複数一致しました: 山田");
        assert!(err.hint.unwrap().contains("yamada2, yamada3"));
    }

    #[tokio::test]
    async fn user_matches_by_numeric_id() {
        let server = MockServer::start();
        mock_get(
            &server,
            "projects/PROJ/users",
            json!([
                {"id": 123, "userId": "yamada", "name": "山田太郎"},
                {"id": 456, "userId": "sato", "name": "佐藤花子"},
            ]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);
        let project = pk("PROJ");

        let id = resolver
            .resolve_user_id(&project, "123", ResolverKind::Assignee)
            .await
            .unwrap();
        assert_eq!(id, 123);

        let err = resolver
            .resolve_user_id(&project, "0123", ResolverKind::Assignee)
            .await
            .unwrap_err();
        assert_eq!(err.message, "担当者が見つかりません: 0123");
    }

    #[tokio::test]
    async fn user_not_found_hint_lists_all_users_with_space() {
        let server = MockServer::start();
        let users: Vec<_> = (1..=21)
            .map(|i| json!({"id": i, "userId": format!("user{i}"), "name": format!("ユーザー{i}")}))
            .collect();
        mock_get(&server, "projects/PROJ/users", json!(users));
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        let err = resolver
            .resolve_user_id(&pk("PROJ"), "不明", ResolverKind::NotifyTarget)
            .await
            .unwrap_err();
        assert!(err.hint.unwrap().ends_with(
            "すべての候補は baloma api --space test.backlog.jp /projects/PROJ/users で確認できます"
        ));
    }

    #[tokio::test]
    async fn numeric_id_colliding_with_other_users_login_id_is_ambiguous() {
        let server = MockServer::start();
        mock_get(
            &server,
            "projects/PROJ/users",
            json!([
                {"id": 123, "userId": "yamada", "name": "山田太郎"},
                {"id": 456, "userId": "123", "name": "佐藤花子"},
            ]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        let err = resolver
            .resolve_user_id(&pk("PROJ"), "123", ResolverKind::Assignee)
            .await
            .unwrap_err();
        assert_eq!(err.message, "担当者が複数一致しました: 123");
        assert!(err.hint.unwrap().contains("yamada, 123"));
    }

    #[tokio::test]
    async fn numeric_id_and_login_id_of_same_user_is_not_ambiguous() {
        let server = MockServer::start();
        mock_get(
            &server,
            "projects/PROJ/users",
            json!([{"id": 123, "userId": "123", "name": "山田太郎"}]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        let id = resolver
            .resolve_user_id(&pk("PROJ"), "123", ResolverKind::Assignee)
            .await
            .unwrap();
        assert_eq!(id, 123);
    }

    #[tokio::test]
    async fn unknown_project_is_reported_as_project_not_found() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/projects/NOPE");
            then.status(404).json_body(json!({
                "errors": [{"message": "No project.", "code": 6, "moreInfo": ""}]
            }));
        });
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        let err = resolver.resolve_project_id(&pk("NOPE")).await.unwrap_err();
        assert_eq!(err.message, "プロジェクトが見つかりません: NOPE");
    }

    #[tokio::test]
    async fn project_members_refresh_refetches_users_and_teams() {
        let server = MockServer::start();
        let users = mock_get(
            &server,
            "projects/PROJ/users",
            json!([{"id": 2, "userId": "taro", "name": "山田太郎"}]),
        );
        let teams = mock_get(
            &server,
            "projects/PROJ/teams",
            json!([{"id": 7, "name": "開発チーム"}]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);
        let project = pk("PROJ");

        let members = resolver.project_members(&project, false).await.unwrap();
        assert!(!members.cached);
        assert_eq!(members.users.len(), 1);
        assert_eq!(members.teams[0].id, 7);

        let members = resolver.project_members(&project, false).await.unwrap();
        assert!(members.cached);
        users.assert_calls(1);
        teams.assert_calls(1);

        let members = resolver.project_members(&project, true).await.unwrap();
        assert!(!members.cached);
        users.assert_calls(2);
        teams.assert_calls(2);
    }

    /// 取り直した値は Drop 時に保存され、次の Resolver はキャッシュから引く
    #[tokio::test]
    async fn fetched_values_are_saved_on_drop() {
        let server = MockServer::start();
        let project = mock_get(
            &server,
            "projects/PROJ",
            json!({"id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": "backlog"}),
        );
        let statuses = mock_get(
            &server,
            "projects/PROJ/statuses",
            json!([{"id": 1, "projectId": 1, "name": "未対応"}]),
        );
        let dir = tempfile::tempdir().unwrap();

        let first = resolver(&server, &dir);
        first.resolve_project_id(&pk("PROJ")).await.unwrap();
        first
            .resolve_status_id(&pk("PROJ"), "未対応")
            .await
            .unwrap();
        assert!(!cache_path(&dir).exists());
        drop(first);

        let second = resolver(&server, &dir);
        assert_eq!(second.resolve_project_id(&pk("PROJ")).await.unwrap(), 1);
        assert_eq!(
            second
                .resolve_text_formatting_rule(&pk("PROJ"))
                .await
                .unwrap(),
            TextFormattingRule::Backlog
        );
        assert_eq!(
            second
                .resolve_status_id(&pk("PROJ"), "未対応")
                .await
                .unwrap(),
            1
        );
        project.assert_calls(1);
        statuses.assert_calls(1);
    }

    /// 種類ごとに取得時刻を持ち、期限切れの種類だけ取り直す
    #[tokio::test]
    async fn expired_kind_is_refetched_independently() {
        let server = MockServer::start();
        let project = mock_get(
            &server,
            "projects/PROJ",
            json!({"id": 1, "projectKey": "PROJ", "name": "Test", "textFormattingRule": "markdown"}),
        );
        let statuses = mock_get(
            &server,
            "projects/PROJ/statuses",
            json!([{"id": 1, "projectId": 1, "name": "未対応"}]),
        );
        let dir = tempfile::tempdir().unwrap();

        let first = resolver(&server, &dir);
        first.resolve_project_id(&pk("PROJ")).await.unwrap();
        first
            .resolve_status_id(&pk("PROJ"), "未対応")
            .await
            .unwrap();
        drop(first);

        let mut data = saved_cache(&dir, &test_api_key());
        let entry = data.project(&pk("PROJ"));
        entry.statuses.as_mut().unwrap().fetched_at = now_secs() - CACHE_TTL_SECS - 1;
        fs::write(cache_path(&dir), serde_json::to_string(&data).unwrap()).unwrap();

        let second = resolver(&server, &dir);
        second.resolve_project_id(&pk("PROJ")).await.unwrap();
        second
            .resolve_status_id(&pk("PROJ"), "未対応")
            .await
            .unwrap();
        project.assert_calls(1);
        statuses.assert_calls(2);
    }

    #[tokio::test]
    async fn project_keys_are_cached_and_refreshable() {
        let server = MockServer::start();
        let mut mock = mock_get(&server, "projects", projects_json(&["PROJ", "old_one"]));
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        let (keys, cached) = resolver.project_keys(false).await.unwrap();
        assert_eq!(keys, vec![pk("PROJ"), pk("OLD_ONE")]);
        assert!(!cached);
        let (_, cached) = resolver.project_keys(false).await.unwrap();
        assert!(cached);
        mock.assert_calls(1);

        mock.delete();
        mock_get(&server, "projects", projects_json(&["NEW"]));
        let (keys, cached) = resolver.project_keys(true).await.unwrap();
        assert_eq!(keys, vec![pk("NEW")]);
        assert!(!cached);
    }

    #[tokio::test]
    async fn project_keys_are_read_from_the_saved_cache() {
        let server = MockServer::start();
        let mock = mock_get(&server, "projects", projects_json(&["PROJ"]));
        let dir = tempfile::tempdir().unwrap();
        resolver(&server, &dir).project_keys(false).await.unwrap();

        let (keys, cached) = resolver(&server, &dir).project_keys(false).await.unwrap();
        assert_eq!(keys, vec![pk("PROJ")]);
        assert!(cached);
        mock.assert_calls(1);
    }

    #[tokio::test]
    async fn project_caches_are_isolated() {
        let server = MockServer::start();
        mock_get(
            &server,
            "projects/A/statuses",
            json!([{"id": 1, "projectId": 1, "name": "未対応"}]),
        );
        mock_get(
            &server,
            "projects/B/statuses",
            json!([{"id": 10, "projectId": 2, "name": "Open"}]),
        );
        let dir = tempfile::tempdir().unwrap();
        let resolver = resolver(&server, &dir);

        assert_eq!(
            resolver
                .resolve_status_id(&pk("A"), "未対応")
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            resolver.resolve_status_id(&pk("B"), "Open").await.unwrap(),
            10
        );
        assert!(resolver.resolve_status_id(&pk("A"), "Open").await.is_err());
    }
}
