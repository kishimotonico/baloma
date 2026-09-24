use clap::Parser;
use tracing::Instrument;

use baloma::cli;
use baloma::logging;
use baloma::output::{Output, OutputFormat};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => return handle_parse_error(err),
    };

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

/// clap のパース失敗を扱う。ヘルプ・バージョン表示は従来どおり clap 自身に出力・終了させる。
/// それ以外は `--json` の有無で、JSON エラーエンベロープか従来どおりの clap 出力かを切り替える。
/// どちらの経路でもファイルログには記録する(コマンド名が分からないため `unknown` を使う)。
fn handle_parse_error(err: clap::Error) -> std::process::ExitCode {
    use clap::error::ErrorKind as ClapErrorKind;

    if matches!(
        err.kind(),
        ClapErrorKind::DisplayHelp | ClapErrorKind::DisplayVersion
    ) {
        err.exit();
    }

    logging::init(false);
    let baloma_err = cli::usage_error_from_clap(&err);
    {
        let _span = logging::invocation_span("unknown").entered();
        logging::log_error(&baloma_err);
    }

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if !cli::json_flag_requested(raw_args.iter().map(String::as_str)) {
        err.exit();
    }

    let output = Output::new(OutputFormat::Json);
    let _ = output.write_error(&baloma_err);
    exit_code_from_i32(baloma_err.exit_code())
}

fn exit_code_from_i32(code: i32) -> std::process::ExitCode {
    u8::try_from(code)
        .map(std::process::ExitCode::from)
        .unwrap_or(std::process::ExitCode::FAILURE)
}
