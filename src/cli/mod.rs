mod api;
mod auth;
mod issue;
mod stats;

use clap::{Parser, Subcommand};

use crate::output::OutputFormat;

/// clap の既定テンプレートは英語の見出しを含むため、見出しごと日本語で組み立てる。
/// 組み込みの `-h` / `-V` も無効化して各コマンドで日本語の説明を定義している。
const HELP_TEMPLATE: &str = "\
{about-with-newline}
使い方: {usage}

{all-args}";

pub(crate) const CLI_HELP_TEMPLATE: &str = HELP_TEMPLATE;

#[derive(Parser)]
#[command(
    name = "baloma",
    about = "Backlog の課題を読み書きする CLI",
    version,
    help_template = HELP_TEMPLATE,
    subcommand_help_heading = "サブコマンド",
    next_help_heading = "オプション",
    disable_help_flag = true,
    disable_version_flag = true,
    disable_help_subcommand = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// 機械可読な JSON 形式で出力する(エージェントからの利用では常に指定を推奨)
    #[arg(long, global = true)]
    pub json: bool,

    /// 詳細な診断ログを stderr に出力する
    #[arg(long, global = true)]
    pub verbose: bool,

    /// ヘルプを表示する
    #[arg(short = 'h', long, global = true, action = clap::ArgAction::Help)]
    pub help: Option<bool>,

    /// バージョンを表示する
    #[arg(short = 'V', long, action = clap::ArgAction::Version)]
    pub version: Option<bool>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// 認証の設定と確認
    Auth(auth::AuthArgs),
    /// 課題の読み書き
    Issue(Box<issue::IssueArgs>),
    /// 任意の API エンドポイントを直接叩く
    Api(api::ApiArgs),
    /// API リクエストログを集計する
    Stats(stats::StatsArgs),
}

impl Cli {
    pub fn output_format(&self) -> OutputFormat {
        OutputFormat::from_json_flag(self.json)
    }
}

pub fn command_path(cli: &Cli) -> String {
    match &cli.command {
        Command::Auth(args) => {
            let subcommand = match args.command {
                auth::AuthCommand::Login => "login",
                auth::AuthCommand::Logout => "logout",
                auth::AuthCommand::Status => "status",
            };
            format!("auth {subcommand}")
        }
        Command::Issue(args) => issue::command_path(&args.command),
        Command::Api(_) => "api".to_string(),
        Command::Stats(_) => "stats".to_string(),
    }
}

pub async fn run(cli: Cli) -> Result<i32, crate::error::BalomaError> {
    let format = cli.output_format();
    match cli.command {
        Command::Auth(args) => auth::run(args, format).await,
        Command::Issue(args) => issue::run(*args, format).await,
        Command::Api(args) => api::run(args, format).await,
        Command::Stats(args) => stats::run(args, format).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_lists_issue_subcommand() {
        let names: Vec<_> = Cli::command()
            .get_subcommands()
            .map(|c| c.get_name().to_string())
            .collect();
        assert!(names.iter().any(|n| n == "issue"), "subcommands: {names:?}");
    }
}
