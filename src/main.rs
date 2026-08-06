mod cli;
mod client;
mod config;
mod error;
mod models;
mod output;

use clap::Parser;

use crate::output::Output;

#[tokio::main]
async fn main() {
    let cli = cli::Cli::parse();
    let output = Output::new(cli.output_format());

    match cli::run(cli).await {
        Ok(exit_code) => std::process::exit(exit_code),
        Err(err) => {
            let _ = output.write_error(&err);
            std::process::exit(err.exit_code);
        }
    }
}
