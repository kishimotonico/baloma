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

/// clap のパース失敗を `--json` のエラーエンベロープで返せるように変換する。
/// message は clap のレンダリング結果から `error: ` 接頭辞と Usage / help 以降を除いた要点、
/// hint は Usage 行から読み取れたサブコマンドがあればその `--help` を、なければ全体の `--help` を案内する。
pub fn usage_error_from_clap(err: &clap::Error) -> crate::error::BalomaError {
    let full_text = strip_ansi(&err.render().to_string());
    let message = clap_error_message(err, &full_text);
    let hint = clap_error_hint(&full_text);
    crate::error::BalomaError::usage_error(message, Some(hint))
}

fn clap_error_message(err: &clap::Error, full_text: &str) -> String {
    use clap::error::ErrorKind as ClapErrorKind;

    // サブコマンド省略時は `error: ` 接頭辞も Usage/For more information の定型句もなく、
    // 代わりに help 全文(about + 使い方 + サブコマンド一覧 + オプション一覧)がそのまま
    // メッセージになっている。要点(about と使い方)だけを残し、一覧は削る。
    let markers: &[&str] = if err.kind() == ClapErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    {
        &["\nサブコマンド:", "\nオプション:"]
    } else {
        &["\nUsage: ", "\nFor more information"]
    };

    let body = full_text.strip_prefix("error: ").unwrap_or(full_text);
    let end = markers
        .iter()
        .filter_map(|marker| body.find(marker))
        .min()
        .unwrap_or(body.len());
    body[..end].trim().to_string()
}

fn clap_error_hint(full_text: &str) -> String {
    match extract_subcommand_path(full_text) {
        Some(path) => format!("baloma {path} --help で使い方を確認してください"),
        None => "baloma --help で使い方を確認してください".to_string(),
    }
}

/// レンダリングされたエラー文中の `Usage: baloma ...` / `使い方: baloma ...` 行から、
/// オプションや値のプレースホルダーより前にあるサブコマンド名の並びを取り出す。
fn extract_subcommand_path(text: &str) -> Option<String> {
    let line = text
        .lines()
        .find(|l| l.starts_with("Usage: baloma") || l.starts_with("使い方: baloma"))?;
    let rest = line
        .strip_prefix("Usage: baloma")
        .or_else(|| line.strip_prefix("使い方: baloma"))?
        .trim_start();

    let path: Vec<&str> = rest
        .split_whitespace()
        .take_while(|token| !token.starts_with(['[', '<', '-']))
        .collect();

    if path.is_empty() {
        None
    } else {
        Some(path.join(" "))
    }
}

/// clap のエラー出力は端末でのみ色付けされるが、念のため ANSI エスケープを除去してから使う。
fn strip_ansi(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            result.push(c);
            continue;
        }
        if chars.as_str().starts_with('[') {
            chars.next();
            for c2 in chars.by_ref() {
                if ('@'..='~').contains(&c2) {
                    break;
                }
            }
        }
    }
    result
}

/// argv に `--json` が含まれるかを判定する。`--` 以降(位置引数扱い)は見ない。
pub fn json_flag_requested<'a>(args: impl IntoIterator<Item = &'a str>) -> bool {
    for arg in args {
        if arg == "--" {
            return false;
        }
        if arg == "--json" {
            return true;
        }
    }
    false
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

    fn parse_err(args: &[&str]) -> clap::Error {
        match Cli::try_parse_from(args) {
            Ok(_) => panic!("expected a parse error for {args:?}"),
            Err(err) => err,
        }
    }

    #[test]
    fn usage_error_reports_unknown_flag_without_usage_footer() {
        let err = parse_err(&["baloma", "--nonexistent"]);
        let baloma_err = usage_error_from_clap(&err);

        assert_eq!(baloma_err.code(), "usage_error");
        assert_eq!(baloma_err.exit_code(), 2);
        assert_eq!(
            baloma_err.message,
            "unexpected argument '--nonexistent' found"
        );
        assert_eq!(
            baloma_err.hint.as_deref(),
            Some("baloma --help で使い方を確認してください")
        );
    }

    #[test]
    fn usage_error_reports_subcommand_in_hint_for_missing_argument() {
        let err = parse_err(&["baloma", "issue", "view"]);
        let baloma_err = usage_error_from_clap(&err);

        assert!(baloma_err.message.contains("ISSUE_KEY"));
        assert_eq!(
            baloma_err.hint.as_deref(),
            Some("baloma issue view --help で使い方を確認してください")
        );
    }

    #[test]
    fn usage_error_for_missing_subcommand_keeps_about_and_usage_only() {
        let err = parse_err(&["baloma", "issue"]);
        let baloma_err = usage_error_from_clap(&err);

        assert_eq!(
            baloma_err.message,
            "課題の読み書き\n\n使い方: baloma issue [OPTIONS] <COMMAND>"
        );
        assert_eq!(
            baloma_err.hint.as_deref(),
            Some("baloma issue --help で使い方を確認してください")
        );
    }

    #[test]
    fn usage_error_message_has_no_ansi_escapes() {
        let err = parse_err(&["baloma", "issue", "view", "--unknown"]);
        let baloma_err = usage_error_from_clap(&err);

        assert!(!baloma_err.message.contains('\u{1b}'));
        assert!(baloma_err.message.contains("--unknown"));
    }

    #[test]
    fn json_flag_requested_ignores_tokens_after_double_dash() {
        assert!(json_flag_requested(["issue", "list", "--json"]));
        assert!(!json_flag_requested(["issue", "view", "--", "--json"]));
        assert!(!json_flag_requested(["issue", "list"]));
    }
}
