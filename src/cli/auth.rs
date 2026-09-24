use std::collections::{BTreeMap, HashSet};

use clap::{Args, Subcommand};

use super::CLI_HELP_TEMPLATE;
use serde::Serialize;

use crate::config::{self, Config, ConfigSource, LoadedConfig};
use crate::error::BalomaError;
use crate::models::User;
use crate::output::{Output, OutputFormat};
use crate::permission::{Action, Permission, PermissionLayers, Resource};
use crate::secrets::ApiKey;
use crate::service::Service;

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    subcommand_help_heading = "サブコマンド",
    next_help_heading = "オプション"
)]
pub struct AuthArgs {
    #[command(subcommand)]
    pub command: AuthCommand,
}

#[derive(Subcommand)]
pub enum AuthCommand {
    /// 対話的にスペース URL と API キーを設定する
    Login,
    /// 保存された API キーを削除する
    Logout,
    /// 認証状態を確認する
    Status,
}

pub async fn run(args: AuthArgs, format: OutputFormat) -> Result<i32, BalomaError> {
    let output = Output::new(format);
    match args.command {
        AuthCommand::Login => login(&output).await.map(|_| 0),
        AuthCommand::Logout => logout(&output).await.map(|_| 0),
        AuthCommand::Status => status(&output).await.map(|_| 0),
    }
}

async fn login(output: &Output) -> Result<(), BalomaError> {
    let file_config = config::load_file_only()?;

    let space_url = prompt_space_url(file_config.space_url.as_deref())?;
    let api_key = prompt_api_key(file_config.api_key.as_ref())?;

    // 保存する前に、入力された認証情報が実際に通るかを確かめる
    let service = Service::with_credentials(
        space_url.clone(),
        api_key.clone(),
        file_config.default_project.clone(),
        file_config.done_statuses.clone(),
    )?;
    let user = service.current_user().await?;

    let to_save = login_save_config(&file_config, space_url, api_key);

    let path = config::save(&to_save)?;
    output.note(format!("設定を保存しました: {}", path.display()));

    match output.format() {
        OutputFormat::Text => {
            output.write_text_lines(&[format!(
                "認証しました: {} ({})",
                user.name,
                user.display_id()
            )])?;
        }
        OutputFormat::Json => {
            let data = LoginResult {
                space_url: to_save.space_url.clone().unwrap_or_default(),
                user: user.into(),
            };
            output.write_json_data(&data)?;
        }
    }

    Ok(())
}

/// 既存ファイルの内容をベースに認証情報だけ差し替える。フィールドを1つずつ
/// 組み立て直すと、新しく増えた設定(permissions など)を書き忘れて落としかねないため。
fn login_save_config(file_config: &Config, space_url: String, api_key: ApiKey) -> Config {
    Config {
        space_url: Some(space_url),
        api_key: Some(api_key),
        ..file_config.clone()
    }
}

async fn logout(output: &Output) -> Result<(), BalomaError> {
    let removed = config::remove_api_key_from_file()?;

    if std::env::var(config::ENV_API_KEY).is_ok_and(|v| !v.trim().is_empty()) {
        output.note(format!(
            "設定ファイルの API キーは削除しましたが、環境変数 {} が設定されています",
            config::ENV_API_KEY
        ));
    }

    let message = if removed {
        "API キーを削除しました"
    } else {
        "削除する API キーはありませんでした"
    };

    match output.format() {
        OutputFormat::Text => output.write_text_lines(&[message])?,
        OutputFormat::Json => output.write_json_data(&LogoutResult {
            removed,
            message: message.to_string(),
        })?,
    }

    Ok(())
}

async fn status(output: &Output) -> Result<(), BalomaError> {
    let loaded = config::load()?;
    let service = Service::from_loaded(&loaded)?;
    let user = service.current_user().await?;
    let permissions = permission_status(service.permissions());

    match output.format() {
        OutputFormat::Text => {
            let mut lines = status_text_lines(&loaded, &user);
            lines.extend(permission_status_text_lines(&permissions));
            output.write_text_lines(&lines)?;
        }
        OutputFormat::Json => {
            output.write_json_data(&status_json(&loaded, &user, permissions))?;
        }
    }

    Ok(())
}

fn prompt_space_url(existing: Option<&str>) -> Result<String, BalomaError> {
    use std::io::{self, Write};

    let prompt = match existing {
        Some(url) => format!("スペース URL [{url}]: "),
        None => "スペース URL: ".to_string(),
    };

    eprint!("{prompt}");
    io::stderr()
        .flush()
        .map_err(|e| BalomaError::internal_error(e.to_string()))?;
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(|e| BalomaError::internal_error(e.to_string()))?;

    let trimmed = input.trim();
    if trimmed.is_empty() {
        existing
            .map(config::normalize_space_url)
            .transpose()?
            .ok_or_else(BalomaError::config_missing)
    } else {
        config::normalize_space_url(trimmed)
    }
}

fn prompt_api_key(existing: Option<&ApiKey>) -> Result<ApiKey, BalomaError> {
    let prompt = if existing.is_some() {
        "API キー (空入力で変更なし): "
    } else {
        "API キー: "
    };

    let input = rpassword::prompt_password(prompt)
        .map_err(|e| BalomaError::internal_error(format!("API キーの入力に失敗: {e}")))?;

    if input.is_empty() {
        existing.cloned().ok_or_else(BalomaError::config_missing)
    } else {
        Ok(ApiKey::new(input))
    }
}

fn status_text_lines(loaded: &LoadedConfig, user: &User) -> Vec<String> {
    let mut lines = Vec::new();

    if let Some(url) = &loaded.config.space_url {
        lines.push(format!("スペース: {url}"));
    }

    let source = match loaded.api_key_source {
        Some(ConfigSource::Env) => " (環境変数)",
        Some(ConfigSource::File) => " (設定ファイル)",
        None => "",
    };
    lines.push(format!("APIキー: 設定済み{source}"));
    lines.push(format!("ユーザー: {} ({})", user.name, user.display_id()));

    match &loaded.config.default_project {
        Some(project) => lines.push(format!("既定プロジェクト: {project}")),
        None => lines.push("既定プロジェクト: 未設定".to_string()),
    }

    lines
}

fn status_json(loaded: &LoadedConfig, user: &User, permissions: PermissionStatus) -> StatusResult {
    StatusResult {
        space_url: loaded.config.space_url.clone().unwrap_or_default(),
        api_key_source: loaded.api_key_source.map(source_label),
        user: user.into(),
        default_project: loaded.config.default_project.clone(),
        permissions: permissions.into(),
    }
}

fn source_label(source: ConfigSource) -> &'static str {
    match source {
        ConfigSource::Env => "env",
        ConfigSource::File => "file",
    }
}

/// 権限の並び順は固定(issue → comment → attachment → api、read → write)。
const PERMISSION_ORDER: [Permission; 8] = [
    Permission::new(Resource::Issue, Action::Read),
    Permission::new(Resource::Issue, Action::Write),
    Permission::new(Resource::Comment, Action::Read),
    Permission::new(Resource::Comment, Action::Write),
    Permission::new(Resource::Attachment, Action::Read),
    Permission::new(Resource::Attachment, Action::Write),
    Permission::new(Resource::Api, Action::Read),
    Permission::new(Resource::Api, Action::Write),
];

fn ordered_permission_strings(permissions: &HashSet<Permission>) -> Vec<String> {
    PERMISSION_ORDER
        .iter()
        .filter(|permission| permissions.contains(permission))
        .map(Permission::to_string)
        .collect()
}

/// `auth status` で表示する権限まわりの情報。テキスト・JSON 両方の出力元になる。
struct PermissionStatus {
    global_config_path: Option<String>,
    local_config_path: Option<String>,
    default: Vec<String>,
    api: Vec<String>,
    projects: BTreeMap<String, Vec<String>>,
}

fn permission_status(layers: &PermissionLayers) -> PermissionStatus {
    let projects = layers
        .configured_project_keys()
        .into_iter()
        .map(|key| {
            let permissions =
                ordered_permission_strings(&layers.effective_project_permissions(&key));
            (key, permissions)
        })
        .collect();

    PermissionStatus {
        global_config_path: layers.global_config_path().map(|p| p.display().to_string()),
        local_config_path: layers.local_config_path().map(|p| p.display().to_string()),
        default: ordered_permission_strings(&layers.effective_default_permissions()),
        api: ordered_permission_strings(&layers.effective_api_permissions()),
        projects,
    }
}

fn format_permission_list(permissions: &[String]) -> String {
    if permissions.is_empty() {
        "なし".to_string()
    } else {
        permissions.join(", ")
    }
}

fn permission_status_text_lines(status: &PermissionStatus) -> Vec<String> {
    let mut lines = vec![
        format!(
            "グローバル設定: {}",
            status
                .global_config_path
                .as_deref()
                .unwrap_or("解決できません")
        ),
        format!(
            "ローカル設定: {}",
            status.local_config_path.as_deref().unwrap_or("なし")
        ),
        format!("既定権限: {}", format_permission_list(&status.default)),
        format!("API権限: {}", format_permission_list(&status.api)),
    ];

    if status.projects.is_empty() {
        lines.push("プロジェクト別権限: なし".to_string());
    } else {
        lines.push("プロジェクト別権限:".to_string());
        for (key, permissions) in &status.projects {
            lines.push(format!("  {key}: {}", format_permission_list(permissions)));
        }
    }

    lines
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UserSummary {
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    unique_id: Option<String>,
}

impl From<&User> for UserSummary {
    fn from(user: &User) -> Self {
        Self {
            id: user.id,
            user_id: user.user_id.clone(),
            name: user.name.clone(),
            unique_id: user.nulab_account.as_ref().map(|a| a.unique_id.clone()),
        }
    }
}

impl From<User> for UserSummary {
    fn from(user: User) -> Self {
        Self::from(&user)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LoginResult {
    space_url: String,
    user: UserSummary,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LogoutResult {
    removed: bool,
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusResult {
    space_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_key_source: Option<&'static str>,
    user: UserSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_project: Option<String>,
    permissions: PermissionStatusJson,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PermissionStatusJson {
    global_config: Option<String>,
    local_config: Option<String>,
    default: Vec<String>,
    api: Vec<String>,
    projects: BTreeMap<String, Vec<String>>,
}

impl From<PermissionStatus> for PermissionStatusJson {
    fn from(status: PermissionStatus) -> Self {
        Self {
            global_config: status.global_config_path,
            local_config: status.local_config_path,
            default: status.default,
            api: status.api,
            projects: status.projects,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn login_save_config_preserves_done_statuses_from_file() {
        let file_config = Config {
            space_url: Some("https://old.backlog.com".to_string()),
            api_key: Some(ApiKey::new("old-key")),
            default_project: Some("MYAPP".to_string()),
            done_statuses: Some(vec!["処理済み".to_string(), "完了".to_string()]),
            permissions: None,
        };

        let to_save = login_save_config(
            &file_config,
            "https://example.backlog.com".to_string(),
            ApiKey::new("new-key"),
        );

        assert_eq!(
            to_save.done_statuses,
            Some(vec!["処理済み".to_string(), "完了".to_string()])
        );
    }

    #[test]
    fn login_save_config_omits_done_statuses_when_not_in_file() {
        let file_config = Config::default();

        let to_save = login_save_config(
            &file_config,
            "https://example.backlog.com".to_string(),
            ApiKey::new("new-key"),
        );

        assert_eq!(to_save.done_statuses, None);
    }

    #[test]
    fn login_save_config_preserves_permissions_from_file() {
        let mut permissions = BTreeMap::new();
        permissions.insert("default".to_string(), vec!["issue:read".to_string()]);
        let file_config = Config {
            space_url: Some("https://old.backlog.com".to_string()),
            api_key: Some(ApiKey::new("old-key")),
            default_project: Some("MYAPP".to_string()),
            done_statuses: None,
            permissions: Some(permissions.clone()),
        };

        let to_save = login_save_config(
            &file_config,
            "https://example.backlog.com".to_string(),
            ApiKey::new("new-key"),
        );

        assert_eq!(to_save.permissions, Some(permissions));
        assert_eq!(to_save.default_project.as_deref(), Some("MYAPP"));
    }
}
