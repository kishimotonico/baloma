use clap::{Args, Subcommand};

use super::permission_edit;
use crate::config;
use crate::environment::Environment;
use crate::error::BalomaError;
use crate::output::{Meta, Output, json, text};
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
    pub target: Option<TargetArg>,

    /// グローバル設定を編集する(省略すると選ぶ)
    #[arg(long, conflicts_with = "local")]
    pub global: bool,

    /// ローカル設定(.baloma.toml)を編集する(省略すると選ぶ)
    #[arg(long)]
    pub local: bool,
}

/// コマンドラインで指定する編集対象。`default` は全体の既定権限を指す。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TargetArg {
    Default,
    Project(ProjectKey),
}

fn parse_target(value: &str) -> Result<TargetArg, String> {
    if value == "default" {
        return Ok(TargetArg::Default);
    }
    value
        .parse::<ProjectKey>()
        .map(TargetArg::Project)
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
    let settings = config::load(&env.paths, &env.vars)?;
    let layers = &settings.permissions;
    let known_hosts: Vec<_> = settings.credentials.hosts().collect();

    output.write_styled(
        Meta::none(),
        || json::PermissionShowJson::new(layers, known_hosts.iter().copied()),
        || text::permission_show_lines(layers, known_hosts.iter().copied()),
    )
}
