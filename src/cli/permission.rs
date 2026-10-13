use clap::{Args, Subcommand};

use super::permission_edit;
use crate::config;
use crate::environment::Environment;
use crate::error::BalomaError;
use crate::output::{Meta, Output, json, text};
use crate::permission::PermissionTarget;
use crate::project_key::ProjectKey;

#[derive(Args)]
pub(crate) struct PermissionArgs {
    #[command(subcommand)]
    pub command: PermissionCommand,
}

#[derive(Subcommand)]
pub(crate) enum PermissionCommand {
    /// 読み込んだ設定ファイルと、対象ごとの権限を表示する
    Show,
    /// 権限を対話で編集する(端末でのみ実行できる)
    Edit(EditArgs),
}

#[derive(Args)]
pub(crate) struct EditArgs {
    /// 編集する対象(default かプロジェクトキー。省略すると選ぶ)
    #[arg(value_name = "TARGET", value_parser = parse_target)]
    pub target: Option<PermissionTarget>,

    /// グローバル設定を編集する(省略すると選ぶ)
    #[arg(long, conflicts_with = "local")]
    pub global: bool,

    /// ローカル設定(.baloma.toml)を編集する(省略すると選ぶ)
    #[arg(long)]
    pub local: bool,
}

fn parse_target(value: &str) -> Result<PermissionTarget, String> {
    if value == "default" {
        return Ok(PermissionTarget::Default);
    }
    value
        .parse::<ProjectKey>()
        .map(PermissionTarget::Project)
        .map_err(|e| format!("{e}(default かプロジェクトキーを指定してください)"))
}

pub(super) async fn run(
    args: PermissionArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    match args.command {
        PermissionCommand::Show => show(env, output),
        PermissionCommand::Edit(args) => permission_edit::run(args, env, output).await,
    }
}

fn show(env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let layers = config::load(&env.paths, &env.vars)?.permissions;

    output.write_styled(
        Meta::none(),
        || json::PermissionShowJson::new(&layers),
        || text::permission_show_lines(&layers),
    )
}
