use clap::{Args, Subcommand};

use super::permission_edit;
use crate::config;
use crate::environment::Environment;
use crate::error::BalomaError;
use crate::output::{Meta, Output, json, text};
use crate::permission_edit::TargetArg;
use crate::project_key::ProjectKey;
use crate::space::SpaceHost;

#[derive(Args)]
pub(crate) struct PermissionArgs {
    #[command(subcommand)]
    pub command: PermissionCommand,
}

#[derive(Subcommand)]
pub(crate) enum PermissionCommand {
    /// 読み込んだ設定ファイルと、対象ごとの権限を表示する
    Show(ShowArgs),
    /// 権限を対話で編集する(端末でのみ実行できる)
    Edit(EditArgs),
}

#[derive(Args)]
pub(crate) struct ShowArgs {
    /// 1つのスペースに絞る(ホスト名または URL)
    #[arg(long, value_name = super::SPACE_VALUE_NAME, value_parser = super::parse_space_host)]
    pub space: Option<SpaceHost>,
}

#[derive(Args)]
pub(crate) struct EditArgs {
    /// 編集する対象(default かプロジェクトキー。省略すると選ぶ)
    #[arg(value_name = "TARGET", value_parser = parse_target)]
    pub target: Option<TargetArg>,

    /// 編集するスペース(ホスト名または URL。認証していないスペースも指定できる)
    #[arg(long, value_name = super::SPACE_VALUE_NAME, value_parser = super::parse_space_host)]
    pub space: Option<SpaceHost>,

    /// グローバル設定を編集する(省略すると選ぶ)
    #[arg(long, conflicts_with = "local")]
    pub global: bool,

    /// ローカル設定(.baloma.toml)を編集する(省略すると選ぶ)
    #[arg(long)]
    pub local: bool,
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
        PermissionCommand::Show(args) => show(args, env, output),
        PermissionCommand::Edit(args) => permission_edit::run(args, env, output).await,
    }
}

fn show(args: ShowArgs, env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let settings = config::load(&env.paths, &env.vars)?;
    let layers = &settings.permissions;
    // 認証情報にあるスペースは、設定に現れなくても既定権限の表を出す
    let targets = match &args.space {
        Some(host) => layers.space_targets(host),
        None => layers.targets(settings.credentials.hosts()),
    };

    output.write_styled(
        Meta::none(),
        || json::PermissionShowJson::new(layers, &targets),
        || text::permission_show_lines(layers, &targets),
    )
}
