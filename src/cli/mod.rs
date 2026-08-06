mod auth;

use clap::{Parser, Subcommand};

use crate::output::OutputFormat;

#[derive(Parser)]
#[command(
    name = "baloma",
    about = "Backlog の課題を読み書きする CLI",
    version,
    arg_required_else_help = true
)]
pub struct Cli {
    /// 機械可読な JSON 形式で出力する
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// 認証の設定と確認
    Auth(auth::AuthArgs),
}

impl Cli {
    pub fn output_format(&self) -> OutputFormat {
        OutputFormat::from_json_flag(self.json)
    }
}

pub async fn run(cli: Cli) -> Result<i32, crate::error::BalomaError> {
    let format = cli.output_format();
    match cli.command {
        Command::Auth(args) => auth::run(args, format).await,
    }
}
