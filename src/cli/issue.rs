use clap::{Args, Subcommand};

use super::CLI_HELP_TEMPLATE;

use crate::error::BalomaError;
use crate::export::ExportInput;
use crate::export::{default_export_dir, export_issues};
use crate::models::{comment_item, issue_detail, issue_list_item};
use crate::output::{Output, OutputFormat, attachment_download_json, export_json};
use crate::service::{
    AttachmentDownloadInput, AttachmentListInput, CommentListInput, IssueListInput, Service,
    default_count,
};

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    subcommand_help_heading = "サブコマンド",
    next_help_heading = "オプション"
)]
pub struct IssueArgs {
    #[command(subcommand)]
    pub command: IssueCommand,
}

#[derive(Subcommand)]
pub enum IssueCommand {
    /// 課題の一覧・検索(単一プロジェクト内)
    List(ListArgs),
    /// 課題の詳細表示
    View(ViewArgs),
    /// コメント操作
    Comment(CommentArgs),
    /// 添付ファイル操作
    Attach(AttachArgs),
    /// 課題の一括エクスポート
    Export(ExportArgs),
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション"
)]
pub struct ListArgs {
    /// プロジェクトキー(省略時は設定の default_project)
    #[arg(long)]
    pub project: Option<String>,

    /// 状態名(繰り返し指定可、OR 条件)
    #[arg(long)]
    pub status: Vec<String>,

    /// 担当者(`@me`、表示名、またはログイン ID)
    #[arg(long)]
    pub assignee: Vec<String>,

    /// 検索キーワード
    #[arg(long)]
    pub keyword: Option<String>,

    /// 取得件数(1〜100、既定 20)
    #[arg(long, default_value_t = default_count(), value_parser = clap::value_parser!(u32).range(1..=100))]
    pub count: u32,

    /// 自動ページングで全件取得(`--count` と併用不可)
    #[arg(long, conflicts_with = "count")]
    pub all: bool,
}

#[derive(Args)]
#[command(help_template = CLI_HELP_TEMPLATE, disable_help_flag = true)]
pub struct ViewArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: String,
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    subcommand_help_heading = "サブコマンド",
    next_help_heading = "オプション"
)]
pub struct CommentArgs {
    #[command(subcommand)]
    pub command: CommentCommand,
}

#[derive(Subcommand)]
pub enum CommentCommand {
    /// コメント一覧
    List(CommentListArgs),
}

#[derive(Args)]
#[command(help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true, next_help_heading = "オプション")]
pub struct CommentListArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: String,

    /// 取得件数(1〜100、既定 20)
    #[arg(long, default_value_t = default_count(), value_parser = clap::value_parser!(u32).range(1..=100))]
    pub count: u32,

    /// 全件取得(`--count` と併用不可)
    #[arg(long, conflicts_with = "count")]
    pub all: bool,
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    subcommand_help_heading = "サブコマンド",
    next_help_heading = "オプション"
)]
pub struct AttachArgs {
    #[command(subcommand)]
    pub command: AttachCommand,
}

#[derive(Subcommand)]
pub enum AttachCommand {
    /// 添付ファイル一覧
    List(AttachListArgs),
    /// 添付ファイルのダウンロード
    Download(AttachDownloadArgs),
}

#[derive(Args)]
#[command(help_template = CLI_HELP_TEMPLATE, disable_help_flag = true)]
pub struct AttachListArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: String,
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション",
    // 構造体への #[group] は全フィールドを巻き込み、必須の issue_key だけで
    // グループが満たされてしまうため、対象の引数だけで明示的に定義する
    group = clap::ArgGroup::new("selector").required(true).multiple(true)
)]
pub struct AttachDownloadArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: String,

    /// すべての添付ファイルをダウンロードする(`--id` / `--name` と併用不可)
    #[arg(long, group = "selector", conflicts_with_all = ["ids", "names"])]
    pub all: bool,

    /// 添付ファイル ID(繰り返し指定可)
    #[arg(long = "id", group = "selector")]
    pub ids: Vec<u64>,

    /// 添付ファイル名(繰り返し指定可、完全一致)
    #[arg(long = "name", group = "selector")]
    pub names: Vec<String>,

    /// 保存先ディレクトリ(既定はカレントディレクトリ)
    #[arg(short = 'o', default_value = ".")]
    pub output: std::path::PathBuf,
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション"
)]
pub struct ExportArgs {
    /// 課題キー(例: PROJ-123、複数指定可)
    #[arg(required = true)]
    pub issue_keys: Vec<String>,

    /// 出力先ディレクトリ(既定は ~/.cache/baloma/export/)
    #[arg(short = 'o')]
    pub output: Option<std::path::PathBuf>,

    /// 添付ファイルをダウンロードしない
    #[arg(long)]
    pub no_attachments: bool,

    /// 既定で省略されるコメント(本文のない操作履歴)も含める
    #[arg(long)]
    pub full: bool,
}

pub async fn run(args: IssueArgs, format: OutputFormat) -> Result<i32, BalomaError> {
    let output = Output::new(format);
    match args.command {
        IssueCommand::List(list_args) => list(list_args, &output).await.map(|_| 0),
        IssueCommand::View(view_args) => view(view_args, &output).await.map(|_| 0),
        IssueCommand::Comment(comment_args) => match comment_args.command {
            CommentCommand::List(list_args) => comment_list(list_args, &output).await.map(|_| 0),
        },
        IssueCommand::Attach(attach_args) => match attach_args.command {
            AttachCommand::List(list_args) => attach_list(list_args, &output).await.map(|_| 0),
            AttachCommand::Download(download_args) => {
                attach_download(download_args, &output).await.map(|_| 0)
            }
        },
        IssueCommand::Export(export_args) => issue_export(export_args, &output).await.map(|_| 0),
    }
}

async fn list(args: ListArgs, output: &Output) -> Result<(), BalomaError> {
    let service = Service::from_config()?;
    let result = service
        .list_issues(IssueListInput {
            project: args.project,
            statuses: args.status,
            assignees: args.assignee,
            keyword: args.keyword,
            count: args.count,
            all: args.all,
        })
        .await?;

    let meta = serde_json::json!({
        "count": result.count,
        "hasMore": result.has_more,
    });

    match output.format() {
        OutputFormat::Text => {
            output.write_issue_list_text(&result.issues)?;
            if result.has_more {
                output.note(format!(
                    "注記: {}件を表示しました。さらに課題があります。全件は --all を使ってください",
                    result.count
                ));
            }
        }
        OutputFormat::Json => {
            let space_url = service.space_url();
            let items: Vec<_> = result
                .issues
                .iter()
                .map(|issue| issue_list_item(issue, space_url))
                .collect();
            output.write_json_data_with_meta(&items, &meta)?;
        }
    }

    Ok(())
}

async fn view(args: ViewArgs, output: &Output) -> Result<(), BalomaError> {
    let service = Service::from_config()?;
    let issue = service.get_issue(&args.issue_key).await?;
    let space_url = service.space_url();

    match output.format() {
        OutputFormat::Text => output.write_issue_view_text(&issue, space_url)?,
        OutputFormat::Json => {
            let detail = issue_detail(&issue, space_url);
            output.write_json_data(&detail)?;
        }
    }

    Ok(())
}

async fn comment_list(args: CommentListArgs, output: &Output) -> Result<(), BalomaError> {
    let service = Service::from_config()?;
    let result = service
        .list_comments(CommentListInput {
            issue_key: args.issue_key,
            count: args.count,
            all: args.all,
        })
        .await?;

    let meta = serde_json::json!({
        "count": result.count,
        "hasMore": result.has_more,
    });

    match output.format() {
        OutputFormat::Text => {
            output.write_comment_list_text(&result.comments)?;
            if result.has_more {
                output.note(format!(
                    "注記: {}件を表示しました。さらにコメントがあります。全件は --all を使ってください",
                    result.count
                ));
            }
        }
        OutputFormat::Json => {
            let items: Vec<_> = result.comments.iter().map(comment_item).collect();
            output.write_json_data_with_meta(&items, &meta)?;
        }
    }

    Ok(())
}

async fn attach_list(args: AttachListArgs, output: &Output) -> Result<(), BalomaError> {
    let service = Service::from_config()?;
    let result = service
        .list_attachments(AttachmentListInput {
            issue_key: args.issue_key,
        })
        .await?;

    let meta = serde_json::json!({
        "count": result.count,
    });

    match output.format() {
        OutputFormat::Text => output.write_attachment_list_text(&result.attachments)?,
        OutputFormat::Json => {
            output.write_json_data_with_meta(&result.attachments, &meta)?;
        }
    }

    Ok(())
}

async fn issue_export(args: ExportArgs, output: &Output) -> Result<(), BalomaError> {
    let service = Service::from_config()?;
    let output_dir = args.output.unwrap_or_else(default_export_dir);

    let result = export_issues(
        &service,
        ExportInput {
            issue_keys: args.issue_keys,
            output_dir,
            no_attachments: args.no_attachments,
            full: args.full,
        },
    )
    .await?;

    let meta = serde_json::json!({
        "count": result.count,
    });

    match output.format() {
        OutputFormat::Text => {
            let lines: Vec<String> = result
                .exports
                .iter()
                .map(|exported| exported.dir.display().to_string())
                .collect();
            output.write_text_lines(&lines)?;
        }
        OutputFormat::Json => {
            let data = export_json(&result.exports);
            output.write_json_data_with_meta(&data, &meta)?;
        }
    }

    Ok(())
}

async fn attach_download(args: AttachDownloadArgs, output: &Output) -> Result<(), BalomaError> {
    let service = Service::from_config()?;
    let result = service
        .download_attachments(AttachmentDownloadInput {
            issue_key: args.issue_key,
            all: args.all,
            ids: args.ids,
            names: args.names,
            output_dir: args.output,
        })
        .await?;

    let meta = serde_json::json!({
        "count": result.count,
    });

    match output.format() {
        OutputFormat::Text => output.write_attachment_download_text(&result.files)?,
        OutputFormat::Json => {
            let data = attachment_download_json(&result.files);
            output.write_json_data_with_meta(&data, &meta)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use crate::cli::Cli;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(args)
    }

    #[test]
    fn attach_download_requires_selector() {
        let result = parse(&["baloma", "issue", "attach", "download", "PROJ-1"]);
        assert!(result.is_err(), "セレクタ未指定はエラーになるべき");
    }

    #[test]
    fn attach_download_accepts_id_and_name_together() {
        let result = parse(&[
            "baloma", "issue", "attach", "download", "PROJ-1", "--id", "1", "--name", "a.png",
        ]);
        assert!(result.is_ok(), "--id と --name は併用できるべき");
    }

    #[test]
    fn attach_download_rejects_all_with_id() {
        let result = parse(&[
            "baloma", "issue", "attach", "download", "PROJ-1", "--all", "--id", "1",
        ]);
        assert!(result.is_err(), "--all と --id は排他であるべき");
    }
}
