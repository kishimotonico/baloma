use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::client::BacklogClient;
use crate::error::{BalomaError, ResolverKind};
use crate::models::User;

const CACHE_TTL_SECS: u64 = 24 * 60 * 60;
const CACHE_FILE_NAME: &str = "resolver.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedUser {
    id: u64,
    user_id: String,
    name: String,
}

impl From<&User> for CachedUser {
    fn from(user: &User) -> Self {
        Self {
            id: user.id,
            user_id: user.user_id.clone(),
            name: user.name.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedStatus {
    id: u64,
    name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ProjectCacheEntry {
    id: u64,
    /// API の表示順を保つ。候補一覧のエラーメッセージが毎回同じ順で出るようにするため
    statuses: Vec<CachedStatus>,
    users: Vec<CachedUser>,
    last_updated: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ResolverCacheData {
    myself_id: Option<u64>,
    myself_last_updated: Option<u64>,
    projects: HashMap<String, ProjectCacheEntry>,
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
        if is_expired(entry.last_updated) {
            return None;
        }
        Some(entry.id)
    }

    pub fn get_status_id(&self, project_key: &str, name: &str) -> Option<u64> {
        let entry = self.data.projects.get(project_key)?;
        if is_expired(entry.last_updated) {
            return None;
        }
        entry.statuses.iter().find(|s| s.name == name).map(|s| s.id)
    }

    pub fn status_names(&self, project_key: &str) -> Vec<String> {
        self.data
            .projects
            .get(project_key)
            .map(|entry| entry.statuses.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default()
    }

    pub fn find_user_matches(&self, project_key: &str, query: &str) -> Vec<CachedUser> {
        let entry = match self.data.projects.get(project_key) {
            Some(e) if !is_expired(e.last_updated) => e,
            _ => return vec![],
        };

        entry
            .users
            .iter()
            .filter(|u| u.name == query || u.user_id == query)
            .cloned()
            .collect()
    }

    pub fn user_display_names(&self, project_key: &str) -> Vec<String> {
        self.data
            .projects
            .get(project_key)
            .map(|entry| entry.users.iter().map(|u| u.name.clone()).collect())
            .unwrap_or_default()
    }

    pub fn get_myself_id(&self) -> Option<u64> {
        match self.data.myself_last_updated {
            Some(ts) if !is_expired(ts) => self.data.myself_id,
            _ => None,
        }
    }

    pub fn set_project(
        &mut self,
        project_key: &str,
        project_id: u64,
        statuses: Vec<CachedStatus>,
        users: Vec<CachedUser>,
    ) {
        let now = now_secs();
        self.data.projects.insert(
            project_key.to_string(),
            ProjectCacheEntry {
                id: project_id,
                statuses,
                users,
                last_updated: now,
            },
        );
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

    pub async fn resolve_project_id(&self, project_key: &str) -> Result<u64, BalomaError> {
        let key = project_key.to_uppercase();
        if let Some(id) = self.cache.lock().unwrap().get_project_id(&key) {
            return Ok(id);
        }

        self.refresh_project(&key).await?;
        self.cache
            .lock()
            .unwrap()
            .get_project_id(&key)
            .ok_or_else(|| BalomaError::resolver_not_found(ResolverKind::Project, &key, &[]))
    }

    pub async fn resolve_status_id(
        &self,
        project_key: &str,
        status_name: &str,
    ) -> Result<u64, BalomaError> {
        let key = project_key.to_uppercase();

        if let Some(id) = self.cache.lock().unwrap().get_status_id(&key, status_name) {
            return Ok(id);
        }

        // 見つからないときはキャッシュを更新してから再検索する。
        // 更新は1回だけで、それでも無ければ候補付きのエラーにする。
        self.refresh_project(&key).await?;

        let cache = self.cache.lock().unwrap();
        if let Some(id) = cache.get_status_id(&key, status_name) {
            return Ok(id);
        }

        let candidates = cache.status_names(&key);
        Err(BalomaError::resolver_not_found(
            ResolverKind::Status,
            status_name,
            &candidates,
        ))
    }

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

        // 見つからないときはキャッシュを更新してから再検索する(更新は1回だけ)
        if matches.is_empty() {
            self.refresh_project(&key).await?;
            matches = self.cache.lock().unwrap().find_user_matches(&key, assignee);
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
            1 => Ok(matches[0].id),
            _ => {
                let login_ids: Vec<String> = matches.iter().map(|u| u.user_id.clone()).collect();
                Err(BalomaError::resolver_ambiguous(
                    ResolverKind::Assignee,
                    assignee,
                    &login_ids,
                ))
            }
        }
    }

    pub async fn resolve_myself_id(&self) -> Result<u64, BalomaError> {
        if let Some(id) = self.cache.lock().unwrap().get_myself_id() {
            return Ok(id);
        }

        let user = self.client.get_myself().await?;
        self.cache.lock().unwrap().set_myself_id(user.id);
        Ok(user.id)
    }

    async fn refresh_project(&self, project_key: &str) -> Result<(), BalomaError> {
        let project = self.client.get_project(project_key).await?;
        let statuses = self.client.get_project_statuses(project_key).await?;
        let users = self.client.get_project_users(project_key).await?;

        let cached_statuses: Vec<CachedStatus> = statuses
            .iter()
            .map(|s| CachedStatus {
                id: s.id,
                name: s.name.clone(),
            })
            .collect();

        let cached_users: Vec<CachedUser> = users.iter().map(CachedUser::from).collect();

        self.cache.lock().unwrap().set_project(
            project_key,
            project.id,
            cached_statuses,
            cached_users,
        );

        Ok(())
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
    serde_json::from_str(&content).unwrap_or_default()
}

fn is_expired(last_updated: u64) -> bool {
    now_secs().saturating_sub(last_updated) > CACHE_TTL_SECS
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

    fn statuses(items: &[(&str, u64)]) -> Vec<CachedStatus> {
        items
            .iter()
            .map(|(name, id)| CachedStatus {
                id: *id,
                name: name.to_string(),
            })
            .collect()
    }

    fn temp_cache_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "baloma-resolver-test-{}-{}",
            std::process::id(),
            label
        ))
    }

    #[test]
    fn cache_ttl_expires_after_24_hours() {
        let path = temp_cache_path("ttl");
        let mut cache = ResolverCache::with_path(path.clone());
        cache.set_project("PROJ", 1, statuses(&[("未対応", 1)]), vec![]);

        assert_eq!(cache.get_project_id("PROJ"), Some(1));
        assert_eq!(cache.get_status_id("PROJ", "未対応"), Some(1));

        // TTL を過ぎたエントリは無いものとして扱われ、再取得を促す
        let mut data = load_from_file(&path);
        data.projects.get_mut("PROJ").unwrap().last_updated = now_secs() - CACHE_TTL_SECS - 1;
        fs::write(&path, serde_json::to_string(&data).unwrap()).unwrap();

        let cache = ResolverCache::with_path(path.clone());
        assert!(cache.get_project_id("PROJ").is_none());
        assert!(cache.get_status_id("PROJ", "未対応").is_none());
        assert!(cache.find_user_matches("PROJ", "山田太郎").is_empty());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn project_caches_are_isolated() {
        let path = temp_cache_path("isolated");
        let mut cache = ResolverCache::with_path(path.clone());

        cache.set_project("A", 1, statuses(&[("未対応", 1)]), vec![]);
        cache.set_project("B", 2, statuses(&[("Open", 10)]), vec![]);

        assert_eq!(cache.get_status_id("A", "未対応"), Some(1));
        assert_eq!(cache.get_status_id("B", "Open"), Some(10));
        assert_eq!(cache.get_status_id("A", "Open"), None);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn user_matches_by_name_or_login_id() {
        let path = temp_cache_path("user-match");
        let mut cache = ResolverCache::with_path(path.clone());

        let users = vec![CachedUser {
            id: 2,
            user_id: "yamada".to_string(),
            name: "山田太郎".to_string(),
        }];
        cache.set_project("PROJ", 1, vec![], users);

        let matches = cache.find_user_matches("PROJ", "山田太郎");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].id, 2);

        let matches = cache.find_user_matches("PROJ", "yamada");
        assert_eq!(matches.len(), 1);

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
                user_id: "yamada".to_string(),
                name: "山田".to_string(),
            },
            CachedUser {
                id: 3,
                user_id: "yamada2".to_string(),
                name: "山田".to_string(),
            },
        ];
        cache.set_project("PROJ", 1, vec![], users);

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
        cache.set_project("PROJ", 1, statuses(&[("未対応", 1), ("処理中", 2)]), vec![]);

        let names = cache.status_names("PROJ");
        assert!(names.contains(&"未対応".to_string()));
        assert!(names.contains(&"処理中".to_string()));

        let _ = fs::remove_file(&path);
    }
}
