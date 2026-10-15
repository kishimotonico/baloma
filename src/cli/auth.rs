use std::io::IsTerminal;

use clap::{Args, Subcommand};
use futures::future::join_all;
use inquire::Select;

use super::permission_edit::map_inquire;
use crate::client::BacklogClient;
use crate::config;
use crate::environment::Environment;
use crate::error::{BalomaError, ErrorKind};
use crate::output::{Meta, Output, SpaceStatus, json, text};
use crate::secrets::ApiKey;
use crate::space::SpaceHost;

#[derive(Args)]
pub(crate) struct AuthArgs {
    #[command(subcommand)]
    pub command: AuthCommand,
}

#[derive(Subcommand)]
pub(crate) enum AuthCommand {
    /// 対話的にスペース URL と API キーを登録する
    Login,
    /// 登録したスペースの認証情報を削除する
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
    let path = config::credentials_file(&env.paths)?;
    let registered = config::read_credentials_file(path)?;

    let host = prompt_space()?;
    let api_key = prompt_api_key(registered.get(&host))?;

    // 保存する前に、入力された認証情報が実際に通るかを確かめる
    let user = BacklogClient::for_space(&host, &api_key)?
        .with_rate_limit_notice(output.rate_limit_notice())
        .get_myself()
        .await?;

    config::save_credential(path, &host, &api_key)?;
    output.note(format!("認証情報を保存しました: {}", path.display()));
    output.note("権限を絞るには baloma permission edit を実行してください");

    output.write(
        Meta::none(),
        || json::LoginJson::new(&host, &user),
        || {
            vec![format!(
                "認証しました: {} ({}) @ {host}",
                user.name,
                user.display_id()
            )]
        },
    )
}

fn logout(env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let path = config::credentials_file(&env.paths)?;
    let hosts: Vec<SpaceHost> = config::read_credentials_file(path)?.into_keys().collect();

    let target = match hosts.as_slice() {
        [] => None,
        [only] => Some(only.clone()),
        _ => Some(choose_space(hosts)?),
    };
    let removed = match &target {
        Some(host) => config::remove_credential(path, host)?.then_some(host),
        None => None,
    };

    if config::env_credential(&env.vars).is_ok_and(|credential| credential.is_some()) {
        let (url, key) = (config::ENV_SPACE_URL, config::ENV_API_KEY);
        output.note(if removed.is_some() {
            format!("認証情報ファイルの項目は削除しましたが、環境変数 {url} と {key} が設定されています")
        } else {
            format!(
                "環境変数 {url} と {key} が設定されています。環境変数の認証情報は auth logout では消えません"
            )
        });
    }

    let message = match removed {
        Some(host) => format!("{host} の認証情報を削除しました"),
        None => "削除する認証情報はありません".to_string(),
    };
    output.write(
        Meta::none(),
        || json::LogoutJson::new(removed, &message),
        || vec![message.clone()],
    )
}

/// 複数のスペースから消すものを選ばせる。端末でなければ選べないのでエラーにする。
fn choose_space(hosts: Vec<SpaceHost>) -> Result<SpaceHost, BalomaError> {
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(BalomaError::new(
            ErrorKind::TerminalRequired,
            "登録したスペースが複数あるため、auth logout は端末から人間のユーザーが実行するコマンドです",
            Some("認証情報の削除は利用者に依頼してください".to_string()),
        ));
    }
    Select::new("削除するスペース", hosts)
        .without_filtering()
        .with_help_message("↑↓ 移動  Enter 選択  Esc 中止")
        .prompt()
        .map_err(map_inquire)
}

async fn status(env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let credentials = config::load_credentials(&env.paths, &env.vars)?;
    if credentials.spaces().is_empty() {
        return Err(config::credentials_missing());
    }

    let notice = output.rate_limit_notice();
    let statuses = join_all(credentials.spaces().iter().map(|space| {
        let notice = notice.clone();
        async move {
            let user = match BacklogClient::for_space(&space.host, &space.api_key) {
                Ok(client) => client.with_rate_limit_notice(notice).get_myself().await,
                Err(error) => Err(error),
            };
            SpaceStatus {
                host: space.host.clone(),
                source: space.source,
                user,
            }
        }
    }))
    .await;

    output.write(
        Meta::count(statuses.len()),
        || {
            statuses
                .iter()
                .map(json::AuthStatusJson::from)
                .collect::<Vec<_>>()
        },
        || text::auth_status_lines(&statuses),
    )?;

    // 失敗したスペースがあっても全スペースの結果を出したうえで、最初の失敗で終了する
    match statuses.into_iter().find_map(|status| {
        status.user.err().map(|mut error| {
            error.message = format!("{}: {}", status.host, error.message);
            error
        })
    }) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn prompt_space() -> Result<SpaceHost, BalomaError> {
    use std::io::{self, Write};

    eprint!("スペース URL: ");
    io::stderr()
        .flush()
        .map_err(|e| BalomaError::internal_error(e.to_string()))?;
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(|e| BalomaError::internal_error(e.to_string()))?;

    SpaceHost::parse_input(&input)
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
        existing
            .cloned()
            .ok_or_else(|| BalomaError::invalid_request("API キーが空です", None))
    } else {
        Ok(ApiKey::new(input))
    }
}
