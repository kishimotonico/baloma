mod api;
mod auth;
mod hint;
mod issue;
mod permission;
mod permission_edit;
mod stats;
mod written;

use clap::{Args, Parser, Subcommand};

use crate::config;
use crate::environment::Environment;
use crate::error::BalomaError;
use crate::output::{Output, OutputFormat};
use crate::service::Service;
use crate::space::SpaceHost;

/// clap の既定テンプレートは英語の見出しを含むため、見出しごと日本語で組み立てる。
/// 組み込みの `-h` / `-V` も無効化して日本語の説明で定義し直している。
const HELP_TEMPLATE: &str = "\
{about-with-newline}
使い方: {usage}

{all-args}";

#[derive(Parser)]
#[command(
    name = "baloma",
    about = "Backlog の課題を読み書きする CLI",
    version,
    disable_help_flag = true,
    disable_version_flag = true,
    disable_help_subcommand = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// JSON 形式で出力する(issue と api は常に JSON なので指定は不要)
    #[arg(long, global = true)]
    pub(crate) json: bool,

    /// JSON を jq の式で絞って出力する(auth・permission・stats でも JSON を絞る)
    #[arg(long, global = true, value_name = "式")]
    pub(crate) jq: Option<String>,

    /// 詳細な診断ログを stderr に出力する
    #[arg(long, global = true)]
    pub verbose: bool,

    /// ヘルプを表示する
    #[arg(short = 'h', long, global = true, action = clap::ArgAction::Help)]
    pub(crate) help: Option<bool>,

    /// バージョンを表示する
    #[arg(short = 'V', long, action = clap::ArgAction::Version)]
    pub(crate) version: Option<bool>,

    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// 認証の設定と確認
    Auth(auth::AuthArgs),
    /// 権限の確認と編集
    Permission(permission::PermissionArgs),
    /// 課題の読み書き
    Issue(Box<issue::IssueArgs>),
    /// 任意の API エンドポイントを直接叩く
    Api(api::ApiArgs),
    /// API リクエストログを集計する
    Stats(stats::StatsArgs),
}

impl Cli {
    /// `issue` と `api` は JSON だけを出す。ほかは `--json` で JSON にする
    pub fn output_format(&self) -> OutputFormat {
        match self.command {
            Command::Issue(_) | Command::Api(_) => OutputFormat::Json,
            _ => OutputFormat::from_json_flag(self.json || self.jq.is_some()),
        }
    }

    /// 出力先を組み立てる。`--jq` の式の誤りは、API を呼ぶ前にここで `usage_error` にする。
    pub fn output(&self) -> Result<Output, BalomaError> {
        let output = Output::new(self.output_format()).with_writes(self.writes());
        match &self.jq {
            Some(code) => output.with_jq(code),
            None => Ok(output),
        }
    }

    /// Backlog に書き込むコマンドか
    fn writes(&self) -> bool {
        use issue::{AttachCommand, CommentCommand, IssueCommand};

        match &self.command {
            Command::Issue(args) => match &args.command {
                IssueCommand::Create(_) | IssueCommand::Update(_) => true,
                IssueCommand::Comment(comment) => {
                    matches!(
                        comment.command,
                        CommentCommand::Add(_) | CommentCommand::Edit(_)
                    )
                }
                IssueCommand::Attach(attach) => matches!(attach.command, AttachCommand::Add(_)),
                _ => false,
            },
            Command::Api(args) => !matches!(args.method, api::HttpMethod::Get),
            _ => false,
        }
    }
}

/// 日本語の見出しとヘルプの書式を、サブコマンドを含むすべてのコマンドに付けた定義。
/// clap は書式や見出しを子へ伝播しないため、組み立て後にツリーをたどって付ける。
pub(crate) fn command() -> clap::Command {
    use clap::CommandFactory;

    localize(Cli::command())
}

fn localize(command: clap::Command) -> clap::Command {
    command
        .help_template(HELP_TEMPLATE)
        .subcommand_help_heading("サブコマンド")
        .mut_args(|arg| {
            if arg.get_help_heading().is_some() {
                arg
            } else if arg.is_positional() {
                arg.help_heading("引数")
            } else {
                arg.help_heading("オプション")
            }
        })
        .mut_subcommands(localize)
}

/// 引数を解釈し、ログに付けるコマンド名(`issue comment add` など)と組で返す。
pub fn parse_from<I, T>(args: I) -> Result<(Cli, String), clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    use clap::FromArgMatches;

    let matches = command().try_get_matches_from(args)?;
    let cli = Cli::from_arg_matches(&matches)?;
    Ok((cli, command_path(&matches)))
}

fn command_path(matches: &clap::ArgMatches) -> String {
    let mut names = Vec::new();
    let mut current = matches;
    while let Some((name, sub)) = current.subcommand() {
        names.push(name);
        current = sub;
    }
    names.join(" ")
}

pub async fn run(cli: Cli, env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let result = match cli.command {
        Command::Auth(args) => auth::run(args, env, output).await,
        Command::Permission(args) => permission::run(args, env, output).await,
        Command::Issue(args) => issue::run(*args, env, output).await,
        Command::Api(args) => api::run(args, env, output).await,
        Command::Stats(args) => stats::run(args, env, output),
    };
    result.map_err(hint::with_cli_hint)
}

/// `issue` の各コマンドが受ける `--space`。指定しなければプロジェクトキーから自動で決まる。
#[derive(Args)]
pub(crate) struct SpaceArg {
    /// 対象のスペース(ホスト名または URL。省略時はプロジェクトキーから自動で決める)
    #[arg(long = "space", value_name = SPACE_VALUE_NAME, value_parser = parse_space_host)]
    pub space: Option<SpaceHost>,
}

/// `--space` の値名。説明は「ホスト名または URL」で揃える。
const SPACE_VALUE_NAME: &str = "ホスト";

/// `--space` の value_parser。hint の内容も clap のエラーメッセージに含める。
fn parse_space_host(value: &str) -> Result<SpaceHost, String> {
    SpaceHost::parse_input(value).map_err(|err| match err.hint {
        Some(hint) => format!("{}({hint})", err.message),
        None => err.message,
    })
}

/// 設定を読み込んで Service を作る。
fn open_service(env: &Environment, output: &Output) -> Result<Service, BalomaError> {
    let settings = config::load(&env.paths, &env.vars)?;
    Service::open(
        &settings,
        env.paths.cache_dir.as_deref(),
        output.rate_limit_notice(),
    )
}

/// clap のパース失敗を `--json` のエラーエンベロープで返せるように変換する。
/// message は clap のレンダリング結果から `error: ` 接頭辞と Usage / help 以降を除いた要点、
/// hint は argv から辿れたサブコマンドの `--help` を案内する。`args` はプログラム名を除いた argv。
pub fn usage_error_from_clap<'a>(
    err: &clap::Error,
    args: impl IntoIterator<Item = &'a str>,
) -> crate::error::BalomaError {
    // StyledStr の Display は装飾を含まない
    let full_text = err.render().to_string();
    let message = clap_error_message(err, &full_text);
    let hint = clap_error_hint(args);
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

fn clap_error_hint<'a>(args: impl IntoIterator<Item = &'a str>) -> String {
    let path = subcommand_path(args);
    if path.is_empty() {
        "baloma --help で使い方を確認してください".to_string()
    } else {
        format!(
            "baloma {} --help で使い方を確認してください",
            path.join(" ")
        )
    }
}

/// argv をコマンドツリーと照らし合わせ、指定されたサブコマンドの並びを取り出す。
/// パースに失敗した引数列でも、サブコマンド名までは辿れる。
fn subcommand_path<'a>(args: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    use clap::CommandFactory;

    let mut command = Cli::command();
    let mut path = Vec::new();
    for arg in args {
        if arg == "--" {
            break;
        }
        if let Some(sub) = command.find_subcommand(arg).cloned() {
            path.push(sub.get_name().to_string());
            command = sub;
        }
    }
    path
}

/// 引数のパースに失敗したとき、エラーを JSON で出すかを argv から判定する。
/// `issue` と `api` は常に JSON、`auth`・`permission`・`stats` は `--json` があるとき。
/// サブコマンドが決まらないときは false。`--` 以降(位置引数扱い)は見ない。
pub fn json_error_requested<'a>(args: impl IntoIterator<Item = &'a str>) -> bool {
    let mut json_flag = false;
    let mut command = None;
    let mut skip_value = false;
    for arg in args {
        if arg == "--" {
            break;
        }
        if std::mem::take(&mut skip_value) {
            continue;
        }
        if arg == "--json" || arg == "--jq" || arg.starts_with("--jq=") {
            json_flag = true;
            skip_value = arg == "--jq";
        } else if command.is_none() && !arg.starts_with('-') {
            command = Some(arg);
        }
    }
    match command {
        Some("issue" | "api") => true,
        Some("auth" | "permission" | "stats") => json_flag,
        _ => false,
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

    fn usage_error_for(args: &[&str]) -> crate::error::BalomaError {
        match parse_from(args) {
            Ok(_) => panic!("expected a parse error for {args:?}"),
            Err(err) => usage_error_from_clap(&err, args[1..].iter().copied()),
        }
    }

    #[test]
    fn command_path_joins_subcommand_names() {
        let path = |args: &[&str]| parse_from(args).unwrap().1;
        assert_eq!(
            path(&["baloma", "issue", "comment", "list", "PROJ-1"]),
            "issue comment list"
        );
        assert_eq!(path(&["baloma", "--json", "auth", "status"]), "auth status");
        assert_eq!(path(&["baloma", "api", "/users"]), "api");
        assert_eq!(path(&["baloma", "stats"]), "stats");
    }

    #[test]
    fn usage_error_reports_unknown_flag_without_usage_footer() {
        let baloma_err = usage_error_for(&["baloma", "--nonexistent"]);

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
        let baloma_err = usage_error_for(&["baloma", "issue", "view"]);

        assert!(baloma_err.message.contains("ISSUE_KEY"));
        assert_eq!(
            baloma_err.hint.as_deref(),
            Some("baloma issue view --help で使い方を確認してください")
        );
    }

    #[test]
    fn usage_error_reports_subcommand_in_hint_for_invalid_value() {
        let baloma_err = usage_error_for(&["baloma", "--json", "issue", "view", "../x"]);

        assert!(baloma_err.message.contains("課題キーの書式が不正です"));
        assert_eq!(
            baloma_err.hint.as_deref(),
            Some("baloma issue view --help で使い方を確認してください")
        );
    }

    #[test]
    fn usage_error_for_missing_subcommand_keeps_about_and_usage_only() {
        let baloma_err = usage_error_for(&["baloma", "issue"]);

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
    fn usage_error_message_has_no_ansi_escapes_even_when_colored() {
        let args = ["baloma", "issue", "view", "--unknown"];
        let err = command()
            .color(clap::ColorChoice::Always)
            .try_get_matches_from(args)
            .unwrap_err();
        assert!(err.render().ansi().to_string().contains('\u{1b}'));

        let baloma_err = usage_error_from_clap(&err, args[1..].iter().copied());
        assert!(!baloma_err.message.contains('\u{1b}'));
        assert!(baloma_err.message.contains("--unknown"));
    }

    #[test]
    fn json_error_requested_follows_the_command_kind() {
        // issue と api は常に JSON
        assert!(json_error_requested(["issue", "list"]));
        assert!(json_error_requested(["issue", "view", "--", "--json"]));
        assert!(json_error_requested(["--verbose", "api", "--bogus"]));
        // テキストのコマンドは --json があるときだけ
        assert!(json_error_requested(["stats", "--json", "--bogus"]));
        assert!(json_error_requested([
            "--json", "auth", "status", "--bogus"
        ]));
        assert!(!json_error_requested(["stats", "--bogus"]));
        assert!(!json_error_requested(["stats", "--", "--json"]));
        // サブコマンドが決まらないときは clap 標準
        assert!(!json_error_requested(["isue", "list", "--json"]));
        assert!(!json_error_requested(["--json"]));
        assert!(!json_error_requested(["--json", "--bogus"]));
    }

    #[test]
    fn issue_and_api_always_output_json() {
        let format = |args: &[&str]| parse_from(args).unwrap().0.output_format();
        assert_eq!(
            format(&["baloma", "issue", "view", "PROJ-1"]),
            OutputFormat::Json
        );
        assert_eq!(format(&["baloma", "api", "/users"]), OutputFormat::Json);
        assert_eq!(format(&["baloma", "stats"]), OutputFormat::Text);
        assert_eq!(format(&["baloma", "stats", "--json"]), OutputFormat::Json);
        assert_eq!(
            format(&["baloma", "stats", "--jq", ".data"]),
            OutputFormat::Json
        );
        assert!(json_error_requested(["--jq", ".x", "stats", "--bogus"]));
    }
}
