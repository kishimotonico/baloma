use tracing::Instrument;

use baloma::cli;
use baloma::environment::Environment;
use baloma::logging;
use baloma::output::{Output, OutputFormat};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    // テストビルドでは dev 依存の httpmock が ring を有効にし、CryptoProvider が自動決定できなくなるため明示して登録する
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let env = Environment::from_process();
    let (cli, command) = match cli::parse_from(std::env::args_os()) {
        Ok(parsed) => parsed,
        Err(err) => return handle_parse_error(err, &env),
    };

    init_logging(cli.verbose, &env);

    let output = match cli.output() {
        Ok(output) => output,
        Err(err) => {
            logging::log_error(&err);
            let _ = Output::new(OutputFormat::Json).write_error(&err);
            return exit_code_from_i32(err.exit_code());
        }
    };

    async {
        logging::log_startup();
        match cli::run(cli, &env, &output).await {
            Ok(()) => std::process::ExitCode::SUCCESS,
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

fn init_logging(verbose: bool, env: &Environment) {
    logging::init(
        verbose,
        env.paths.log_dir.as_deref(),
        env.vars.get(logging::ENV_LOG),
    );
}

/// clap のパース失敗を扱う。ヘルプ・バージョン表示は従来どおり clap 自身に出力・終了させる。
/// それ以外は JSON を出すコマンドかどうかで、JSON のエラーか clap 標準の出力かを切り替える。
/// どちらの経路でもファイルログには記録する(コマンド名が分からないため `unknown` を使う)。
fn handle_parse_error(err: clap::Error, env: &Environment) -> std::process::ExitCode {
    use clap::error::ErrorKind as ClapErrorKind;

    if matches!(
        err.kind(),
        ClapErrorKind::DisplayHelp | ClapErrorKind::DisplayVersion
    ) {
        err.exit();
    }

    // 非 UTF-8 の引数でも panic しないよう args_os を使う(サブコマンド名や `--json` は ASCII なので読めない引数は無視してよい)
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let args = || raw_args.iter().filter_map(|arg| arg.to_str());

    init_logging(false, env);
    let baloma_err = cli::usage_error_from_clap(&err, args());
    {
        let _span = logging::invocation_span("unknown").entered();
        logging::log_error(&baloma_err);
    }

    if !cli::json_error_requested(args()) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_from_i32_keeps_values_above_127() {
        assert_eq!(exit_code_from_i32(130), std::process::ExitCode::from(130));
        assert_eq!(exit_code_from_i32(5), std::process::ExitCode::from(5));
        assert_eq!(exit_code_from_i32(-1), std::process::ExitCode::FAILURE);
    }
}
