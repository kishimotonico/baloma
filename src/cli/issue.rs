use clap::{Args, Subcommand};

use super::written::{self, Written};
use super::{SpaceArg, open_service};

use crate::environment::{AppPaths, Environment};
use crate::error::BalomaError;
use crate::mention::Unresolved;
use crate::output::{Meta, Output, json};
use crate::service::{
    AttachAddInput, AttachmentDownloadInput, AttachmentListInput, AttachmentSelection, Clearable,
    CommentAddInput, CommentEditInput, CommentListInput, Count, CustomFieldAssignment, Date,
    DueFilter, ExportDestination, ExportInput, Hours, IssueCreateInput, IssueFields, IssueKey,
    IssueListInput, IssueUpdateInput, Limit, ProjectKey, StatusFilter, WriteProblems,
};
use crate::space::SpaceHost;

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
pub(crate) struct IssueArgs {
    #[command(subcommand)]
    pub command: IssueCommand,
}

#[derive(Subcommand)]
pub(crate) enum IssueCommand {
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
pub(crate) struct ListArgs {
    /// プロジェクトキー(省略時は設定の default_project)
    #[arg(long)]
    pub project: Option<ProjectKey>,

    /// 状態名(繰り返し指定可、OR 条件)。指定時は完了扱いの既定フィルタは適用されない
    #[arg(long, conflicts_with = "include_done")]
    pub status: Vec<String>,

    /// 完了扱いの状態の課題も含める(既定では除外)
    #[arg(long, conflicts_with = "status")]
    pub include_done: bool,

    /// 担当者(`@me`、表示名、ログイン ID、またはユーザー ID)
    #[arg(long)]
    pub assignee: Vec<String>,

    /// 検索キーワード
    #[arg(long)]
    pub keyword: Option<String>,

    /// 期限日が今日より前の課題だけにする(`--due-within` と併用不可)
    #[arg(long, conflicts_with = "due_within")]
    pub overdue: bool,

    /// 期限日が今日から指定日数後までの課題だけにする(期限切れを含む。0 なら今日まで)
    #[arg(long, value_name = "N", conflicts_with = "overdue")]
    pub due_within: Option<u32>,

    /// 親課題の課題キー(例: PROJ-100)。その直接の子課題だけにする。プロジェクトは親から決まる
    #[arg(long)]
    pub parent: Option<IssueKey>,

    /// 取得件数(1〜100、既定 20)
    #[arg(long, default_value_t = Count::DEFAULT)]
    pub count: Count,

    /// 自動ページングで全件取得(`--count` と併用不可)
    #[arg(long, conflicts_with = "count")]
    pub all: bool,

    #[command(flatten)]
    pub space: SpaceArg,
}

#[derive(Args)]
pub(crate) struct ViewArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: IssueKey,

    #[command(flatten)]
    pub space: SpaceArg,
}

#[derive(Args)]
pub(crate) struct CreateArgs {
    /// プロジェクトキー(省略時は設定の default_project)
    #[arg(long)]
    pub project: Option<ProjectKey>,

    /// 種別名
    #[arg(long = "type")]
    pub issue_type: String,

    /// 件名
    #[arg(long)]
    pub summary: String,

    /// 優先度名(省略時は「中」)
    #[arg(long)]
    pub priority: Option<String>,

    #[command(flatten)]
    pub fields: IssueFieldArgs,

    /// 本文の @名前 をメンションに変換しない
    #[arg(long)]
    pub no_mention: bool,

    #[command(flatten)]
    pub space: SpaceArg,
}

#[derive(Args)]
pub(crate) struct UpdateArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: IssueKey,

    /// 件名
    #[arg(long)]
    pub summary: Option<String>,

    /// 種別名
    #[arg(long = "type")]
    pub issue_type: Option<String>,

    /// 状態名
    #[arg(long)]
    pub status: Option<String>,

    /// 優先度名
    #[arg(long)]
    pub priority: Option<String>,

    /// 完了理由名(空文字でクリア)
    #[arg(long)]
    pub resolution: Option<Clearable<String>>,

    #[command(flatten)]
    pub fields: IssueFieldArgs,

    /// 更新と同時に投稿するコメント
    #[arg(long, conflicts_with = "comment_file")]
    pub comment: Option<String>,

    /// 更新と同時に投稿するコメントのファイル
    #[arg(long, conflicts_with = "comment")]
    pub comment_file: Option<std::path::PathBuf>,

    /// 本文とコメントの @名前 をメンションに変換しない
    #[arg(long)]
    pub no_mention: bool,

    #[command(flatten)]
    pub space: SpaceArg,
}

/// create と update で共通の属性オプション
#[derive(Args)]
pub(crate) struct IssueFieldArgs {
    /// 本文
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,

    /// 本文ファイル
    #[arg(long, conflicts_with = "body")]
    pub body_file: Option<std::path::PathBuf>,

    /// 担当者(`@me`、表示名、ログイン ID、またはユーザー ID)。空文字でクリア
    #[arg(long)]
    pub assignee: Option<Clearable<String>>,

    /// 親課題の課題キー(例: PROJ-100)。空文字でクリア
    #[arg(long)]
    pub parent: Option<Clearable<IssueKey>>,

    /// 開始日(`yyyy-MM-dd`)。空文字でクリア
    #[arg(long = "start-date")]
    pub start_date: Option<Clearable<Date>>,

    /// 期限日(`yyyy-MM-dd`)。空文字でクリア
    #[arg(long = "due-date")]
    pub due_date: Option<Clearable<Date>>,

    /// カスタム属性(`名前=値`、繰り返し指定可)
    #[arg(long = "field")]
    pub fields: Vec<String>,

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
    pub estimated_hours: Option<Clearable<Hours>>,

    /// 実績時間(小数可)。空文字でクリア
    #[arg(long = "actual-hours")]
    pub actual_hours: Option<Clearable<Hours>>,

    /// 添付ファイル(繰り返し指定可)
    #[arg(long)]
    pub attach: Vec<std::path::PathBuf>,

    /// お知らせするユーザー(`@me`、表示名、ログイン ID、またはユーザー ID。繰り返し指定可)
    #[arg(long)]
    pub notify: Vec<String>,
}

impl IssueFieldArgs {
    async fn into_fields(self, no_mention: bool) -> Result<IssueFields, BalomaError> {
        Ok(IssueFields {
            description: resolve_body_content(self.body, self.body_file).await?,
            assignee: self.assignee,
            parent: self.parent,
            start_date: self.start_date,
            due_date: self.due_date,
            custom_fields: parse_custom_fields(&self.fields)?,
            categories: list_update(self.categories, "カテゴリー")?,
            milestones: list_update(self.milestones, "マイルストーン")?,
            versions: list_update(self.versions, "発生バージョン")?,
            estimated_hours: self.estimated_hours,
            actual_hours: self.actual_hours,
            attachment_paths: self.attach,
            notify: self.notify,
            no_mention,
        })
    }
}

/// 名前の繰り返し指定を、空文字1つならクリア、それ以外は名前の一覧にする
fn list_update(
    names: Vec<String>,
    label: &str,
) -> Result<Option<Clearable<Vec<String>>>, BalomaError> {
    if names.is_empty() {
        return Ok(None);
    }
    if !names.iter().any(String::is_empty) {
        return Ok(Some(Clearable::Set(names)));
    }
    if names.len() > 1 {
        return Err(BalomaError::invalid_request(
            format!("{label}に空文字と名前は同時に指定できません"),
            Some("クリアするときは空文字だけを指定してください".to_string()),
        ));
    }
    Ok(Some(Clearable::Clear))
}

fn limit(count: Count, all: bool) -> Limit {
    if all { Limit::All } else { Limit::First(count) }
}

#[derive(Args)]
pub(crate) struct CommentArgs {
    #[command(subcommand)]
    pub command: CommentCommand,
}

#[derive(Subcommand)]
pub(crate) enum CommentCommand {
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
pub(crate) struct CommentAddArgs {
    /// 課題キー(例: PROJ-123)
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

    /// お知らせするユーザー(`@me`、表示名、ログイン ID、またはユーザー ID。繰り返し指定可)
    #[arg(long)]
    pub notify: Vec<String>,

    /// 本文の @名前 をメンションに変換しない
    #[arg(long)]
    pub no_mention: bool,

    #[command(flatten)]
    pub space: SpaceArg,
}

#[derive(Args)]
#[command(group(
    clap::ArgGroup::new("edit_content")
        .required(true)
        .multiple(true)
        .args(["body", "body_file", "notify"])
))]
pub(crate) struct CommentEditArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: IssueKey,

    /// コメント ID
    pub comment_id: u64,

    /// 本文
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,

    /// 本文ファイル
    #[arg(long, conflicts_with = "body")]
    pub body_file: Option<std::path::PathBuf>,

    /// お知らせするユーザー(`@me`、表示名、ログイン ID、またはユーザー ID。繰り返し指定可)
    #[arg(long)]
    pub notify: Vec<String>,

    /// 本文の @名前 をメンションに変換しない
    #[arg(long)]
    pub no_mention: bool,

    #[command(flatten)]
    pub space: SpaceArg,
}

#[derive(Args)]
pub(crate) struct CommentListArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: IssueKey,

    /// 取得件数(1〜100、既定 20)
    #[arg(long, default_value_t = Count::DEFAULT)]
    pub count: Count,

    /// 全件取得(`--count` と併用不可)
    #[arg(long, conflicts_with = "count")]
    pub all: bool,

    /// 既定で省略されるコメント(本文のない操作履歴)も含め、変更内容を付ける
    #[arg(long)]
    pub full: bool,

    #[command(flatten)]
    pub space: SpaceArg,
}

#[derive(Args)]
pub(crate) struct AttachArgs {
    #[command(subcommand)]
    pub command: AttachCommand,
}

#[derive(Subcommand)]
pub(crate) enum AttachCommand {
    /// 添付ファイル一覧
    List(AttachListArgs),
    /// 添付ファイルのダウンロード
    Download(AttachDownloadArgs),
    /// 添付ファイルの追加
    Add(AttachAddArgs),
}

#[derive(Args)]
pub(crate) struct AttachAddArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: IssueKey,

    /// 添付するファイル(1つ以上)
    #[arg(required = true)]
    pub files: Vec<std::path::PathBuf>,

    #[command(flatten)]
    pub space: SpaceArg,
}

#[derive(Args)]
pub(crate) struct AttachListArgs {
    /// 課題キー(例: PROJ-123)
    pub issue_key: IssueKey,

    #[command(flatten)]
    pub space: SpaceArg,
}

#[derive(Args)]
#[command(
    // 構造体への #[group] は全フィールドを巻き込み、必須の issue_key だけで
    // グループが満たされてしまうため、対象の引数だけで明示的に定義する
    group = clap::ArgGroup::new("selector").required(true).multiple(true)
)]
pub(crate) struct AttachDownloadArgs {
    /// 課題キー(例: PROJ-123)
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

    #[command(flatten)]
    pub space: SpaceArg,
}

#[derive(Args)]
pub(crate) struct ExportArgs {
    /// 課題キー(例: PROJ-123、複数指定可)
    #[arg(required = true)]
    pub issue_keys: Vec<IssueKey>,

    /// 出力先ディレクトリ。課題ごとに `<出力先>/<課題キー>/` を作る(既定は ~/.cache/baloma/export/<ホスト>/)
    #[arg(short = 'o')]
    pub output: Option<std::path::PathBuf>,

    /// 添付ファイルをダウンロードしない
    #[arg(long)]
    pub no_attachments: bool,

    /// 既定で省略されるコメント(本文のない操作履歴)も含め、変更内容を付ける
    #[arg(long)]
    pub full: bool,

    /// すべての課題の対象スペース(ホスト名または URL。省略時は課題キーごとに自動で決める)
    #[arg(long = "space", value_name = super::SPACE_VALUE_NAME, value_parser = super::parse_space_host)]
    pub space: Option<SpaceHost>,
}

pub(super) async fn run(
    args: IssueArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    match args.command {
        IssueCommand::List(args) => list(args, env, output).await,
        IssueCommand::View(args) => view(args, env, output).await,
        IssueCommand::Create(args) => issue_create(args, env, output).await,
        IssueCommand::Update(args) => issue_update(args, env, output).await,
        IssueCommand::Comment(comment) => match comment.command {
            CommentCommand::List(args) => comment_list(args, env, output).await,
            CommentCommand::Add(args) => comment_add(args, env, output).await,
            CommentCommand::Edit(args) => comment_edit(args, env, output).await,
        },
        IssueCommand::Attach(attach) => match attach.command {
            AttachCommand::List(args) => attach_list(args, env, output).await,
            AttachCommand::Download(args) => attach_download(args, env, output).await,
            AttachCommand::Add(args) => attach_add(args, env, output).await,
        },
        IssueCommand::Export(args) => issue_export(args, env, output).await,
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
    let status = if !args.status.is_empty() {
        StatusFilter::Names(args.status)
    } else if args.include_done {
        StatusFilter::Any
    } else {
        StatusFilter::NotDone
    };
    let due = match (args.overdue, args.due_within) {
        (true, _) => Some(DueFilter::Overdue),
        (false, Some(days)) => Some(DueFilter::Within(days)),
        (false, None) => None,
    };
    let services = open_service(env, output)?;
    let (project, service) = match &args.parent {
        Some(parent) => {
            let project = parent_project(args.project.as_ref(), parent)?;
            let service = services
                .for_project(&project, args.space.space.as_ref())
                .await?;
            (project, service)
        }
        None => {
            services
                .for_project_or_default(args.project, args.space.space.as_ref())
                .await?
        }
    };
    let result = service
        .list_issues(IssueListInput {
            project,
            status,
            assignees: args.assignee,
            keyword: args.keyword,
            due,
            parent: args.parent,
            today: jiff::Zoned::now().date(),
            limit: limit(args.count, args.all),
        })
        .await?;

    let space_url = service.space_url();
    output.write_json(
        Meta::page(result.issues.len(), result.has_more).in_space(Some(service.host())),
        result
            .issues
            .iter()
            .map(|issue| json::IssueSummaryJson::new(issue, space_url))
            .collect::<Vec<_>>(),
    )
}

/// `--parent` を指定した一覧の対象プロジェクト。親の課題キーが決める。
/// `--project` も指定されていて親のプロジェクトと違えばエラー
fn parent_project(
    project: Option<&ProjectKey>,
    parent: &IssueKey,
) -> Result<ProjectKey, BalomaError> {
    let parent_project = parent.project_key();
    match project {
        Some(project) if project != parent_project => Err(BalomaError::invalid_request(
            format!(
                "--project {project} が親課題 {parent} のプロジェクト {parent_project} と異なります"
            ),
            Some(format!(
                "子課題は親と同じプロジェクトにあります。--project を {parent_project} にするか、省略してください"
            )),
        )),
        _ => Ok(parent_project.clone()),
    }
}

async fn view(args: ViewArgs, env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let services = open_service(env, output)?;
    let service = services
        .for_issue(&args.issue_key, args.space.space.as_ref())
        .await?;
    let issue = service.get_issue(&args.issue_key).await?;
    let space_url = service.space_url();

    output.write_json(
        Meta::none().in_space(Some(service.host())),
        json::IssueJson::new(&issue, space_url),
    )
}

async fn issue_create(
    args: CreateArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let fields = args.fields.into_fields(args.no_mention).await?;
    let services = open_service(env, output)?;
    let (project, service) = services
        .for_project_or_default(args.project, args.space.space.as_ref())
        .await?;
    let input = IssueCreateInput {
        project: project.clone(),
        issue_type: args.issue_type,
        summary: args.summary,
        priority: args.priority,
        fields,
    };
    let result = service.create_issue(input).await.map_err(|err| {
        written::unparsed(
            err,
            Written::IssueCreated {
                project: &project,
                issue_key: None,
            },
        )
    })?;

    let finished = written::finish(
        output,
        Meta::none().in_space(Some(service.host())),
        json::IssueCreatedJson::new(&result, service.space_url()),
        &result.problems,
        Written::IssueCreated {
            project: &project,
            issue_key: Some(&result.issue.issue.issue_key),
        },
    );
    report_unresolved_mentions(output, &result.unresolved_mentions, "issue update");
    finished
}

async fn issue_update(
    args: UpdateArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let space = args.space;
    let input = IssueUpdateInput {
        issue_key: args.issue_key,
        summary: args.summary,
        issue_type: args.issue_type,
        status: args.status,
        priority: args.priority,
        resolution: args.resolution,
        comment: resolve_body_content(args.comment, args.comment_file).await?,
        fields: args.fields.into_fields(args.no_mention).await?,
    };
    let services = open_service(env, output)?;
    let service = services
        .for_issue(&input.issue_key, space.space.as_ref())
        .await?;
    let issue_key = input.issue_key.clone();
    let result = service
        .update_issue(input)
        .await
        .map_err(|err| written::unparsed(err, Written::IssueUpdated(&issue_key)))?;

    let finished = written::finish(
        output,
        Meta::none().in_space(Some(service.host())),
        json::IssueUpdatedJson::new(&result, service.space_url()),
        &result.problems,
        Written::IssueUpdated(&issue_key),
    );
    report_unresolved_mentions(output, &result.unresolved_mentions, "issue update");
    report_unresolved_mentions(
        output,
        &result.comment_unresolved_mentions,
        "issue comment edit",
    );
    finished
}

async fn comment_list(
    args: CommentListArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let services = open_service(env, output)?;
    let service = services
        .for_issue(&args.issue_key, args.space.space.as_ref())
        .await?;
    let issue_key = args.issue_key.clone();
    let result = service
        .list_comments(CommentListInput {
            issue_key: args.issue_key,
            limit: limit(args.count, args.all),
            full: args.full,
        })
        .await?;

    let space_url = service.space_url();
    output.write_json(
        Meta::page(result.comments.len(), result.has_more)
            .omitted(result.omitted)
            .in_space(Some(service.host())),
        result
            .comments
            .iter()
            .map(|comment| {
                let item = json::CommentJson::new(comment, space_url, &issue_key);
                if args.full {
                    item.with_change_log(comment)
                } else {
                    item
                }
            })
            .collect::<Vec<_>>(),
    )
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

    let services = open_service(env, output)?;
    let service = services
        .for_issue(&args.issue_key, args.space.space.as_ref())
        .await?;
    let result = service
        .add_comment(CommentAddInput {
            issue_key: args.issue_key.clone(),
            content,
            attachment_paths: args.attach,
            notify: args.notify,
            no_mention: args.no_mention,
        })
        .await
        .map_err(|err| written::unparsed(err, Written::CommentAdded(&args.issue_key)))?;

    let finished = written::finish(
        output,
        Meta::none().in_space(Some(service.host())),
        json::CommentWrittenJson::new(&result.comment, service.space_url(), &result.issue_key),
        &result.problems,
        Written::CommentAdded(&result.issue_key),
    );
    report_unresolved_mentions(output, &result.unresolved_mentions, "issue comment edit");
    finished
}

async fn comment_edit(
    args: CommentEditArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let content = resolve_body_content(args.body, args.body_file).await?;

    let services = open_service(env, output)?;
    let service = services
        .for_issue(&args.issue_key, args.space.space.as_ref())
        .await?;
    let result = service
        .edit_comment(CommentEditInput {
            issue_key: args.issue_key.clone(),
            comment_id: args.comment_id,
            content,
            notify: args.notify,
            no_mention: args.no_mention,
        })
        .await
        .map_err(|err| {
            written::unparsed(
                err,
                Written::CommentEdited {
                    issue_key: &args.issue_key,
                    comment_id: args.comment_id,
                },
            )
        })?;

    let finished = written::finish(
        output,
        Meta::none().in_space(Some(service.host())),
        json::CommentWrittenJson::new(&result.comment, service.space_url(), &args.issue_key),
        &result.problems,
        Written::CommentEdited {
            issue_key: &args.issue_key,
            comment_id: args.comment_id,
        },
    );
    report_unresolved_mentions(output, &result.unresolved_mentions, "issue comment edit");
    finished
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
    let services = open_service(env, output)?;
    let service = services
        .for_issue(&args.issue_key, args.space.space.as_ref())
        .await?;
    let result = service
        .list_attachments(AttachmentListInput {
            issue_key: args.issue_key,
        })
        .await?;

    output.write_json(
        Meta::count(result.attachments.len()).in_space(Some(service.host())),
        result
            .attachments
            .iter()
            .map(json::AttachmentJson::from)
            .collect::<Vec<_>>(),
    )
}

async fn attach_add(
    args: AttachAddArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let services = open_service(env, output)?;
    let service = services
        .for_issue(&args.issue_key, args.space.space.as_ref())
        .await?;
    let result = service
        .add_attachments(AttachAddInput {
            issue_key: args.issue_key.clone(),
            file_paths: args.files,
        })
        .await
        .map_err(|err| written::unparsed(err, Written::Attached(&args.issue_key)))?;

    let problems = WriteProblems {
        not_registered: result.not_registered,
        ..WriteProblems::default()
    };
    written::finish(
        output,
        Meta::count(result.files.len()).in_space(Some(service.host())),
        result
            .files
            .iter()
            .map(json::AttachedFileJson::from)
            .collect::<Vec<_>>(),
        &problems,
        Written::Attached(&args.issue_key),
    )
}

fn export_destination(
    output: Option<std::path::PathBuf>,
    paths: &AppPaths,
) -> Result<ExportDestination, BalomaError> {
    match (output, paths.export_dir()) {
        (Some(dir), _) => Ok(ExportDestination::Dir(dir)),
        (None, Some(base)) => Ok(ExportDestination::PerSpace(base)),
        (None, None) => Err(BalomaError::invalid_request(
            "エクスポートの既定の出力先を決められません",
            Some("-o で出力先のディレクトリを指定してください".to_string()),
        )),
    }
}

async fn issue_export(
    args: ExportArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let services = open_service(env, output)?;
    let destination = export_destination(args.output, &env.paths)?;

    let result = services
        .export_issues(ExportInput {
            issue_keys: args.issue_keys,
            space: args.space,
            destination,
            no_attachments: args.no_attachments,
            full: args.full,
        })
        .await?;

    // スペースが混ざるときは meta.space を出さず、各項目の space で見分ける
    let first = result.exports.first().map(|exported| &exported.space);
    let single_space = result
        .exports
        .iter()
        .all(|exported| Some(&exported.space) == first)
        .then_some(first)
        .flatten();
    output.write_json(
        Meta::count(result.exports.len()).in_space(single_space),
        result
            .exports
            .iter()
            .map(json::ExportJson::from)
            .collect::<Vec<_>>(),
    )
}

async fn attach_download(
    args: AttachDownloadArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let selection = if args.all {
        AttachmentSelection::All
    } else {
        AttachmentSelection::Pick {
            ids: args.ids,
            names: args.names,
        }
    };
    let services = open_service(env, output)?;
    let service = services
        .for_issue(&args.issue_key, args.space.space.as_ref())
        .await?;
    let result = service
        .download_attachments(AttachmentDownloadInput {
            issue_key: args.issue_key,
            selection,
            output_dir: args.output,
        })
        .await?;

    output.write_json(
        Meta::count(result.files.len()).in_space(Some(service.host())),
        result
            .files
            .iter()
            .map(json::DownloadedFileJson::from)
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{export_destination, parent_project};
    use crate::cli::Cli;
    use crate::environment::AppPaths;
    use crate::error::ErrorKind;
    use crate::service::ExportDestination;

    fn paths(cache_dir: Option<&str>) -> AppPaths {
        AppPaths {
            config_file: None,
            credentials_file: None,
            cache_dir: cache_dir.map(PathBuf::from),
            log_dir: None,
            home: None,
            cwd: None,
        }
    }

    #[test]
    fn export_dir_prefers_output_option() {
        let dir = export_destination(Some(PathBuf::from("out")), &paths(None)).unwrap();
        assert_eq!(dir, ExportDestination::Dir(PathBuf::from("out")));
    }

    #[test]
    fn export_dir_falls_back_to_per_space_dirs_in_cache_dir() {
        let dir = export_destination(None, &paths(Some("/cache"))).unwrap();
        assert_eq!(
            dir,
            ExportDestination::PerSpace(PathBuf::from("/cache/export"))
        );
    }

    #[test]
    fn export_without_any_dir_is_an_error_with_output_hint() {
        let err = export_destination(None, &paths(None)).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(err.hint.unwrap().contains("-o"));
    }

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        crate::cli::parse_from(args).map(|(cli, _)| cli)
    }

    #[test]
    fn parent_decides_the_project() {
        let parent = "PROJ-100".parse().unwrap();
        let project = parent_project(None, &parent).unwrap();
        assert_eq!(project.to_string(), "PROJ");

        let same = "proj".parse().unwrap();
        assert_eq!(
            parent_project(Some(&same), &parent).unwrap().to_string(),
            "PROJ"
        );
    }

    #[test]
    fn parent_project_mismatch_is_invalid_request() {
        let parent = "PROJ-100".parse().unwrap();
        let other = "OTHER".parse().unwrap();
        let err = parent_project(Some(&other), &parent).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(err.message.contains("OTHER"));
        assert!(err.message.contains("PROJ-100"));
        assert!(err.hint.unwrap().contains("--project"));
    }

    #[test]
    fn overdue_and_due_within_conflict_and_negative_days_are_rejected() {
        let list = |extra: &[&str]| {
            let mut args = vec!["baloma", "issue", "list"];
            args.extend_from_slice(extra);
            parse(&args)
        };
        assert!(list(&["--overdue"]).is_ok());
        assert!(list(&["--due-within", "0"]).is_ok());
        assert!(list(&["--overdue", "--due-within", "7"]).is_err());
        assert!(list(&["--due-within", "-1"]).is_err());
    }

    #[test]
    fn space_option_normalizes_urls_and_rejects_http() {
        let cli = parse(&[
            "baloma",
            "issue",
            "view",
            "PROJ-1",
            "--space",
            "https://Acme.backlog.jp/",
        ])
        .unwrap();
        let crate::cli::Command::Issue(args) = cli.command else {
            panic!("issue サブコマンドであるべき");
        };
        let super::IssueCommand::View(view) = args.command else {
            panic!("view サブコマンドであるべき");
        };
        assert_eq!(view.space.space.unwrap().as_str(), "acme.backlog.jp");

        let err = parse(&[
            "baloma",
            "issue",
            "view",
            "PROJ-1",
            "--space",
            "http://acme.backlog.jp",
        ])
        .err()
        .unwrap();
        assert!(err.to_string().contains("http:// は使えません"));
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

    fn update_args(opts: &[&str]) -> super::UpdateArgs {
        let mut argv = vec!["baloma", "issue", "update", "PROJ-1"];
        argv.extend(opts);
        let cli = parse(&argv).unwrap();
        let crate::cli::Command::Issue(issue) = cli.command else {
            panic!("issue であるべき");
        };
        let super::IssueCommand::Update(update) = issue.command else {
            panic!("update であるべき");
        };
        update
    }

    #[test]
    fn date_hours_and_count_formats_are_checked_by_clap() {
        for opts in [
            ["--due-date", "2026-9-30"],
            ["--start-date", "2026-02-30"],
            ["--estimated-hours", "abc"],
            ["--actual-hours", "inf"],
            ["--parent", "100"],
        ] {
            let mut argv = vec!["baloma", "issue", "update", "PROJ-1"];
            argv.extend(opts);
            assert!(parse(&argv).is_err(), "{opts:?}");
        }
        for count in ["0", "101", "x"] {
            assert!(parse(&["baloma", "issue", "list", "--count", count]).is_err());
        }
        assert!(
            parse(&[
                "baloma", "issue", "comment", "list", "PROJ-1", "--count", "100"
            ])
            .is_ok()
        );
    }

    #[test]
    fn empty_values_parse_as_clear() {
        let update = update_args(&[
            "--due-date",
            "",
            "--parent",
            "",
            "--estimated-hours",
            "",
            "--resolution",
            "",
        ]);
        assert_eq!(update.fields.due_date, Some(super::Clearable::Clear));
        assert_eq!(update.fields.parent, Some(super::Clearable::Clear));
        assert_eq!(update.fields.estimated_hours, Some(super::Clearable::Clear));
        assert_eq!(update.resolution, Some(super::Clearable::Clear));
    }

    #[tokio::test]
    async fn list_options_become_clear_or_names() {
        let fields = update_args(&["--category", "", "--milestone", "v1", "--milestone", "v2"])
            .fields
            .into_fields(false)
            .await
            .unwrap();
        assert_eq!(fields.categories, Some(super::Clearable::Clear));
        assert_eq!(
            fields.milestones,
            Some(super::Clearable::Set(vec![
                "v1".to_string(),
                "v2".to_string()
            ]))
        );
        assert_eq!(fields.versions, None);
    }

    #[tokio::test]
    async fn empty_mixed_with_names_is_rejected() {
        let err = update_args(&["--version", "", "--version", "v1.2"])
            .fields
            .into_fields(false)
            .await
            .unwrap_err();
        assert_eq!(
            err.message,
            "発生バージョンに空文字と名前は同時に指定できません"
        );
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
