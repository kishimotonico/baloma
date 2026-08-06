use clap::{Args, Subcommand};

use super::CLI_HELP_TEMPLATE;

use crate::error::BalomaError;
use crate::models::{comment_item, issue_detail, issue_list_item};
use crate::output::{Output, OutputFormat};
use crate::service::{CommentListInput, IssueListInput, Service, default_count};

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

pub async fn run(args: IssueArgs, format: OutputFormat) -> Result<i32, BalomaError> {
    let output = Output::new(format);
    match args.command {
        IssueCommand::List(list_args) => list(list_args, &output).await.map(|_| 0),
        IssueCommand::View(view_args) => view(view_args, &output).await.map(|_| 0),
        IssueCommand::Comment(comment_args) => match comment_args.command {
            CommentCommand::List(list_args) => comment_list(list_args, &output).await.map(|_| 0),
        },
    }
}

async fn list(args: ListArgs, output: &Output) -> Result<(), BalomaError> {
    let service = Service::from_config().await?;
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
    let service = Service::from_config().await?;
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
    let service = Service::from_config().await?;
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
