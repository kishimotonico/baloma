use std::io::{IsTerminal, Write};

use clap::{Args, Subcommand};
use futures::future::join_all;
use inquire::Select;

use super::permission_edit::map_inquire;
use crate::client::BacklogClient;
use crate::config;
use crate::environment::{EnvVars, Environment};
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
    /// スペースの API キーを対話的に登録する
    Login {
        /// スペースの URL(省略すると質問する)
        url: Option<String>,
        /// この場所(git のルート、git 管理外ならカレントディレクトリ)を使える場所に加える。どこでも使えるスペースは変えない
        #[arg(long)]
        here: bool,
    },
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
        AuthCommand::Login { url, here } => login(url, here, env, output).await,
        AuthCommand::Logout => logout(env, output),
        AuthCommand::Status => status(env, output).await,
    }
}

async fn login(
    url: Option<String>,
    here: bool,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let path = config::credentials_file(&env.paths)?;
    let registered = config::read_credentials_file(path)?;
    let here_place = if here {
        let cwd =
            env.paths.cwd.as_deref().ok_or_else(|| {
                BalomaError::config_invalid("カレントディレクトリを取得できません")
            })?;
        Some(config::login_place(cwd))
    } else {
        None
    };

    let host = match url {
        Some(url) => SpaceHost::parse_input(&url)?,
        None => prompt_space()?,
    };
    let api_key = prompt_api_key(registered.get(&host).map(|entry| &entry.api_key))?;
    let keeps_anywhere = registered
        .get(&host)
        .is_some_and(|entry| entry.usable_in.is_none());
    let place = here_place.filter(|_| !keeps_anywhere);

    // 保存する前に、入力された認証情報が実際に通るかを確かめる
    let user = BacklogClient::for_space(&host, &api_key)?
        .with_rate_limit_notice(output.rate_limit_notice())
        .get_myself()
        .await?;

    config::save_credential(path, &host, &api_key, place.as_deref())?;
    output.note(format!("認証情報を保存しました: {}", path.display()));
    if let Some(place) = &place {
        output.note(format!(
            "この場所で使えるようにしました: {}",
            place.display()
        ));
    }
    if here && keeps_anywhere {
        output.note("どこでも使えるスペースなので、使える場所は変えていません");
    }
    if let Some(note) = env_credential_note(&env.vars, FileChange::Saved) {
        output.note(note);
    }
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

    let change = if removed.is_some() {
        FileChange::Removed
    } else {
        FileChange::Unchanged
    };
    if let Some(note) = env_credential_note(&env.vars, change) {
        output.note(note);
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

/// login / logout が認証情報ファイルに加えた変更。
enum FileChange {
    Saved,
    Removed,
    Unchanged,
}

/// 環境変数の認証情報がそろっていると認証情報ファイルは使われないので、そのことを伝える注記。
fn env_credential_note(vars: &EnvVars, change: FileChange) -> Option<String> {
    if !config::env_credential(vars).is_ok_and(|credential| credential.is_some()) {
        return None;
    }
    let (url, key) = (config::ENV_SPACE_URL, config::ENV_API_KEY);
    Some(match change {
        FileChange::Saved => format!(
            "認証情報ファイルに保存しましたが、環境変数 {url} と {key} が設定されている間はそのスペースだけを使います"
        ),
        FileChange::Removed => format!(
            "認証情報ファイルの項目は削除しましたが、環境変数 {url} と {key} が設定されています"
        ),
        FileChange::Unchanged => format!(
            "環境変数 {url} と {key} が設定されています。環境変数の認証情報は auth logout では消えません"
        ),
    })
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
    let spaces = config::registered_spaces(&env.paths, &env.vars)?;
    if spaces.is_empty() {
        return Err(config::credentials_missing());
    }

    let notice = output.rate_limit_notice();
    let statuses = join_all(spaces.into_iter().map(|space| {
        let notice = notice.clone();
        async move {
            let credential = &space.credential;
            let user = match BacklogClient::for_space(&credential.host, &credential.api_key) {
                Ok(client) => client.with_rate_limit_notice(notice).get_myself().await,
                Err(error) => Err(error),
            };
            SpaceStatus {
                host: credential.host.clone(),
                source: credential.source,
                usable_in: space.usable_in,
                usable_here: space.usable_here,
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
    use std::io;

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

    // rpassword のプロンプト出力は Windows で文字化けするので自前で出す
    eprint!("{prompt}");
    std::io::stderr()
        .flush()
        .map_err(|e| BalomaError::internal_error(e.to_string()))?;
    let input = rpassword::read_password()
        .map_err(|e| BalomaError::internal_error(format!("API キーの入力に失敗: {e}")))?;

    resolve_api_key_input(&input, existing)
}

fn resolve_api_key_input(input: &str, existing: Option<&ApiKey>) -> Result<ApiKey, BalomaError> {
    let input = input.trim();
    if input.is_empty() {
        existing
            .cloned()
            .ok_or_else(|| BalomaError::invalid_request("API キーが空です", None))
    } else {
        Ok(ApiKey::new(input.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(map: &[(&str, &str)]) -> EnvVars {
        map.iter().copied().collect()
    }

    #[test]
    fn api_key_input_is_trimmed_and_blank_keeps_existing() {
        let existing = ApiKey::new("old".to_string());
        let key = resolve_api_key_input("  new-key\n", Some(&existing)).unwrap();
        assert_eq!(key.expose(), "new-key");
        let kept = resolve_api_key_input("   ", Some(&existing)).unwrap();
        assert_eq!(kept.expose(), "old");
        assert!(resolve_api_key_input("  ", None).is_err());
    }

    #[test]
    fn env_credential_note_on_save_when_env_pair_is_set() {
        let vars = env(&[
            (config::ENV_SPACE_URL, "https://acme.backlog.jp"),
            (config::ENV_API_KEY, "key"),
        ]);
        let note = env_credential_note(&vars, FileChange::Saved).unwrap();
        assert!(note.contains("保存しましたが"));
        assert!(note.contains(config::ENV_SPACE_URL));
        assert!(note.contains(config::ENV_API_KEY));
    }

    #[test]
    fn env_credential_note_is_none_without_the_pair() {
        for vars in [
            env(&[]),
            env(&[(config::ENV_SPACE_URL, "https://acme.backlog.jp")]),
            env(&[(config::ENV_API_KEY, "key")]),
        ] {
            assert!(env_credential_note(&vars, FileChange::Saved).is_none());
        }
    }
}
