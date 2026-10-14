mod api;
mod attachment;
mod comment;
mod export;
mod issue;
mod mention;
#[cfg(test)]
mod test_support;

use std::future::Future;
use std::path::Path;

use crate::client::{BacklogClient, RateLimitNotice};
use crate::config::{self, Settings};
use crate::error::{BalomaError, ErrorKind, Reason};
use crate::input::MAX_COUNT;
pub(crate) use crate::input::{Clearable, Count, Date, Hours};
pub(crate) use crate::issue_key::IssueKey;
use crate::permission::{Action, Permission, PermissionLayers, Resource};
pub(crate) use crate::project_key::ProjectKey;
use crate::resolver::Resolver;
use crate::secrets::ApiKey;
use crate::space::SpaceHost;

pub(crate) use api::{ApiRequestInput, ApiResponse};
pub(crate) use attachment::{
    AFTER_COMMENT_NOTE, AttachAddInput, AttachedFile, AttachmentDownloadInput, AttachmentListInput,
    AttachmentSelection, DownloadedAttachment,
};
pub(crate) use comment::{CommentAddInput, CommentEditInput, CommentListInput};
pub(crate) use export::{ExportInput, ExportedIssue};
pub(crate) use issue::{
    CustomFieldAssignment, IssueCreateInput, IssueFields, IssueListInput, IssueUpdateInput,
    StatusFilter,
};

/// 先頭 `count` 件を取得し、続きがあるかも調べる。`count + 1` 件を取得して判定し、
/// 上限まで取得したときは `probe` で続きを別に確かめる。
async fn fetch_first<T, FetchFut, ProbeFut>(
    count: u32,
    fetch: impl FnOnce(u32) -> FetchFut,
    probe: impl FnOnce(&[T]) -> ProbeFut,
) -> Result<(Vec<T>, bool), BalomaError>
where
    FetchFut: Future<Output = Result<Vec<T>, BalomaError>>,
    ProbeFut: Future<Output = Result<bool, BalomaError>>,
{
    let mut fetched = fetch(count.saturating_add(1).min(MAX_COUNT)).await?;
    let has_more = if count < MAX_COUNT {
        fetched.len() > count as usize
    } else if fetched.len() < MAX_COUNT as usize {
        false
    } else {
        probe(&fetched).await?
    };
    fetched.truncate(count as usize);
    Ok((fetched, has_more))
}

/// 一覧の取得範囲
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Limit {
    /// ページングを繰り返して全件
    All,
    /// 先頭から指定件数。続きの有無も調べる
    First(Count),
}

/// 各操作が要求する権限(docs/config.md「権限制御」の権限表に対応)。
const ISSUE_READ: Permission = Permission::new(Resource::Issue, Action::Read);
const ISSUE_WRITE: Permission = Permission::new(Resource::Issue, Action::Write);
const COMMENT_READ: Permission = Permission::new(Resource::Comment, Action::Read);
const COMMENT_WRITE: Permission = Permission::new(Resource::Comment, Action::Write);
const ATTACHMENT_READ: Permission = Permission::new(Resource::Attachment, Action::Read);
const ATTACHMENT_WRITE: Permission = Permission::new(Resource::Attachment, Action::Write);
const API_READ: Permission = Permission::new(Resource::Api, Action::Read);
const API_WRITE: Permission = Permission::new(Resource::Api, Action::Write);

/// client の汎用エラー(「対象が見つかりません」)を、課題キーの分かる
/// メッセージに差し替える。文脈を知っているのはこの層だけなので、ここで補う。
fn with_issue_context(err: BalomaError, issue_key: &IssueKey) -> BalomaError {
    if err.kind == ErrorKind::NotFound {
        err.with_message_and_hint(
            format!("課題が見つかりません: {issue_key}"),
            Some("課題キーを確認するか、課題の一覧で確認してください".to_string()),
        )
        .with_reason(Reason::IssueNotFound)
    } else {
        err
    }
}

/// 使えるスペース全体。対象スペースを決めて、1スペース分の [`SpaceService`] を返す。
pub(crate) struct Service {
    spaces: Vec<SpaceService>,
    default_project: Option<String>,
}

/// 1スペース分の操作。client・resolver・完了扱いの状態・権限はすべてこのスペースのもの。
pub(crate) struct SpaceService {
    host: SpaceHost,
    base_url: String,
    client: BacklogClient,
    resolver: Resolver,
    done_statuses: Vec<String>,
    permissions: PermissionLayers,
}

impl Service {
    /// 使えるスペースごとに `SpaceService` を作る。使えるスペースが1つもなければ `config_missing`。
    /// `cache_dir` は resolver キャッシュの置き場所で、`None` ならファイルに保存しない。
    pub(crate) fn open(
        settings: &Settings,
        cache_dir: Option<&Path>,
        notice: RateLimitNotice,
    ) -> Result<Self, BalomaError> {
        if settings.credentials.spaces().is_empty() {
            return Err(config::credentials_missing());
        }
        let spaces = settings
            .credentials
            .spaces()
            .iter()
            .map(|credential| {
                let client = BacklogClient::for_space(&credential.host, &credential.api_key)?
                    .with_rate_limit_notice(notice.clone());
                Ok(SpaceService::with_client(
                    credential.host.clone(),
                    client,
                    &credential.api_key,
                    settings.done_statuses(&credential.host),
                    settings.permissions.clone(),
                    cache_dir,
                ))
            })
            .collect::<Result<_, BalomaError>>()?;
        Ok(Self {
            spaces,
            default_project: settings.default_project().map(str::to_string),
        })
    }

    /// 対象スペース。指定があればそのスペース、なければ使えるスペースが1つのときそれ。
    pub(crate) fn space(
        &self,
        requested: Option<&SpaceHost>,
    ) -> Result<&SpaceService, BalomaError> {
        match (requested, self.spaces.as_slice()) {
            (Some(host), spaces) => spaces
                .iter()
                .find(|space| space.host == *host)
                .ok_or_else(|| space_not_found(host, spaces)),
            (None, [only]) => Ok(only),
            (None, spaces) => Err(space_required(spaces)),
        }
    }

    /// `--project` (既に検証済みの `ProjectKey`)が指定されていればそれを使い、
    /// 省略時は設定の `default_project`(未検証の生文字列)をここで検証する。
    /// `--project` は CLI の value_parser で不正値を弾くため API を呼ばずに失敗するが、
    /// `default_project` は設定ファイル・環境変数由来なのでここで検証しないと、
    /// 数値のプロジェクト ID などで権限の個別設定を迂回できてしまう。
    pub(crate) fn resolve_project_key(
        &self,
        project: Option<ProjectKey>,
    ) -> Result<ProjectKey, BalomaError> {
        match project {
            Some(key) => Ok(key),
            None => {
                let raw = self.default_project.clone().ok_or_else(|| {
                    BalomaError::new(
                        ErrorKind::ProjectRequired,
                        "プロジェクトが指定されていません",
                        Some(
                            "プロジェクトを指定するか、設定の default_project を設定してください"
                                .to_string(),
                        ),
                    )
                })?;
                ProjectKey::parse_relaxed(&raw).map_err(|_| {
                    BalomaError::config_invalid_with_hint(
                        format!("default_project の値が不正です: {raw}"),
                        "英字で始まり、英字・数字・_ からなるプロジェクトキーを指定してください",
                    )
                })
            }
        }
    }
}

impl SpaceService {
    fn with_client(
        host: SpaceHost,
        client: BacklogClient,
        api_key: &ApiKey,
        done_statuses: Vec<String>,
        permissions: PermissionLayers,
        cache_dir: Option<&Path>,
    ) -> Self {
        let resolver = Resolver::new(client.clone(), cache_dir, &host, api_key);
        Self {
            base_url: host.base_url(),
            host,
            client,
            resolver,
            done_statuses,
            permissions,
        }
    }

    /// 課題の URL の組み立てに使うスペースの URL。
    pub(crate) fn space_url(&self) -> &str {
        &self.base_url
    }

    /// 参加しているプロジェクトの一覧。権限の対象にならない(`permission edit` の選択肢用)。
    pub(crate) async fn list_projects(&self) -> Result<Vec<crate::models::Project>, BalomaError> {
        self.client.get_projects().await
    }

    /// このスペースのプロジェクト `project_key` で `required` の権限を満たすか確かめる。
    fn check_project(
        &self,
        project_key: &ProjectKey,
        required: &[Permission],
    ) -> Result<(), BalomaError> {
        self.permissions
            .check_project(&self.host, project_key, required)
    }

    /// このスペースで api の権限 `required` を満たすか確かめる。
    fn check_api(&self, required: Permission) -> Result<(), BalomaError> {
        self.permissions.check_api(&self.host, required)
    }
}

fn host_list(spaces: &[SpaceService]) -> String {
    spaces
        .iter()
        .map(|space| space.host.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn space_required(spaces: &[SpaceService]) -> BalomaError {
    BalomaError::new(
        ErrorKind::SpaceRequired,
        format!(
            "対象のスペースを決められません: 使えるスペースが複数あります ({})",
            host_list(spaces)
        ),
        Some("対象のスペースを指定してください".to_string()),
    )
}

fn space_not_found(host: &SpaceHost, spaces: &[SpaceService]) -> BalomaError {
    BalomaError::new(
        ErrorKind::SpaceNotFound,
        format!(
            "スペースが見つかりません: {host} (使えるスペース: {})",
            host_list(spaces)
        ),
        Some("認証情報を登録したスペースを指定してください".to_string()),
    )
}
