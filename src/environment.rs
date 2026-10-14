//! プロセスの外から受け取る値(パスと環境変数)。main で一度だけ解決し、各層へ引数で渡す。

use std::collections::HashMap;
use std::path::PathBuf;

use directories::{BaseDirs, ProjectDirs};

const APP_NAME: &str = "baloma";

pub struct Environment {
    pub paths: AppPaths,
    pub vars: EnvVars,
}

impl Environment {
    pub fn from_process() -> Self {
        Self {
            paths: AppPaths::from_system(),
            vars: EnvVars::from_process(),
        }
    }
}

/// アプリが読み書きする場所。ディレクトリの規約はここだけで決める。
#[derive(Debug, Clone)]
pub struct AppPaths {
    /// グローバル設定ファイル。ホームディレクトリが分からなければ `None`
    pub(crate) config_file: Option<PathBuf>,
    /// 認証情報ファイル(グローバル設定ファイルと同じディレクトリ)
    pub(crate) credentials_file: Option<PathBuf>,
    /// resolver キャッシュとエクスポートの既定先の親。ホームディレクトリが分からなければ `None`
    pub(crate) cache_dir: Option<PathBuf>,
    pub log_dir: Option<PathBuf>,
    pub(crate) home: Option<PathBuf>,
    pub(crate) cwd: Option<PathBuf>,
}

impl AppPaths {
    pub(crate) fn from_system() -> Self {
        let project = ProjectDirs::from("", "", APP_NAME);
        let base = BaseDirs::new();
        Self {
            config_file: project
                .as_ref()
                .map(|dirs| dirs.config_dir().join("config.toml")),
            credentials_file: project
                .as_ref()
                .map(|dirs| dirs.config_dir().join("credentials.toml")),
            cache_dir: project.as_ref().map(|dirs| dirs.cache_dir().to_path_buf()),
            log_dir: base.as_ref().map(|base| {
                base.state_dir()
                    .unwrap_or_else(|| base.data_local_dir())
                    .join(APP_NAME)
                    .join("logs")
            }),
            home: base.as_ref().map(|base| base.home_dir().to_path_buf()),
            cwd: std::env::current_dir().ok(),
        }
    }

    /// `issue export` の既定の出力先
    pub(crate) fn export_dir(&self) -> Option<PathBuf> {
        self.cache_dir.as_ref().map(|dir| dir.join("export"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(cache_dir: Option<&str>) -> AppPaths {
        AppPaths {
            config_file: None,
            credentials_file: None,
            cache_dir: cache_dir.map(PathBuf::from),
            log_dir: None,
            home: None,
            cwd: None,
        }
    }

    #[test]
    fn export_dir_is_under_cache_dir() {
        assert_eq!(
            paths(Some("/cache")).export_dir(),
            Some(PathBuf::from("/cache/export"))
        );
    }

    #[test]
    fn export_dir_is_none_without_cache_dir() {
        assert_eq!(paths(None).export_dir(), None);
    }
}

/// 環境変数。UTF-8 でない値は持たない(参照する変数はどれも UTF-8 を前提にする)。
#[derive(Debug, Clone, Default)]
pub struct EnvVars(HashMap<String, String>);

impl EnvVars {
    pub fn from_process() -> Self {
        Self(
            std::env::vars_os()
                .filter_map(|(key, value)| {
                    Some((key.into_string().ok()?, value.into_string().ok()?))
                })
                .collect(),
        )
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
}

impl<K: Into<String>, V: Into<String>> FromIterator<(K, V)> for EnvVars {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        Self(
            iter.into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        )
    }
}
