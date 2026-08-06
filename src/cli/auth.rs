use clap::{Args, Subcommand};

use super::CLI_HELP_TEMPLATE;
use serde::Serialize;

use crate::client::BacklogClient;
use crate::config::{self, Config, ConfigSource, LoadedConfig};
use crate::error::BalomaError;
use crate::models::User;
use crate::output::{Output, OutputFormat};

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
    let api_key = prompt_api_key(file_config.api_key.as_deref())?;

    let client = BacklogClient::new(&space_url, &api_key)?;
    let user = client.get_myself().await?;

    let to_save = Config {
        space_url: Some(space_url),
        api_key: Some(api_key),
        default_project: file_config.default_project,
    };

    let path = config::save(&to_save)?;
    output.note(format!("設定を保存しました: {}", path.display()));

    match output.format() {
        OutputFormat::Text => {
            output
                .write_text_lines(&[format!("認証しました: {} ({})", user.name, user.user_id)])?;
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

    // 未設定は「結果」ではなくエラーとして返す。成功したときだけ stdout に
    // データが出るという不変条件を全コマンドで揃えるため。
    if !loaded.is_credentials_configured() {
        return Err(BalomaError::config_missing());
    }

    let user = try_fetch_user(&loaded).await?;

    match output.format() {
        OutputFormat::Text => output.write_text_lines(&status_text_lines(&loaded, &user))?,
        OutputFormat::Json => output.write_json_data(&status_json(&loaded, &user))?,
    }

    Ok(())
}

async fn try_fetch_user(loaded: &LoadedConfig) -> Result<User, BalomaError> {
    let space_url = loaded.config.space_url.as_deref().unwrap();
    let api_key = loaded.config.api_key.as_deref().unwrap();
    let client = BacklogClient::new(space_url, api_key)?;
    client.get_myself().await
}

fn prompt_space_url(existing: Option<&str>) -> Result<String, BalomaError> {
    use std::io::{self, Write};

    let prompt = match existing {
        Some(url) => format!("スペース URL [{url}]: "),
        None => "スペース URL: ".to_string(),
    };

    print!("{prompt}");
    io::stdout()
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

fn prompt_api_key(existing: Option<&str>) -> Result<String, BalomaError> {
    let prompt = if existing.is_some() {
        "API キー (空入力で変更なし): "
    } else {
        "API キー: "
    };

    let input = rpassword::prompt_password(prompt)
        .map_err(|e| BalomaError::internal_error(format!("API キーの入力に失敗: {e}")))?;

    if input.is_empty() {
        existing
            .map(str::to_string)
            .ok_or_else(BalomaError::config_missing)
    } else {
        Ok(input)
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
    lines.push(format!("ユーザー: {} ({})", user.name, user.user_id));

    match &loaded.config.default_project {
        Some(project) => lines.push(format!("既定プロジェクト: {project}")),
        None => lines.push("既定プロジェクト: 未設定".to_string()),
    }

    lines
}

fn status_json(loaded: &LoadedConfig, user: &User) -> StatusResult {
    StatusResult {
        space_url: loaded.config.space_url.clone().unwrap_or_default(),
        api_key_source: loaded.api_key_source.map(source_label),
        user: user.into(),
        default_project: loaded.config.default_project.clone(),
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
    user_id: String,
    name: String,
}

impl From<&User> for UserSummary {
    fn from(user: &User) -> Self {
        Self {
            id: user.id,
            user_id: user.user_id.clone(),
            name: user.name.clone(),
        }
    }
}

impl From<User> for UserSummary {
    fn from(user: User) -> Self {
        Self {
            id: user.id,
            user_id: user.user_id,
            name: user.name,
        }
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
