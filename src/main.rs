use clap::Parser;
use tracing::Instrument;

use baloma::cli;
use baloma::logging;
use baloma::output::Output;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = cli::Cli::parse();
    let verbose = cli.verbose;
    let command = cli::command_path(&cli);
    logging::init(verbose);

    let output = Output::new(cli.output_format());

    async {
        logging::log_startup();
        match cli::run(cli).await {
            Ok(exit_code) => exit_code_from_i32(exit_code),
            Err(err) => {
                if err.is_broken_pipe() {
                    std::process::ExitCode::SUCCESS
                } else {
                    logging::log_error(&err);
                    let _ = output.write_error(&err);
                    exit_code_from_i32(err.exit_code())
                }
            }
        }
    }
    .instrument(logging::invocation_span(&command))
    .await
}

fn exit_code_from_i32(code: i32) -> std::process::ExitCode {
    u8::try_from(code)
        .map(std::process::ExitCode::from)
        .unwrap_or(std::process::ExitCode::FAILURE)
}
