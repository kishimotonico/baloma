use clap::{Args, Subcommand};

use super::{CLI_HELP_TEMPLATE, open_service};

use crate::environment::Environment;
use crate::error::BalomaError;
use crate::export::{ExportInput, export_issues};
use crate::mention::Unresolved;
use crate::models::{
    comment_added_item, comment_edited_item, comment_item, issue_detail, issue_list_item,
};
use crate::output::{
    Output, OutputFormat, attach_added_json, attachment_download_json, export_json,
};
use crate::service::{
    AttachAddInput, AttachmentDownloadInput, AttachmentListInput, ClearableIssueKey,
    CommentAddInput, CommentEditInput, CommentListInput, CustomFieldAssignment, IssueAttrs,
    IssueCreateInput, IssueKey, IssueListInput, IssueUpdateInput, ProjectKey, default_count,
};

/// 状態・種別・優先度・担当者・カスタム属性など、名前で指定するオプション向けの案内
macro_rules! long_about_with_name_resolver_note {
    ($title:literal) => {
        concat!(
            $title,
            "\n\n名前で指定する項目は、誤った名前でも有効な候補をエラーに列挙します。",
            "選択肢を事前に調べず、まずそのまま指定して構いません。"
        )
    };
}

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
    /// 課題の一覧・検索(単一プロジェクト内)。既定では完了扱いの課題を除く
    #[command(long_about = long_about_with_name_resolver_note!(
        "課題の一覧・検索(単一プロジェクト内)。既定では完了扱いの課題を除く"
    ))]
    List(ListArgs),
    /// 課題の詳細表示
    View(ViewArgs),
    /// 課題の作成
    #[command(long_about = long_about_with_name_resolver_note!("課題の作成"))]
    Create(CreateArgs),
    /// 課題の更新
    #[command(long_about = long_about_with_name_resolver_note!("課題の更新"))]
    Update(UpdateArgs),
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
    pub project: Option<ProjectKey>,

    /// 状態名(繰り返し指定可、OR 条件)。指定時は完了扱いの既定フィルタは適用されない
    #[arg(long, conflicts_with = "include_done")]
    pub status: Vec<String>,

    /// 完了扱いの状態の課題も含める(既定では除外)
    #[arg(long, conflicts_with = "status")]
    pub include_done: bool,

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
    #[arg(help_heading = "引数")]
    pub issue_key: IssueKey,
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション"
)]
pub struct CreateArgs {
    /// プロジェクトキー(省略時は設定の default_project)
    #[arg(long)]
    pub project: Option<ProjectKey>,

    /// 種別名
    #[arg(long = "type")]
    pub issue_type: String,

    /// 件名
    #[arg(long)]
    pub summary: String,

    /// 本文
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,

    /// 本文ファイル
    #[arg(long, conflicts_with = "body")]
    pub body_file: Option<std::path::PathBuf>,

    /// 優先度名(省略時は「中」)
    #[arg(long)]
    pub priority: Option<String>,

    /// 担当者(`@me`、表示名、またはログイン ID)
    #[arg(long)]
    pub assignee: Option<String>,

    /// 親課題の課題キー(例: PROJ-100)。空文字でクリア
    #[arg(long)]
    pub parent: Option<ClearableIssueKey>,

    /// 開始日(`yyyy-MM-dd`)。空文字でクリア
    #[arg(long = "start-date")]
    pub start_date: Option<String>,

    /// 期限日(`yyyy-MM-dd`)。空文字でクリア
    #[arg(long = "due-date")]
    pub due_date: Option<String>,

    /// カスタム属性(`名前=値`、繰り返し指定可)
    #[arg(long = "field")]
    pub fields: Vec<String>,

    #[command(flatten)]
    pub attrs: AttrArgs,
    /// 添付ファイル(繰り返し指定可)
    #[arg(long)]
    pub attach: Vec<std::path::PathBuf>,

    /// お知らせするユーザー(`@me`、表示名、またはログイン ID。繰り返し指定可)
    #[arg(long)]
    pub notify: Vec<String>,

    /// 本文の @名前 をメンションに変換しない
    #[arg(long)]
    pub no_mention: bool,
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション"
)]
pub struct UpdateArgs {
    /// 課題キー(例: PROJ-123)
    #[arg(help_heading = "引数")]
    pub issue_key: IssueKey,

    /// 件名
    #[arg(long)]
    pub summary: Option<String>,

    /// 本文
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,

    /// 本文ファイル
    #[arg(long, conflicts_with = "body")]
    pub body_file: Option<std::path::PathBuf>,

    /// 種別名
    #[arg(long = "type")]
    pub issue_type: Option<String>,

    /// 状態名
    #[arg(long)]
    pub status: Option<String>,

    /// 優先度名
    #[arg(long)]
    pub priority: Option<String>,

    /// 担当者(`@me`、表示名、またはログイン ID)
    #[arg(long)]
    pub assignee: Option<String>,

    /// 完了理由名(空文字でクリア)
    #[arg(long)]
    pub resolution: Option<String>,

    /// 親課題の課題キー(例: PROJ-100)。空文字でクリア
    #[arg(long)]
    pub parent: Option<ClearableIssueKey>,

    /// 開始日(`yyyy-MM-dd`)。空文字でクリア
    #[arg(long = "start-date")]
    pub start_date: Option<String>,

    /// 期限日(`yyyy-MM-dd`)。空文字でクリア
    #[arg(long = "due-date")]
    pub due_date: Option<String>,

    /// カスタム属性(`名前=値`、繰り返し指定可)
    #[arg(long = "field")]
    pub fields: Vec<String>,

    #[command(flatten)]
    pub attrs: AttrArgs,
    /// 添付ファイル(繰り返し指定可)
    #[arg(long)]
    pub attach: Vec<std::path::PathBuf>,

    /// 更新と同時に投稿するコメント
    #[arg(long, conflicts_with = "comment_file")]
    pub comment: Option<String>,

    /// 更新と同時に投稿するコメントのファイル
    #[arg(long, conflicts_with = "comment")]
    pub comment_file: Option<std::path::PathBuf>,

    /// お知らせするユーザー(`@me`、表示名、またはログイン ID。繰り返し指定可)
    #[arg(long)]
    pub notify: Vec<String>,

    /// 本文とコメントの @名前 をメンションに変換しない
    #[arg(long)]
    pub no_mention: bool,
}

/// create と update で共通の属性オプション
#[derive(Args, Default)]
pub struct AttrArgs {
    /// カテゴリー名(繰り返し指定可)。空文字でクリア
    #[arg(long = "category")]
    pub categories: Vec<String>,

    /// マイルストーン名(繰り返し指定可)。空文字でクリア
    #[arg(long = "milestone")]
    pub milestones: Vec<String>,

    /// 発生バージョン名(繰り返し指定可)。空文字でクリア
    #[arg(long = "version")]
    pub versions: Vec<String>,

    /// 予定時間(小数可)。空文字でクリア
    #[arg(long = "estimated-hours")]
    pub estimated_hours: Option<String>,

    /// 実績時間(小数可)。空文字でクリア
    #[arg(long = "actual-hours")]
    pub actual_hours: Option<String>,
}

impl AttrArgs {
    fn is_empty(&self) -> bool {
        self.categories.is_empty()
            && self.milestones.is_empty()
            && self.versions.is_empty()
            && self.estimated_hours.is_none()
            && self.actual_hours.is_none()
    }
}

impl From<AttrArgs> for IssueAttrs {
    fn from(args: AttrArgs) -> Self {
        Self {
            categories: args.categories,
            milestones: args.milestones,
            versions: args.versions,
            estimated_hours: args.estimated_hours,
            actual_hours: args.actual_hours,
        }
    }
}

impl UpdateArgs {
    fn has_changes(&self) -> bool {
        self.summary.is_some()
            || self.body.is_some()
            || self.body_file.is_some()
            || self.issue_type.is_some()
            || self.status.is_some()
            || self.priority.is_some()
            || self.assignee.is_some()
            || self.resolution.is_some()
            || self.parent.is_some()
            || self.start_date.is_some()
            || self.due_date.is_some()
            || !self.fields.is_empty()
            || !self.attrs.is_empty()
            || !self.attach.is_empty()
            || self.comment.is_some()
            || self.comment_file.is_some()
    }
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
    /// コメント追加
    #[command(
        long_about = "コメント追加\n\n担当者や期限日などの変更も同時に行うときは issue update --comment を使ってください。"
    )]
    Add(CommentAddArgs),
    /// コメント編集
    Edit(CommentEditArgs),
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション"
)]
pub struct CommentAddArgs {
    /// 課題キー(例: PROJ-123)
    #[arg(help_heading = "引数")]
    pub issue_key: IssueKey,

    /// 本文
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,

    /// 本文ファイル
    #[arg(long, conflicts_with = "body")]
    pub body_file: Option<std::path::PathBuf>,

    /// 添付ファイル(繰り返し指定可)
    #[arg(long)]
    pub attach: Vec<std::path::PathBuf>,

    /// お知らせするユーザー(`@me`、表示名、またはログイン ID。繰り返し指定可)
    #[arg(long)]
    pub notify: Vec<String>,

    /// 本文の @名前 をメンションに変換しない
    #[arg(long)]
    pub no_mention: bool,
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション",
    group(
        clap::ArgGroup::new("edit_content")
            .required(true)
            .multiple(true)
            .args(["body", "body_file", "notify"])
    )
)]
pub struct CommentEditArgs {
    /// 課題キー(例: PROJ-123)
    #[arg(help_heading = "引数")]
    pub issue_key: IssueKey,

    /// コメント ID
    #[arg(help_heading = "引数")]
    pub comment_id: u64,

    /// 本文
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,

    /// 本文ファイル
    #[arg(long, conflicts_with = "body")]
    pub body_file: Option<std::path::PathBuf>,

    /// お知らせするユーザー(`@me`、表示名、またはログイン ID。繰り返し指定可)
    #[arg(long)]
    pub notify: Vec<String>,

    /// 本文の @名前 をメンションに変換しない
    #[arg(long)]
    pub no_mention: bool,
}

#[derive(Args)]
#[command(help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true, next_help_heading = "オプション")]
pub struct CommentListArgs {
    /// 課題キー(例: PROJ-123)
    #[arg(help_heading = "引数")]
    pub issue_key: IssueKey,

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
    /// 添付ファイルの追加
    Add(AttachAddArgs),
}

#[derive(Args)]
#[command(help_template = CLI_HELP_TEMPLATE, disable_help_flag = true)]
pub struct AttachAddArgs {
    /// 課題キー(例: PROJ-123)
    #[arg(help_heading = "引数")]
    pub issue_key: IssueKey,

    /// 添付するファイル(1つ以上)
    #[arg(required = true, help_heading = "引数")]
    pub files: Vec<std::path::PathBuf>,
}

#[derive(Args)]
#[command(help_template = CLI_HELP_TEMPLATE, disable_help_flag = true)]
pub struct AttachListArgs {
    /// 課題キー(例: PROJ-123)
    #[arg(help_heading = "引数")]
    pub issue_key: IssueKey,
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
    #[arg(help_heading = "引数")]
    pub issue_key: IssueKey,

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
    #[arg(required = true, help_heading = "引数")]
    pub issue_keys: Vec<IssueKey>,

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

pub(crate) fn command_path(command: &IssueCommand) -> String {
    match command {
        IssueCommand::List(_) => "issue list".to_string(),
        IssueCommand::View(_) => "issue view".to_string(),
        IssueCommand::Create(_) => "issue create".to_string(),
        IssueCommand::Update(_) => "issue update".to_string(),
        IssueCommand::Export(_) => "issue export".to_string(),
        IssueCommand::Comment(args) => {
            let subcommand = match args.command {
                CommentCommand::List(_) => "list",
                CommentCommand::Add(_) => "add",
                CommentCommand::Edit(_) => "edit",
            };
            format!("issue comment {subcommand}")
        }
        IssueCommand::Attach(args) => {
            let subcommand = match args.command {
                AttachCommand::List(_) => "list",
                AttachCommand::Download(_) => "download",
                AttachCommand::Add(_) => "add",
            };
            format!("issue attach {subcommand}")
        }
    }
}

pub async fn run(
    args: IssueArgs,
    env: &Environment,
    format: OutputFormat,
) -> Result<i32, BalomaError> {
    let output = Output::new(format);
    match args.command {
        IssueCommand::List(list_args) => list(list_args, env, &output).await.map(|_| 0),
        IssueCommand::View(view_args) => view(view_args, env, &output).await.map(|_| 0),
        IssueCommand::Create(create_args) => {
            issue_create(create_args, env, &output).await.map(|_| 0)
        }
        IssueCommand::Update(update_args) => {
            issue_update(update_args, env, &output).await.map(|_| 0)
        }
        IssueCommand::Comment(comment_args) => match comment_args.command {
            CommentCommand::List(list_args) => {
                comment_list(list_args, env, &output).await.map(|_| 0)
            }
            CommentCommand::Add(add_args) => comment_add(add_args, env, &output).await.map(|_| 0),
            CommentCommand::Edit(edit_args) => {
                comment_edit(edit_args, env, &output).await.map(|_| 0)
            }
        },
        IssueCommand::Attach(attach_args) => match attach_args.command {
            AttachCommand::List(list_args) => attach_list(list_args, env, &output).await.map(|_| 0),
            AttachCommand::Download(download_args) => attach_download(download_args, env, &output)
                .await
                .map(|_| 0),
            AttachCommand::Add(add_args) => attach_add(add_args, env, &output).await.map(|_| 0),
        },
        IssueCommand::Export(export_args) => {
            issue_export(export_args, env, &output).await.map(|_| 0)
        }
    }
}

async fn resolve_body_content(
    body: Option<String>,
    body_file: Option<std::path::PathBuf>,
) -> Result<Option<String>, BalomaError> {
    match (body, body_file) {
        (Some(content), None) => Ok(Some(content)),
        (None, Some(path)) => {
            let content = tokio::fs::read_to_string(&path)
                .await
                .map_err(|e| BalomaError::file_read_error(&path, &e))?;
            Ok(Some(content))
        }
        (None, None) => Ok(None),
        (Some(_), Some(_)) => unreachable!("clap の conflicts_with で排他される"),
    }
}

/// `--field` の繰り返し指定を属性名ごとにまとめる。属性名の初出順と
/// 各属性の値の出現順を保つ。
fn parse_custom_fields(fields: &[String]) -> Result<Vec<CustomFieldAssignment>, BalomaError> {
    let mut assignments: Vec<CustomFieldAssignment> = Vec::new();

    for field in fields {
        let (name, value) = field.split_once('=').ok_or_else(|| {
            BalomaError::invalid_request(
                "カスタム属性の書式が不正です",
                Some(r#"--field "名前=値" の形式で指定してください"#.to_string()),
            )
        })?;

        if let Some(assignment) = assignments.iter_mut().find(|a| a.name == name) {
            assignment.values.push(value.to_string());
        } else {
            assignments.push(CustomFieldAssignment {
                name: name.to_string(),
                values: vec![value.to_string()],
            });
        }
    }

    Ok(assignments)
}

async fn list(args: ListArgs, env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let service = open_service(env, output)?;
    let result = service
        .list_issues(IssueListInput {
            project: args.project,
            statuses: args.status,
            assignees: args.assignee,
            keyword: args.keyword,
            count: args.count,
            all: args.all,
            include_done: args.include_done,
        })
        .await?;

    let meta = serde_json::json!({
        "count": result.issues.len(),
        "hasMore": result.has_more,
    });

    match output.format() {
        OutputFormat::Text => {
            output.write_issue_list_text(&result.issues)?;
            if result.has_more {
                output.note(format!(
                    "注記: {}件を表示しました。さらに課題があります。全件は --all を使ってください",
                    result.issues.len()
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

async fn view(args: ViewArgs, env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let service = open_service(env, output)?;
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

async fn issue_create(
    args: CreateArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let service = open_service(env, output)?;
    let description = resolve_body_content(args.body, args.body_file).await?;
    let fields = parse_custom_fields(&args.fields)?;

    let result = service
        .create_issue(IssueCreateInput {
            project: args.project,
            issue_type: args.issue_type,
            summary: args.summary,
            description,
            priority: args.priority,
            assignee: args.assignee,
            parent: args.parent,
            start_date: args.start_date,
            due_date: args.due_date,
            fields,
            attrs: args.attrs.into(),
            attachment_paths: args.attach,
            notify: args.notify,
            no_mention: args.no_mention,
        })
        .await?;
    let issue = result.issue;

    let space_url = service.space_url();
    match output.format() {
        OutputFormat::Text => output.write_issue_key_text(&issue.issue_key)?,
        OutputFormat::Json => {
            let detail = issue_detail(&issue, space_url);
            output.write_json_data(&detail)?;
        }
    }
    report_unresolved_mentions(output, &result.unresolved_mentions, "issue update");

    Ok(())
}

async fn issue_update(
    args: UpdateArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    if !args.has_changes() {
        return Err(crate::service::no_changes_error());
    }

    let service = open_service(env, output)?;
    let description = resolve_body_content(args.body, args.body_file).await?;
    let comment = resolve_body_content(args.comment, args.comment_file).await?;
    let fields = parse_custom_fields(&args.fields)?;

    let result = service
        .update_issue(IssueUpdateInput {
            issue_key: args.issue_key,
            summary: args.summary,
            description,
            issue_type: args.issue_type,
            status: args.status,
            priority: args.priority,
            assignee: args.assignee,
            resolution: args.resolution,
            parent: args.parent,
            start_date: args.start_date,
            due_date: args.due_date,
            fields,
            attrs: args.attrs.into(),
            attachment_paths: args.attach,
            comment,
            notify: args.notify,
            no_mention: args.no_mention,
        })
        .await?;
    let issue = result.issue;

    let space_url = service.space_url();
    match output.format() {
        OutputFormat::Text => output.write_issue_key_text(&issue.issue_key)?,
        OutputFormat::Json => {
            let detail = issue_detail(&issue, space_url);
            output.write_json_data(&detail)?;
        }
    }
    report_unresolved_mentions(output, &result.unresolved_mentions, "issue update");
    report_unresolved_mentions(
        output,
        &result.comment_unresolved_mentions,
        "issue comment edit",
    );

    Ok(())
}

async fn comment_list(
    args: CommentListArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let service = open_service(env, output)?;
    let result = service
        .list_comments(CommentListInput {
            issue_key: args.issue_key,
            count: args.count,
            all: args.all,
        })
        .await?;

    let meta = serde_json::json!({
        "count": result.comments.len(),
        "hasMore": result.has_more,
    });

    match output.format() {
        OutputFormat::Text => {
            output.write_comment_list_text(&result.comments)?;
            if result.has_more {
                output.note(format!(
                    "注記: {}件を表示しました。さらにコメントがあります。全件は --all を使ってください",
                    result.comments.len()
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

async fn comment_add(
    args: CommentAddArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let content = resolve_body_content(args.body, args.body_file).await?;
    let content = content.ok_or_else(|| {
        BalomaError::invalid_request(
            "コメント本文が指定されていません",
            Some("--body または --body-file を指定してください".to_string()),
        )
    })?;

    let service = open_service(env, output)?;
    let result = service
        .add_comment(CommentAddInput {
            issue_key: args.issue_key,
            content,
            attachment_paths: args.attach,
            notify: args.notify,
            no_mention: args.no_mention,
        })
        .await?;

    let space_url = service.space_url();
    let item = comment_added_item(
        &result.comment,
        space_url,
        &result.issue_key.to_string(),
        attach_added_json(&result.attachments),
    );

    match output.format() {
        OutputFormat::Text => output.write_comment_added_text(&item.permalink)?,
        OutputFormat::Json => output.write_json_data(&item)?,
    }
    report_unresolved_mentions(output, &result.unresolved_mentions, "issue comment edit");

    Ok(())
}

async fn comment_edit(
    args: CommentEditArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let content = resolve_body_content(args.body, args.body_file).await?;

    let service = open_service(env, output)?;
    let result = service
        .edit_comment(CommentEditInput {
            issue_key: args.issue_key.clone(),
            comment_id: args.comment_id,
            content,
            notify: args.notify,
            no_mention: args.no_mention,
        })
        .await?;

    let item = comment_edited_item(
        &result.comment,
        service.space_url(),
        &args.issue_key.to_string(),
    );

    match output.format() {
        OutputFormat::Text => output.write_comment_added_text(&item.permalink)?,
        OutputFormat::Json => output.write_json_data(&item)?,
    }
    report_unresolved_mentions(output, &result.unresolved_mentions, "issue comment edit");

    Ok(())
}

/// 変換できなかった `@` を stderr に1件1行で出す。投稿・更新が成功したあとに呼ぶ
fn report_unresolved_mentions(output: &Output, unresolved: &[Unresolved], fix_command: &str) {
    if unresolved.is_empty() {
        return;
    }
    for item in unresolved {
        match item {
            Unresolved::NotFound { fragment } => output.note(format!(
                "警告: {fragment} に一致するメンバーがいないため、文字列のまま送りました"
            )),
            Unresolved::Ambiguous {
                fragment,
                candidates,
            } => output.note(format!(
                "警告: {fragment} は複数のメンバーに一致するため、文字列のまま送りました(候補: {})",
                candidates.join(", ")
            )),
        }
    }
    output.note(format!(
        "メンションを直すには {fix_command} を使ってください"
    ));
}

async fn attach_list(
    args: AttachListArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let service = open_service(env, output)?;
    let result = service
        .list_attachments(AttachmentListInput {
            issue_key: args.issue_key,
        })
        .await?;

    let meta = serde_json::json!({
        "count": result.attachments.len(),
    });

    match output.format() {
        OutputFormat::Text => output.write_attachment_list_text(&result.attachments)?,
        OutputFormat::Json => {
            output.write_json_data_with_meta(&result.attachments, &meta)?;
        }
    }

    Ok(())
}

async fn attach_add(
    args: AttachAddArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let service = open_service(env, output)?;
    let result = service
        .add_attachments(AttachAddInput {
            issue_key: args.issue_key,
            file_paths: args.files,
        })
        .await?;

    match output.format() {
        OutputFormat::Text => output.write_attach_added_text(&result.files)?,
        OutputFormat::Json => {
            let data = attach_added_json(&result.files);
            output.write_json_data(&data)?;
        }
    }

    Ok(())
}

async fn issue_export(
    args: ExportArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let service = open_service(env, output)?;
    let output_dir = args.output.unwrap_or_else(|| env.paths.export_dir());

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
        "count": result.exports.len(),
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

async fn attach_download(
    args: AttachDownloadArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let service = open_service(env, output)?;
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
        "count": result.files.len(),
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

    #[test]
    fn body_and_body_file_are_exclusive_on_create() {
        let result = parse(&[
            "baloma",
            "issue",
            "create",
            "--type",
            "タスク",
            "--summary",
            "件名",
            "--body",
            "a",
            "--body-file",
            "b.md",
        ]);
        assert!(result.is_err(), "--body と --body-file は排他であるべき");
    }

    #[test]
    fn body_and_body_file_are_exclusive_on_comment_add() {
        let result = parse(&[
            "baloma",
            "issue",
            "comment",
            "add",
            "PROJ-1",
            "--body",
            "a",
            "--body-file",
            "b.md",
        ]);
        assert!(result.is_err(), "--body と --body-file は排他であるべき");
    }

    #[test]
    fn comment_edit_parses_comment_id_body_and_repeated_notify() {
        let cli = parse(&[
            "baloma",
            "issue",
            "comment",
            "edit",
            "PROJ-1",
            "456",
            "--body",
            "本文",
            "--notify",
            "佐藤 太郎",
            "--notify",
            "@me",
        ])
        .unwrap();
        let crate::cli::Command::Issue(issue) = cli.command else {
            panic!("issue コマンドであるべき");
        };
        let super::IssueCommand::Comment(comment) = issue.command else {
            panic!("comment であるべき");
        };
        let super::CommentCommand::Edit(edit) = comment.command else {
            panic!("edit であるべき");
        };
        assert_eq!(edit.comment_id, 456);
        assert_eq!(edit.body.as_deref(), Some("本文"));
        assert_eq!(edit.notify, vec!["佐藤 太郎", "@me"]);
    }

    #[test]
    fn comment_edit_rejects_non_numeric_comment_id() {
        let result = parse(&["baloma", "issue", "comment", "edit", "PROJ-1", "abc"]);
        assert!(result.is_err());
    }

    #[test]
    fn body_and_body_file_are_exclusive_on_comment_edit() {
        let result = parse(&[
            "baloma",
            "issue",
            "comment",
            "edit",
            "PROJ-1",
            "456",
            "--body",
            "a",
            "--body-file",
            "b.md",
        ]);
        assert!(result.is_err(), "--body と --body-file は排他であるべき");
    }

    #[test]
    fn comment_edit_requires_body_body_file_or_notify() {
        let none = parse(&["baloma", "issue", "comment", "edit", "PROJ-1", "456"]);
        assert!(none.is_err());
        for extra in [
            ["--body", "a"],
            ["--body-file", "b.md"],
            ["--notify", "@me"],
        ] {
            let mut args = vec!["baloma", "issue", "comment", "edit", "PROJ-1", "456"];
            args.extend(extra);
            assert!(parse(&args).is_ok(), "{extra:?} だけで受理されるべき");
        }
    }

    #[test]
    fn comment_edit_has_no_attach_option() {
        let result = parse(&[
            "baloma", "issue", "comment", "edit", "PROJ-1", "456", "--attach", "a.png",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn include_done_conflicts_with_status() {
        let result = parse(&[
            "baloma",
            "issue",
            "list",
            "--include-done",
            "--status",
            "未対応",
        ]);
        assert!(
            result.is_err(),
            "--include-done と --status は排他であるべき"
        );
    }

    #[test]
    fn update_without_changes_is_rejected_at_runtime() {
        // clap では検出できないため、ハンドラで no_changes_specified を返す
        let args = super::UpdateArgs {
            issue_key: "PROJ-1".parse().unwrap(),
            summary: None,
            body: None,
            body_file: None,
            issue_type: None,
            status: None,
            priority: None,
            assignee: None,
            resolution: None,
            parent: None,
            start_date: None,
            due_date: None,
            fields: vec![],
            attrs: super::AttrArgs::default(),
            attach: vec![],
            comment: None,
            comment_file: None,
            notify: vec!["佐藤 太郎".to_string()],
            no_mention: false,
        };
        assert!(!args.has_changes());
    }

    #[test]
    fn update_attr_options_count_as_changes() {
        for opts in [
            ["--category", ""],
            ["--milestone", "v1"],
            ["--version", "v1"],
            ["--estimated-hours", "1.5"],
            ["--actual-hours", ""],
        ] {
            let mut argv = vec!["baloma", "issue", "update", "PROJ-1"];
            argv.extend(opts);
            let cli = parse(&argv).unwrap();
            let crate::cli::Command::Issue(issue) = cli.command else {
                panic!("issue であるべき");
            };
            let super::IssueCommand::Update(update) = issue.command else {
                panic!("update であるべき");
            };
            assert!(update.has_changes(), "{opts:?}");
        }
    }

    #[test]
    fn update_comment_conflicts_with_comment_file() {
        let result = parse(&[
            "baloma",
            "issue",
            "update",
            "PROJ-1",
            "--comment",
            "a",
            "--comment-file",
            "b.md",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn custom_fields_preserve_first_name_and_value_order() {
        let fields = vec![
            "環境=本番".to_string(),
            "メモ=一つ目".to_string(),
            "環境=ステージング".to_string(),
            "メモ=二つ目".to_string(),
        ];

        let parsed = super::parse_custom_fields(&fields).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "環境");
        assert_eq!(parsed[0].values, ["本番", "ステージング"]);
        assert_eq!(parsed[1].name, "メモ");
        assert_eq!(parsed[1].values, ["一つ目", "二つ目"]);
    }

    #[test]
    fn custom_field_without_equals_keeps_existing_error() {
        let err = super::parse_custom_fields(&["環境".to_string()]).unwrap_err();
        assert_eq!(err.message, "カスタム属性の書式が不正です");
        assert_eq!(
            err.hint.as_deref(),
            Some(r#"--field "名前=値" の形式で指定してください"#)
        );
    }
}
