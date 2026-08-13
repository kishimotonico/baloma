use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::client::BacklogClient;
use crate::error::{BalomaError, ResolverKind};
use crate::models::{CustomFieldDefinition, User};

const CACHE_TTL_SECS: u64 = 24 * 60 * 60;
const CACHE_FILE_NAME: &str = "resolver.json";
/// キャッシュのフォーマットバージョン。構造を変えたらインクリメントする。
/// 不一致(フィールド欠落含む)のキャッシュは全体を破棄して再取得する
const CACHE_FORMAT_VERSION: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedUser {
    id: u64,
    /// ログイン ID。Nulab アカウント統合済みスペースでは null になりうる
    user_id: Option<String>,
    name: String,
    /// Nulab アカウントの uniqueId。クラシックアカウントでは null
    unique_id: Option<String>,
}

impl From<&User> for CachedUser {
    fn from(user: &User) -> Self {
        Self {
            id: user.id,
            user_id: user.user_id.clone(),
            name: user.name.clone(),
            unique_id: user.nulab_account.as_ref().map(|a| a.unique_id.clone()),
        }
    }
}

impl CachedUser {
    /// 候補一覧やエラーメッセージでの表示用。ログイン ID → uniqueId の順で使い、
    /// どちらもなければ数値 ID を出す
    fn display_id(&self) -> String {
        self.user_id
            .clone()
            .or_else(|| self.unique_id.clone())
            .unwrap_or_else(|| self.id.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedStatus {
    id: u64,
    name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedIssueType {
    id: u64,
    name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedCustomFieldItem {
    id: u64,
    name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedCustomField {
    id: u64,
    type_id: u64,
    name: String,
    items: Vec<CachedCustomFieldItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedPriority {
    id: u64,
    name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedResolution {
    id: u64,
    name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ProjectCacheEntry {
    id: u64,
    project_last_updated: Option<u64>,
    /// API の表示順を保つ。候補一覧のエラーメッセージが毎回同じ順で出るようにするため
    statuses: Vec<CachedStatus>,
    statuses_last_updated: Option<u64>,
    users: Vec<CachedUser>,
    users_last_updated: Option<u64>,
    issue_types: Vec<CachedIssueType>,
    issue_types_last_updated: Option<u64>,
    custom_fields: Vec<CachedCustomField>,
    custom_fields_last_updated: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolverCacheData {
    /// フィールド欠落時はパース失敗となり、キャッシュ全体が破棄される
    version: u32,
    myself_id: Option<u64>,
    myself_last_updated: Option<u64>,
    priorities: Vec<CachedPriority>,
    priorities_last_updated: Option<u64>,
    resolutions: Vec<CachedResolution>,
    resolutions_last_updated: Option<u64>,
    projects: HashMap<String, ProjectCacheEntry>,
}

impl Default for ResolverCacheData {
    fn default() -> Self {
        Self {
            version: CACHE_FORMAT_VERSION,
            myself_id: None,
            myself_last_updated: None,
            priorities: vec![],
            priorities_last_updated: None,
            resolutions: vec![],
            resolutions_last_updated: None,
            projects: HashMap::new(),
        }
    }
}

#[derive(Debug)]
struct ResolverCache {
    path: PathBuf,
    data: ResolverCacheData,
}

impl ResolverCache {
    pub fn new() -> Self {
        let path = cache_file_path().unwrap_or_else(|| PathBuf::from(CACHE_FILE_NAME));
        let data = load_from_file(&path);
        Self { path, data }
    }

    #[cfg(test)]
    pub fn with_path(path: PathBuf) -> Self {
        let data = load_from_file(&path);
        Self { path, data }
    }

    pub fn get_project_id(&self, project_key: &str) -> Option<u64> {
        let entry = self.data.projects.get(project_key)?;
        if !is_fresh(entry.project_last_updated) {
            return None;
        }
        Some(entry.id)
    }

    pub fn get_status_id(&self, project_key: &str, name: &str) -> Option<u64> {
        let entry = self.data.projects.get(project_key)?;
        if !is_fresh(entry.statuses_last_updated) {
            return None;
        }
        entry.statuses.iter().find(|s| s.name == name).map(|s| s.id)
    }

    pub fn get_issue_type_id(&self, project_key: &str, name: &str) -> Option<u64> {
        let entry = self.data.projects.get(project_key)?;
        if !is_fresh(entry.issue_types_last_updated) {
            return None;
        }
        entry
            .issue_types
            .iter()
            .find(|t| t.name == name)
            .map(|t| t.id)
    }

    pub fn get_custom_field(&self, project_key: &str, name: &str) -> Option<CachedCustomField> {
        let entry = self.data.projects.get(project_key)?;
        if !is_fresh(entry.custom_fields_last_updated) {
            return None;
        }
        entry.custom_fields.iter().find(|f| f.name == name).cloned()
    }

    pub fn get_priority_id(&self, name: &str) -> Option<u64> {
        match self.data.priorities_last_updated {
            Some(ts) if !is_expired(ts) => {}
            _ => return None,
        }
        self.data
            .priorities
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.id)
    }

    pub fn get_resolution_id(&self, name: &str) -> Option<u64> {
        match self.data.resolutions_last_updated {
            Some(ts) if !is_expired(ts) => {}
            _ => return None,
        }
        self.data
            .resolutions
            .iter()
            .find(|r| r.name == name)
            .map(|r| r.id)
    }

    pub fn status_names(&self, project_key: &str) -> Vec<String> {
        self.data
            .projects
            .get(project_key)
            .filter(|entry| is_fresh(entry.statuses_last_updated))
            .map(|entry| entry.statuses.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default()
    }

    pub fn project_statuses(&self, project_key: &str) -> Vec<CachedStatus> {
        match self.data.projects.get(project_key) {
            Some(entry) if is_fresh(entry.statuses_last_updated) => entry.statuses.clone(),
            _ => vec![],
        }
    }

    pub fn issue_type_names(&self, project_key: &str) -> Vec<String> {
        self.data
            .projects
            .get(project_key)
            .filter(|entry| is_fresh(entry.issue_types_last_updated))
            .map(|entry| entry.issue_types.iter().map(|t| t.name.clone()).collect())
            .unwrap_or_default()
    }

    pub fn custom_field_names(&self, project_key: &str) -> Vec<String> {
        self.data
            .projects
            .get(project_key)
            .filter(|entry| is_fresh(entry.custom_fields_last_updated))
            .map(|entry| entry.custom_fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default()
    }

    pub fn priority_names(&self) -> Vec<String> {
        self.data
            .priorities
            .iter()
            .map(|p| p.name.clone())
            .collect()
    }

    pub fn resolution_names(&self) -> Vec<String> {
        self.data
            .resolutions
            .iter()
            .map(|r| r.name.clone())
            .collect()
    }

    pub fn find_user_matches(&self, project_key: &str, query: &str) -> Vec<CachedUser> {
        let entry = match self.data.projects.get(project_key) {
            Some(e) if is_fresh(e.users_last_updated) => e,
            _ => return vec![],
        };

        entry
            .users
            .iter()
            .filter(|u| {
                u.name == query
                    || u.user_id.as_deref() == Some(query)
                    || u.unique_id.as_deref() == Some(query)
            })
            .cloned()
            .collect()
    }

    pub fn user_display_names(&self, project_key: &str) -> Vec<String> {
        self.data
            .projects
            .get(project_key)
            .filter(|entry| is_fresh(entry.users_last_updated))
            .map(|entry| entry.users.iter().map(|u| u.name.clone()).collect())
            .unwrap_or_default()
    }

    pub fn get_myself_id(&self) -> Option<u64> {
        match self.data.myself_last_updated {
            Some(ts) if !is_expired(ts) => self.data.myself_id,
            _ => None,
        }
    }

    pub fn has_fresh_statuses(&self, project_key: &str) -> bool {
        self.data
            .projects
            .get(project_key)
            .is_some_and(|entry| is_fresh(entry.statuses_last_updated))
    }

    pub fn set_project(&mut self, project_key: &str, project_id: u64) {
        let entry = self
            .data
            .projects
            .entry(project_key.to_string())
            .or_default();
        entry.id = project_id;
        entry.project_last_updated = Some(now_secs());
        self.save();
    }

    #[cfg(test)]
    pub fn set_project_metadata_for_test(
        &mut self,
        project_key: &str,
        project_id: u64,
        statuses: Vec<CachedStatus>,
        users: Vec<CachedUser>,
        issue_types: Vec<CachedIssueType>,
        custom_fields: Vec<CachedCustomField>,
    ) {
        self.set_project(project_key, project_id);
        self.set_statuses(project_key, statuses);
        self.set_users(project_key, users);
        self.set_issue_types(project_key, issue_types);
        self.set_custom_fields(project_key, custom_fields);
    }

    pub fn set_statuses(&mut self, project_key: &str, statuses: Vec<CachedStatus>) {
        let entry = self
            .data
            .projects
            .entry(project_key.to_string())
            .or_default();
        entry.statuses = statuses;
        entry.statuses_last_updated = Some(now_secs());
        self.save();
    }

    pub fn set_users(&mut self, project_key: &str, users: Vec<CachedUser>) {
        let entry = self
            .data
            .projects
            .entry(project_key.to_string())
            .or_default();
        entry.users = users;
        entry.users_last_updated = Some(now_secs());
        self.save();
    }

    pub fn set_issue_types(&mut self, project_key: &str, issue_types: Vec<CachedIssueType>) {
        let entry = self
            .data
            .projects
            .entry(project_key.to_string())
            .or_default();
        entry.issue_types = issue_types;
        entry.issue_types_last_updated = Some(now_secs());
        self.save();
    }

    pub fn set_custom_fields(&mut self, project_key: &str, custom_fields: Vec<CachedCustomField>) {
        let entry = self
            .data
            .projects
            .entry(project_key.to_string())
            .or_default();
        entry.custom_fields = custom_fields;
        entry.custom_fields_last_updated = Some(now_secs());
        self.save();
    }

    pub fn set_priorities(&mut self, priorities: Vec<CachedPriority>) {
        let now = now_secs();
        self.data.priorities = priorities;
        self.data.priorities_last_updated = Some(now);
        self.save();
    }

    pub fn set_resolutions(&mut self, resolutions: Vec<CachedResolution>) {
        let now = now_secs();
        self.data.resolutions = resolutions;
        self.data.resolutions_last_updated = Some(now);
        self.save();
    }

    pub fn set_myself_id(&mut self, id: u64) {
        let now = now_secs();
        self.data.myself_id = Some(id);
        self.data.myself_last_updated = Some(now);
        self.save();
    }

    fn save(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.data) {
            let _ = fs::write(&self.path, json);
        }
    }
}

pub struct Resolver {
    client: BacklogClient,
    cache: Mutex<ResolverCache>,
}

impl Resolver {
    pub fn new(client: BacklogClient) -> Self {
        Self {
            client,
            cache: Mutex::new(ResolverCache::new()),
        }
    }

    /// キャッシュの置き場所を指定して作る。テストが開発者の
    /// `~/.cache/baloma/` を読み書きしないようにするため。
    #[cfg(test)]
    fn with_cache_path(client: BacklogClient, path: PathBuf) -> Self {
        Self {
            client,
            cache: Mutex::new(ResolverCache::with_path(path)),
        }
    }

    #[tracing::instrument(skip_all, fields(project = %project_key))]
    pub async fn resolve_project_id(&self, project_key: &str) -> Result<u64, BalomaError> {
        let key = project_key.to_uppercase();
        if let Some(id) = self.cache.lock().unwrap().get_project_id(&key) {
            tracing::debug!(id, source = "cache", "resolved project");
            return Ok(id);
        }

        self.refresh_project(&key).await?;
        self.cache
            .lock()
            .unwrap()
            .get_project_id(&key)
            .inspect(|id| tracing::debug!(id, source = "api", "resolved project"))
            .ok_or_else(|| BalomaError::resolver_not_found(ResolverKind::Project, &key, &[]))
    }

    #[tracing::instrument(skip_all, fields(status = %status_name))]
    pub async fn resolve_status_id(
        &self,
        project_key: &str,
        status_name: &str,
    ) -> Result<u64, BalomaError> {
        let key = project_key.to_uppercase();

        if let Some(id) = self.cache.lock().unwrap().get_status_id(&key, status_name) {
            tracing::debug!(id, source = "cache", "resolved status");
            return Ok(id);
        }

        // 見つからないときはキャッシュを更新してから再検索する。
        // 更新は1回だけで、それでも無ければ候補付きのエラーにする。
        self.refresh_statuses(&key).await?;

        let cache = self.cache.lock().unwrap();
        if let Some(id) = cache.get_status_id(&key, status_name) {
            tracing::debug!(id, source = "api", "resolved status");
            return Ok(id);
        }

        let candidates = cache.status_names(&key);
        Err(BalomaError::resolver_not_found(
            ResolverKind::Status,
            status_name,
            &candidates,
        ))
    }

    pub async fn status_ids_excluding(
        &self,
        project_key: &str,
        excluded_names: &[String],
    ) -> Result<Vec<u64>, BalomaError> {
        let key = project_key.to_uppercase();
        let excluded: std::collections::HashSet<&str> =
            excluded_names.iter().map(String::as_str).collect();

        if !self.cache.lock().unwrap().has_fresh_statuses(&key) {
            self.refresh_statuses(&key).await?;
        }

        let statuses = self.cache.lock().unwrap().project_statuses(&key);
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

    #[tracing::instrument(skip_all, fields(issue_type = %name))]
    pub async fn resolve_issue_type_id(
        &self,
        project_key: &str,
        name: &str,
    ) -> Result<u64, BalomaError> {
        let key = project_key.to_uppercase();

        if let Some(id) = self.cache.lock().unwrap().get_issue_type_id(&key, name) {
            tracing::debug!(id, source = "cache", "resolved issue type");
            return Ok(id);
        }

        self.refresh_issue_types(&key).await?;

        let cache = self.cache.lock().unwrap();
        if let Some(id) = cache.get_issue_type_id(&key, name) {
            tracing::debug!(id, source = "api", "resolved issue type");
            return Ok(id);
        }

        let candidates = cache.issue_type_names(&key);
        Err(BalomaError::resolver_not_found(
            ResolverKind::IssueType,
            name,
            &candidates,
        ))
    }

    #[tracing::instrument(skip_all, fields(priority = %name))]
    pub async fn resolve_priority_id(&self, name: &str) -> Result<u64, BalomaError> {
        if let Some(id) = self.cache.lock().unwrap().get_priority_id(name) {
            tracing::debug!(id, source = "cache", "resolved priority");
            return Ok(id);
        }

        self.refresh_priorities().await?;

        let cache = self.cache.lock().unwrap();
        if let Some(id) = cache.get_priority_id(name) {
            tracing::debug!(id, source = "api", "resolved priority");
            return Ok(id);
        }

        let candidates = cache.priority_names();
        Err(BalomaError::resolver_not_found(
            ResolverKind::Priority,
            name,
            &candidates,
        ))
    }

    #[tracing::instrument(skip_all, fields(resolution = %name))]
    pub async fn resolve_resolution_id(&self, name: &str) -> Result<u64, BalomaError> {
        if let Some(id) = self.cache.lock().unwrap().get_resolution_id(name) {
            tracing::debug!(id, source = "cache", "resolved resolution");
            return Ok(id);
        }

        self.refresh_resolutions().await?;

        let cache = self.cache.lock().unwrap();
        if let Some(id) = cache.get_resolution_id(name) {
            tracing::debug!(id, source = "api", "resolved resolution");
            return Ok(id);
        }

        let candidates = cache.resolution_names();
        Err(BalomaError::resolver_not_found(
            ResolverKind::Resolution,
            name,
            &candidates,
        ))
    }

    #[tracing::instrument(skip_all, fields(custom_field = %name))]
    pub async fn resolve_custom_field(
        &self,
        project_key: &str,
        name: &str,
    ) -> Result<CustomFieldDefinition, BalomaError> {
        let key = project_key.to_uppercase();

        if let Some(field) = self.cache.lock().unwrap().get_custom_field(&key, name) {
            tracing::debug!(id = field.id, source = "cache", "resolved custom field");
            return Ok(to_custom_field_definition(field));
        }

        self.refresh_custom_fields(&key).await?;

        let cache = self.cache.lock().unwrap();
        if let Some(field) = cache.get_custom_field(&key, name) {
            tracing::debug!(id = field.id, source = "api", "resolved custom field");
            return Ok(to_custom_field_definition(field));
        }

        let candidates = cache.custom_field_names(&key);
        Err(BalomaError::resolver_not_found(
            ResolverKind::CustomField,
            name,
            &candidates,
        ))
    }

    #[tracing::instrument(skip_all, fields(assignee = %assignee))]
    pub async fn resolve_assignee_id(
        &self,
        project_key: &str,
        assignee: &str,
    ) -> Result<u64, BalomaError> {
        if assignee.eq_ignore_ascii_case("@me") {
            return self.resolve_myself_id().await;
        }

        let key = project_key.to_uppercase();
        let mut matches = self.cache.lock().unwrap().find_user_matches(&key, assignee);
        let mut source = "cache";

        // 見つからないときはキャッシュを更新してから再検索する(更新は1回だけ)
        if matches.is_empty() {
            self.refresh_users(&key).await?;
            matches = self.cache.lock().unwrap().find_user_matches(&key, assignee);
            source = "api";
        }

        match matches.len() {
            0 => {
                let candidates = self.cache.lock().unwrap().user_display_names(&key);
                Err(BalomaError::resolver_not_found(
                    ResolverKind::Assignee,
                    assignee,
                    &candidates,
                ))
            }
            1 => {
                tracing::debug!(id = matches[0].id, source, "resolved assignee");
                Ok(matches[0].id)
            }
            _ => {
                let login_ids: Vec<String> = matches.iter().map(CachedUser::display_id).collect();
                Err(BalomaError::resolver_ambiguous(
                    ResolverKind::Assignee,
                    assignee,
                    &login_ids,
                ))
            }
        }
    }

    #[tracing::instrument(skip_all)]
    pub async fn resolve_myself_id(&self) -> Result<u64, BalomaError> {
        if let Some(id) = self.cache.lock().unwrap().get_myself_id() {
            tracing::debug!(id, source = "cache", "resolved myself");
            return Ok(id);
        }

        let user = self.client.get_myself().await?;
        self.cache.lock().unwrap().set_myself_id(user.id);
        tracing::debug!(id = user.id, source = "api", "resolved myself");
        Ok(user.id)
    }

    async fn refresh_project(&self, project_key: &str) -> Result<(), BalomaError> {
        let project = self.client.get_project(project_key).await?;
        self.cache
            .lock()
            .unwrap()
            .set_project(project_key, project.id);
        Ok(())
    }

    async fn refresh_statuses(&self, project_key: &str) -> Result<(), BalomaError> {
        let statuses = self.client.get_project_statuses(project_key).await?;
        let cached: Vec<CachedStatus> = statuses
            .iter()
            .map(|s| CachedStatus {
                id: s.id,
                name: s.name.clone(),
            })
            .collect();
        self.cache.lock().unwrap().set_statuses(project_key, cached);
        Ok(())
    }

    async fn refresh_users(&self, project_key: &str) -> Result<(), BalomaError> {
        let users = self.client.get_project_users(project_key).await?;
        let cached: Vec<CachedUser> = users.iter().map(CachedUser::from).collect();
        self.cache.lock().unwrap().set_users(project_key, cached);
        Ok(())
    }

    async fn refresh_issue_types(&self, project_key: &str) -> Result<(), BalomaError> {
        let issue_types = self.client.get_project_issue_types(project_key).await?;
        let cached: Vec<CachedIssueType> = issue_types
            .iter()
            .map(|t| CachedIssueType {
                id: t.id,
                name: t.name.clone(),
            })
            .collect();
        self.cache
            .lock()
            .unwrap()
            .set_issue_types(project_key, cached);
        Ok(())
    }

    async fn refresh_custom_fields(&self, project_key: &str) -> Result<(), BalomaError> {
        let custom_fields = self.client.get_project_custom_fields(project_key).await?;
        let cached: Vec<CachedCustomField> = custom_fields
            .iter()
            .map(|f| CachedCustomField {
                id: f.id,
                type_id: f.type_id,
                name: f.name.clone(),
                items: f
                    .items
                    .iter()
                    .map(|i| CachedCustomFieldItem {
                        id: i.id,
                        name: i.name.clone(),
                    })
                    .collect(),
            })
            .collect();
        self.cache
            .lock()
            .unwrap()
            .set_custom_fields(project_key, cached);
        Ok(())
    }

    async fn refresh_priorities(&self) -> Result<(), BalomaError> {
        let priorities = self.client.get_priorities().await?;
        let cached: Vec<CachedPriority> = priorities
            .iter()
            .map(|p| CachedPriority {
                id: p.id,
                name: p.name.clone(),
            })
            .collect();
        self.cache.lock().unwrap().set_priorities(cached);
        Ok(())
    }

    async fn refresh_resolutions(&self) -> Result<(), BalomaError> {
        let resolutions = self.client.get_resolutions().await?;
        let cached: Vec<CachedResolution> = resolutions
            .iter()
            .map(|r| CachedResolution {
                id: r.id,
                name: r.name.clone(),
            })
            .collect();
        self.cache.lock().unwrap().set_resolutions(cached);
        Ok(())
    }
}

/// リスト属性の項目名を項目 ID に解決する。項目は属性の定義に含まれているので、
/// `resolve_custom_field` で引いた定義があれば API もキャッシュも触らずに決まる。
pub fn custom_field_item_id(
    field: &CustomFieldDefinition,
    item_name: &str,
) -> Result<u64, BalomaError> {
    if let Some(item) = field.items.iter().find(|i| i.name == item_name) {
        return Ok(item.id);
    }

    let candidates: Vec<String> = field.items.iter().map(|i| i.name.clone()).collect();
    Err(BalomaError::resolver_not_found(
        ResolverKind::CustomFieldItem,
        item_name,
        &candidates,
    ))
}

fn to_custom_field_definition(field: CachedCustomField) -> CustomFieldDefinition {
    CustomFieldDefinition {
        id: field.id,
        type_id: field.type_id,
        name: field.name,
        items: field
            .items
            .into_iter()
            .map(|i| crate::models::CustomFieldItem {
                id: i.id,
                name: i.name,
            })
            .collect(),
    }
}

fn cache_file_path() -> Option<PathBuf> {
    ProjectDirs::from("", "", "baloma").map(|dirs| dirs.cache_dir().join(CACHE_FILE_NAME))
}

fn load_from_file(path: &Path) -> ResolverCacheData {
    let content = fs::read_to_string(path).unwrap_or_default();
    if content.trim().is_empty() {
        return ResolverCacheData::default();
    }
    match serde_json::from_str::<ResolverCacheData>(&content) {
        Ok(data) if data.version == CACHE_FORMAT_VERSION => data,
        _ => ResolverCacheData::default(),
    }
}

fn is_expired(last_updated: u64) -> bool {
    now_secs().saturating_sub(last_updated) > CACHE_TTL_SECS
}

fn is_fresh(last_updated: Option<u64>) -> bool {
    last_updated.is_some_and(|timestamp| !is_expired(timestamp))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::ApiKey;

    fn statuses(items: &[(&str, u64)]) -> Vec<CachedStatus> {
        items
            .iter()
            .map(|(name, id)| CachedStatus {
                id: *id,
                name: name.to_string(),
            })
            .collect()
    }

    /// テスト専用のキャッシュファイルのパス。開発者の `~/.cache/baloma/` を
    /// 読み書きしないよう、Resolver を作るテストは必ずこれを使う。
    /// 前回の実行で同じ PID が割り当てられても影響が出ないよう、先に消しておく。
    fn temp_cache_path(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "baloma-resolver-test-{}-{}",
            std::process::id(),
            label
        ));
        let _ = fs::remove_file(&path);
        path
    }

    #[test]
    fn cache_ttl_expires_after_24_hours() {
        let path = temp_cache_path("ttl");
        let mut cache = ResolverCache::with_path(path.clone());
        cache.set_project_metadata_for_test(
            "PROJ",
            1,
            statuses(&[("未対応", 1)]),
            vec![],
            vec![],
            vec![],
        );

        assert_eq!(cache.get_project_id("PROJ"), Some(1));
        assert_eq!(cache.get_status_id("PROJ", "未対応"), Some(1));

        // TTL を過ぎたエントリは無いものとして扱われ、再取得を促す
        let mut data = load_from_file(&path);
        let entry = data.projects.get_mut("PROJ").unwrap();
        entry.project_last_updated = Some(now_secs() - CACHE_TTL_SECS - 1);
        entry.statuses_last_updated = Some(now_secs() - CACHE_TTL_SECS - 1);
        entry.users_last_updated = Some(now_secs() - CACHE_TTL_SECS - 1);
        fs::write(&path, serde_json::to_string(&data).unwrap()).unwrap();

        let cache = ResolverCache::with_path(path.clone());
        assert!(cache.get_project_id("PROJ").is_none());
        assert!(cache.get_status_id("PROJ", "未対応").is_none());
        assert!(cache.find_user_matches("PROJ", "山田太郎").is_empty());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn cache_ttl_is_independent_per_project_metadata_kind() {
        let path = temp_cache_path("independent-ttl");
        let mut cache = ResolverCache::with_path(path.clone());
        cache.set_project_metadata_for_test(
            "PROJ",
            1,
            statuses(&[("未対応", 1)]),
            vec![CachedUser {
                id: 2,
                user_id: Some("yamada".to_string()),
                name: "山田太郎".to_string(),
                unique_id: None,
            }],
            vec![],
            vec![],
        );

        let mut data = load_from_file(&path);
        data.projects.get_mut("PROJ").unwrap().statuses_last_updated =
            Some(now_secs() - CACHE_TTL_SECS - 1);
        fs::write(&path, serde_json::to_string(&data).unwrap()).unwrap();

        let cache = ResolverCache::with_path(path.clone());
        assert_eq!(cache.get_project_id("PROJ"), Some(1));
        assert!(cache.get_status_id("PROJ", "未対応").is_none());
        assert_eq!(cache.find_user_matches("PROJ", "yamada").len(), 1);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn project_caches_are_isolated() {
        let path = temp_cache_path("isolated");
        let mut cache = ResolverCache::with_path(path.clone());

        cache.set_project_metadata_for_test(
            "A",
            1,
            statuses(&[("未対応", 1)]),
            vec![],
            vec![],
            vec![],
        );
        cache.set_project_metadata_for_test(
            "B",
            2,
            statuses(&[("Open", 10)]),
            vec![],
            vec![],
            vec![],
        );

        assert_eq!(cache.get_status_id("A", "未対応"), Some(1));
        assert_eq!(cache.get_status_id("B", "Open"), Some(10));
        assert_eq!(cache.get_status_id("A", "Open"), None);

        let _ = fs::remove_file(&path);
    }

    /// version が一致しないキャッシュは TTL 内でも全体が破棄される
    #[test]
    fn cache_with_version_mismatch_is_discarded() {
        let path = temp_cache_path("version-mismatch");
        let mut cache = ResolverCache::with_path(path.clone());
        cache.set_project_metadata_for_test("PROJ", 1, vec![], vec![], vec![], vec![]);
        assert_eq!(cache.get_project_id("PROJ"), Some(1));

        let mut data = load_from_file(&path);
        data.version = CACHE_FORMAT_VERSION + 1;
        fs::write(&path, serde_json::to_string(&data).unwrap()).unwrap();

        let cache = ResolverCache::with_path(path.clone());
        assert_eq!(cache.get_project_id("PROJ"), None);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn user_matches_by_name_login_id_or_unique_id() {
        let path = temp_cache_path("user-match");
        let mut cache = ResolverCache::with_path(path.clone());

        let users = vec![CachedUser {
            id: 2,
            user_id: Some("yamada".to_string()),
            name: "山田太郎".to_string(),
            unique_id: Some("taro_yamada".to_string()),
        }];
        cache.set_project_metadata_for_test("PROJ", 1, vec![], users, vec![], vec![]);

        let matches = cache.find_user_matches("PROJ", "山田太郎");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].id, 2);

        let matches = cache.find_user_matches("PROJ", "yamada");
        assert_eq!(matches.len(), 1);

        let matches = cache.find_user_matches("PROJ", "taro_yamada");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].id, 2);

        assert!(cache.find_user_matches("PROJ", "不明").is_empty());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn duplicate_user_names_produce_multiple_matches() {
        let path = temp_cache_path("duplicate");
        let mut cache = ResolverCache::with_path(path.clone());

        let users = vec![
            CachedUser {
                id: 2,
                user_id: Some("yamada".to_string()),
                name: "山田".to_string(),
                unique_id: None,
            },
            CachedUser {
                id: 3,
                user_id: Some("yamada2".to_string()),
                name: "山田".to_string(),
                unique_id: None,
            },
        ];
        cache.set_project_metadata_for_test("PROJ", 1, vec![], users, vec![], vec![]);

        let matches = cache.find_user_matches("PROJ", "山田");
        assert_eq!(matches.len(), 2);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn corrupt_cache_file_is_treated_as_empty() {
        let path = temp_cache_path("corrupt");
        fs::write(&path, "not json").unwrap();
        let cache = ResolverCache::with_path(path.clone());
        assert!(cache.get_project_id("PROJ").is_none());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn status_names_lists_candidates() {
        let path = temp_cache_path("status-names");
        let mut cache = ResolverCache::with_path(path.clone());
        cache.set_project_metadata_for_test(
            "PROJ",
            1,
            statuses(&[("未対応", 1), ("処理中", 2)]),
            vec![],
            vec![],
            vec![],
        );

        let names = cache.status_names("PROJ");
        assert!(names.contains(&"未対応".to_string()));
        assert!(names.contains(&"処理中".to_string()));

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn custom_field_caches_are_isolated_per_project() {
        let path = temp_cache_path("custom-field-isolated");
        let mut cache = ResolverCache::with_path(path.clone());

        let a_fields = vec![CachedCustomField {
            id: 1,
            type_id: 5,
            name: "環境".to_string(),
            items: vec![CachedCustomFieldItem {
                id: 1,
                name: "本番".to_string(),
            }],
        }];
        let b_fields = vec![CachedCustomField {
            id: 2,
            type_id: 5,
            name: "環境".to_string(),
            items: vec![CachedCustomFieldItem {
                id: 1,
                name: "ステージング".to_string(),
            }],
        }];

        cache.set_project_metadata_for_test("A", 1, vec![], vec![], vec![], a_fields);
        cache.set_project_metadata_for_test("B", 2, vec![], vec![], vec![], b_fields);

        let a_field = cache.get_custom_field("A", "環境").unwrap();
        assert_eq!(a_field.items[0].name, "本番");
        let b_field = cache.get_custom_field("B", "環境").unwrap();
        assert_eq!(b_field.items[0].name, "ステージング");

        let _ = fs::remove_file(&path);
    }

    #[tokio::test]
    async fn status_ids_excluding_ignores_unknown_done_statuses() {
        use httpmock::prelude::*;
        use serde_json::json;

        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 1, "projectKey": "PROJ", "name": "Test"}));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/statuses")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 1, "projectId": 1, "name": "未対応"},
                {"id": 2, "projectId": 1, "name": "処理中"},
                {"id": 3, "projectId": 1, "name": "完了"},
            ]));
        });
        for path in ["users", "issueTypes", "customFields"] {
            server.mock(|when, then| {
                when.method(GET)
                    .path(format!("/api/v2/projects/PROJ/{path}"))
                    .query_param("apiKey", "test-key");
                then.status(200).json_body(json!([]));
            });
        }

        let client = BacklogClient::new(&server.base_url(), &ApiKey::new("test-key")).unwrap();
        let cache_path = temp_cache_path("status-exclude");
        let resolver = Resolver::with_cache_path(client, cache_path.clone());

        let ids = resolver
            .status_ids_excluding("PROJ", &["完了".to_string(), "存在しない状態".to_string()])
            .await
            .unwrap();
        assert_eq!(ids, vec![1, 2]);

        let _ = fs::remove_file(&cache_path);
    }

    #[tokio::test]
    async fn resolve_issue_type_id_hits_cache_and_reports_candidates() {
        use httpmock::prelude::*;

        let server = MockServer::start();
        project_refresh_mocks(&server);

        let client = BacklogClient::new(&server.base_url(), &ApiKey::new("test-key")).unwrap();
        let cache_path = temp_cache_path("issue-type-resolve");
        let resolver = Resolver::with_cache_path(client, cache_path.clone());

        let id = resolver
            .resolve_issue_type_id("PROJ", "タスク")
            .await
            .unwrap();
        assert_eq!(id, 1);

        let err = resolver
            .resolve_issue_type_id("PROJ", "不明")
            .await
            .unwrap_err();
        assert_eq!(err.message, "種別が見つかりません: 不明");
        assert_eq!(
            err.hint.as_deref(),
            Some("このプロジェクトの種別: タスク, バグ")
        );
    }

    #[tokio::test]
    async fn resolve_priority_id_hits_cache_and_reports_candidates() {
        use httpmock::prelude::*;
        use serde_json::json;

        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/priorities")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 2, "name": "高"},
                {"id": 3, "name": "中"},
                {"id": 4, "name": "低"},
            ]));
        });

        let client = BacklogClient::new(&server.base_url(), &ApiKey::new("test-key")).unwrap();
        let cache_path = temp_cache_path("priority-resolve");
        let resolver = Resolver::with_cache_path(client, cache_path.clone());

        let id = resolver.resolve_priority_id("中").await.unwrap();
        assert_eq!(id, 3);

        let err = resolver.resolve_priority_id("不明").await.unwrap_err();
        assert_eq!(err.message, "優先度が見つかりません: 不明");
        assert_eq!(err.hint.as_deref(), Some("優先度: 高, 中, 低"));
    }

    #[tokio::test]
    async fn resolve_resolution_id_hits_cache_and_reports_candidates() {
        use httpmock::prelude::*;
        use serde_json::json;

        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/resolutions")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 0, "name": "対応済み"},
                {"id": 1, "name": "対応しない"},
            ]));
        });

        let client = BacklogClient::new(&server.base_url(), &ApiKey::new("test-key")).unwrap();
        let cache_path = temp_cache_path("resolution-resolve");
        let resolver = Resolver::with_cache_path(client, cache_path.clone());

        let id = resolver.resolve_resolution_id("対応済み").await.unwrap();
        assert_eq!(id, 0);

        let err = resolver.resolve_resolution_id("不明").await.unwrap_err();
        assert_eq!(err.message, "完了理由が見つかりません: 不明");
        assert_eq!(err.hint.as_deref(), Some("完了理由: 対応済み, 対応しない"));

        let _ = fs::remove_file(&cache_path);
    }

    #[tokio::test]
    async fn resolve_custom_field_and_item_id() {
        use httpmock::prelude::*;

        let server = MockServer::start();
        project_refresh_mocks(&server);

        let client = BacklogClient::new(&server.base_url(), &ApiKey::new("test-key")).unwrap();
        let cache_path = temp_cache_path("custom-field-resolve");
        let resolver = Resolver::with_cache_path(client, cache_path.clone());

        let field = resolver.resolve_custom_field("PROJ", "環境").await.unwrap();
        assert_eq!(field.id, 10);
        assert_eq!(field.type_id, 5);

        assert_eq!(custom_field_item_id(&field, "本番").unwrap(), 1);

        let err = custom_field_item_id(&field, "不明").unwrap_err();
        assert_eq!(err.message, "カスタム属性の項目が見つかりません: 不明");
        assert_eq!(
            err.hint.as_deref(),
            Some("この属性で指定できる値: 本番, ステージング")
        );

        // 属性名そのものが無いときは候補付きで弾く(ここで再帰的にロックを取ると固まる)
        let err = resolver
            .resolve_custom_field("PROJ", "存在しない属性")
            .await
            .unwrap_err();
        assert_eq!(err.message, "カスタム属性が見つかりません: 存在しない属性");
        assert_eq!(
            err.hint.as_deref(),
            Some("このプロジェクトのカスタム属性: 環境")
        );
    }

    fn project_refresh_mocks(server: &httpmock::MockServer) {
        use httpmock::prelude::*;
        use serde_json::json;

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 1, "projectKey": "PROJ", "name": "Test"}));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/statuses")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/users")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/issueTypes")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {"id": 1, "name": "タスク"},
                {"id": 2, "name": "バグ"},
            ]));
        });
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/projects/PROJ/customFields")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([
                {
                    "id": 10,
                    "typeId": 5,
                    "name": "環境",
                    "items": [
                        {"id": 1, "name": "本番"},
                        {"id": 2, "name": "ステージング"},
                    ]
                }
            ]));
        });
    }
}
