use std::collections::BTreeSet;

use clap::{Args, Subcommand};
use serde::Serialize;

use super::{CLI_HELP_TEMPLATE, permission_edit};
use crate::config;
use crate::environment::Environment;
use crate::error::BalomaError;
use crate::output::{Output, OutputFormat, format_permission_table_lines};
use crate::permission::{
    LayerPermissions, Permission, PermissionBreakdown, PermissionLayers, PermissionTarget,
};
use crate::project_key::ProjectKey;

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    subcommand_help_heading = "サブコマンド",
    next_help_heading = "オプション"
)]
pub struct PermissionArgs {
    #[command(subcommand)]
    pub command: PermissionCommand,
}

#[derive(Subcommand)]
pub enum PermissionCommand {
    /// 読み込んだ設定ファイルと、対象ごとの権限を表示する
    Show,
    /// 権限を対話で編集する(端末でのみ実行できる)
    Edit(EditArgs),
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション"
)]
pub struct EditArgs {
    /// 編集する対象(default かプロジェクトキー。省略すると選ぶ)
    #[arg(value_name = "TARGET", value_parser = parse_target, help_heading = "引数")]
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

pub fn command_path(command: &PermissionCommand) -> &'static str {
    match command {
        PermissionCommand::Show => "permission show",
        PermissionCommand::Edit(_) => "permission edit",
    }
}

pub async fn run(
    args: PermissionArgs,
    env: &Environment,
    format: OutputFormat,
) -> Result<i32, BalomaError> {
    let output = Output::new(format);
    match args.command {
        PermissionCommand::Show => show(env, &output).map(|_| 0),
        PermissionCommand::Edit(args) => permission_edit::run(args, env, &output).await,
    }
}

fn show(env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let layers = config::load(&env.paths, &env.vars)?.permission_layers();

    match output.format() {
        OutputFormat::Text => output.write_styled_lines(&show_text_lines(&layers)),
        OutputFormat::Json => output.write_json_data(&show_json(&layers)),
    }
}

fn show_text_lines(layers: &PermissionLayers) -> Vec<String> {
    let path_label = |path: Option<&std::path::Path>| {
        path.map_or("なし".to_string(), |path| path.display().to_string())
    };
    let mut lines = vec![
        format!(
            "グローバル設定: {}",
            path_label(layers.global_config_path())
        ),
        format!("ローカル設定: {}", path_label(layers.local_config_path())),
    ];

    for target in layers.targets() {
        lines.push(String::new());
        lines.push(target.to_string());
        lines.extend(format_permission_table_lines(
            &target,
            &layers.breakdown(&target),
        ));
    }
    lines
}

fn permission_strings(permissions: &BTreeSet<Permission>) -> Vec<String> {
    permissions.iter().map(Permission::to_string).collect()
}

fn show_json(layers: &PermissionLayers) -> ShowResult {
    let targets = layers
        .targets()
        .into_iter()
        .map(|target| {
            let breakdown = layers.breakdown(&target);
            TargetJson::new(&target, breakdown)
        })
        .collect();

    ShowResult {
        global_config_path: layers
            .global_config_path()
            .map(|path| path.display().to_string()),
        local_config_path: layers
            .local_config_path()
            .map(|path| path.display().to_string()),
        targets,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShowResult {
    global_config_path: Option<String>,
    local_config_path: Option<String>,
    targets: Vec<TargetJson>,
}

#[derive(Serialize)]
struct TargetJson {
    target: String,
    global: LayerJson,
    local: Option<LayerJson>,
    effective: Vec<String>,
}

impl TargetJson {
    fn new(target: &PermissionTarget, breakdown: PermissionBreakdown) -> Self {
        Self {
            target: target.to_string(),
            global: LayerJson::from(&breakdown.global),
            local: breakdown.local.as_ref().map(LayerJson::from),
            effective: permission_strings(&breakdown.effective),
        }
    }
}

#[derive(Serialize)]
struct LayerJson {
    permissions: Vec<String>,
    source: &'static str,
}

impl From<&LayerPermissions> for LayerJson {
    fn from(layer: &LayerPermissions) -> Self {
        Self {
            permissions: permission_strings(&layer.permissions),
            source: layer.source.as_str(),
        }
    }
}
