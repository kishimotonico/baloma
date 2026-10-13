use clap::{Args, Subcommand};

use super::CLI_HELP_TEMPLATE;
use serde::Serialize;

use crate::config::{self, ConfigSource, LoadedConfig};
use crate::environment::Environment;
use crate::error::BalomaError;
use crate::models::User;
use crate::output::{Output, OutputFormat};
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

pub async fn run(
    args: AuthArgs,
    env: &Environment,
    format: OutputFormat,
) -> Result<i32, BalomaError> {
    let output = Output::new(format);
    match args.command {
        AuthCommand::Login => login(env, &output).await.map(|_| 0),
        AuthCommand::Logout => logout(env, &output).await.map(|_| 0),
        AuthCommand::Status => status(env, &output).await.map(|_| 0),
    }
}

async fn login(env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let path = config::global_config_file(&env.paths)?;
    let file_config = config::read_global(path)?.unwrap_or_default();

    let space_url = prompt_space_url(file_config.space_url.as_deref())?;
    let api_key = prompt_api_key(file_config.api_key.as_ref())?;

    // 保存する前に、入力された認証情報が実際に通るかを確かめる
    let service = Service::with_credentials(
        space_url.clone(),
        api_key.clone(),
        &env.paths.cache_dir,
        output.rate_limit_notice(),
    )?;
    let user = service.current_user().await?;

    config::save_login(&space_url, &api_key, path)?;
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
                space_url,
                user: user.into(),
            };
            output.write_json_data(&data)?;
        }
    }

    Ok(())
}

async fn logout(env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let loaded = config::load(&env.paths, &env.vars)?;
    let removed = match &env.paths.config_file {
        Some(path) => config::remove_api_key(path)?,
        None => false,
    };

    if loaded
        .api_key
        .is_some_and(|key| key.source == ConfigSource::Env)
    {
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

async fn status(env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let loaded = config::load(&env.paths, &env.vars)?;
    let service = Service::from_loaded(&loaded, &env.paths.cache_dir, output.rate_limit_notice())?;
    let user = service.current_user().await?;

    match output.format() {
        OutputFormat::Text => output.write_text_lines(&status_text_lines(&loaded, &user))?,
        OutputFormat::Json => output.write_json_data(&status_json(&loaded, &user))?,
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

    if let Some(url) = &loaded.space_url {
        lines.push(format!("スペース: {}", url.value));
    }

    let source = match loaded.api_key.as_ref().map(|key| key.source) {
        Some(ConfigSource::Env) => " (環境変数)",
        Some(ConfigSource::File) => " (設定ファイル)",
        None => "",
    };
    lines.push(format!("APIキー: 設定済み{source}"));
    lines.push(format!("ユーザー: {} ({})", user.name, user.display_id()));

    match &loaded.default_project {
        Some(project) => lines.push(format!("既定プロジェクト: {}", project.value)),
        None => lines.push("既定プロジェクト: 未設定".to_string()),
    }

    lines
}

fn status_json(loaded: &LoadedConfig, user: &User) -> StatusResult {
    StatusResult {
        space_url: loaded
            .space_url
            .as_ref()
            .map(|url| url.value.clone())
            .unwrap_or_default(),
        api_key_source: loaded.api_key.as_ref().map(|key| source_label(key.source)),
        user: user.into(),
        default_project: loaded
            .default_project
            .as_ref()
            .map(|project| project.value.clone()),
    }
}

fn source_label(source: ConfigSource) -> &'static str {
    match source {
        ConfigSource::Env => "env",
        ConfigSource::File => "file",
    }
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
}
