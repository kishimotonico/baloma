use clap::{Args, Subcommand};

use crate::config;
use crate::environment::Environment;
use crate::error::BalomaError;
use crate::output::{Meta, Output, json, text};
use crate::secrets::ApiKey;
use crate::service::Service;

#[derive(Args)]
pub(crate) struct AuthArgs {
    #[command(subcommand)]
    pub command: AuthCommand,
}

#[derive(Subcommand)]
pub(crate) enum AuthCommand {
    /// 対話的にスペース URL と API キーを設定する
    Login,
    /// 保存された API キーを削除する
    Logout,
    /// 認証状態を確認する
    Status,
}

pub(super) async fn run(
    args: AuthArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    match args.command {
        AuthCommand::Login => login(env, output).await,
        AuthCommand::Logout => logout(env, output),
        AuthCommand::Status => status(env, output).await,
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
        env.paths.cache_dir.as_deref(),
        output.rate_limit_notice(),
    )?;
    let user = service.current_user().await?;

    config::save_login(&space_url, &api_key, path)?;
    output.note(format!("設定を保存しました: {}", path.display()));

    output.write(
        Meta::none(),
        || json::LoginJson::new(&space_url, &user),
        || {
            vec![format!(
                "認証しました: {} ({})",
                user.name,
                user.display_id()
            )]
        },
    )
}

fn logout(env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let removed = match &env.paths.config_file {
        Some(path) => config::remove_api_key(path)?,
        None => false,
    };

    if config::env_api_key(&env.vars).is_some() {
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

    output.write(
        Meta::none(),
        || json::LogoutJson::new(removed, message),
        || vec![message.to_string()],
    )
}

async fn status(env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let loaded = config::load(&env.paths, &env.vars)?;
    let service = Service::from_loaded(
        &loaded,
        env.paths.cache_dir.as_deref(),
        output.rate_limit_notice(),
    )?;
    let user = service.current_user().await?;

    output.write(
        Meta::none(),
        || json::AuthStatusJson::new(&loaded, &user),
        || text::auth_status_lines(&loaded, &user),
    )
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
            .ok_or_else(config::credentials_missing)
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
        existing.cloned().ok_or_else(config::credentials_missing)
    } else {
        Ok(ApiKey::new(input))
    }
}
