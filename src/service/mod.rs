mod api;
mod attachment;
mod comment;
mod export;
mod issue;
mod mention;
#[cfg(test)]
mod test_support;

use std::fmt;
use std::future::Future;
use std::path::Path;
use std::str::FromStr;

use crate::client::{BacklogClient, RateLimitNotice};
use crate::config::{self, LoadedConfig, ResolvedConfig};
use crate::error::{BalomaError, ErrorKind, Reason};
use crate::input::InputParseError;
pub(crate) use crate::input::{Clearable, Date, Hours};
pub(crate) use crate::issue_key::IssueKey;
use crate::models::User;
use crate::permission::{Action, Permission, PermissionLayers, Resource};
pub(crate) use crate::project_key::ProjectKey;
use crate::resolver::Resolver;
use crate::secrets::ApiKey;

pub(crate) use api::{ApiRequestInput, ApiResponse};
pub(crate) use attachment::{
    AFTER_COMMENT_NOTE, AttachAddInput, AttachedFile, AttachmentDownloadInput, AttachmentListInput,
    AttachmentSelection, DownloadedAttachment,
};
pub(crate) use comment::{CommentAddInput, CommentEditInput, CommentListInput};
pub(crate) use issue::{
    CustomFieldAssignment, IssueCreateInput, IssueFields, IssueListInput, IssueUpdateInput,
    StatusFilter,
};

/// API が1回に返す件数の上限
const MAX_COUNT: u32 = 100;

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

/// 一覧で1回に取得する件数(1〜100。API の上限が 100)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Count(u32);

impl Count {
    pub(crate) const DEFAULT: Self = Self(20);

    pub(crate) fn get(self) -> u32 {
        self.0
    }
}

impl FromStr for Count {
    type Err = InputParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.parse::<u32>() {
            Ok(count) if (1..=MAX_COUNT).contains(&count) => Ok(Self(count)),
            _ => Err(InputParseError::new(
                format!("取得件数が不正です: {s}"),
                "1〜100 の整数で指定してください",
            )),
        }
    }
}

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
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

pub(crate) struct Service {
    client: BacklogClient,
    resolver: Resolver,
    resolved: ResolvedConfig,
}

impl Service {
    /// `cache_dir` は resolver キャッシュの置き場所。`None` ならファイルに保存しない。
    pub(crate) fn from_loaded(
        loaded: &LoadedConfig,
        cache_dir: Option<&Path>,
        notice: RateLimitNotice,
    ) -> Result<Self, BalomaError> {
        Self::new(loaded.resolve()?, cache_dir, notice)
    }

    /// 設定ファイルを経ずに認証情報だけで作る(`auth login` の確認用)。
    pub(crate) fn with_credentials(
        space_url: String,
        api_key: ApiKey,
        cache_dir: Option<&Path>,
        notice: RateLimitNotice,
    ) -> Result<Self, BalomaError> {
        let resolved = ResolvedConfig {
            space_url,
            api_key,
            default_project: None,
            done_statuses: config::default_done_statuses(),
            permissions: PermissionLayers::default(),
        };
        Self::new(resolved, cache_dir, notice)
    }

    fn new(
        resolved: ResolvedConfig,
        cache_dir: Option<&Path>,
        notice: RateLimitNotice,
    ) -> Result<Self, BalomaError> {
        let client = BacklogClient::new(&resolved.space_url, &resolved.api_key)?
            .with_rate_limit_notice(notice);
        let resolver = Resolver::new(
            client.clone(),
            cache_dir,
            &resolved.space_url,
            &resolved.api_key,
        );
        Ok(Self {
            client,
            resolver,
            resolved,
        })
    }

    pub(crate) async fn current_user(&self) -> Result<User, BalomaError> {
        self.client.get_myself().await
    }

    /// 参加しているプロジェクトの一覧。権限の対象にならない(`permission edit` の選択肢用)。
    pub(crate) async fn list_projects(&self) -> Result<Vec<crate::models::Project>, BalomaError> {
        self.client.get_projects().await
    }

    pub(crate) fn space_url(&self) -> &str {
        &self.resolved.space_url
    }

    /// 実効権限の検査に使う。
    pub(crate) fn permissions(&self) -> &PermissionLayers {
        &self.resolved.permissions
    }

    /// `--project` (既に検証済みの `ProjectKey`)が指定されていればそれを使い、
    /// 省略時は設定の `default_project`(未検証の生文字列)をここで検証する。
    /// `--project` は CLI の value_parser で不正値を弾くため API を呼ばずに失敗するが、
    /// `default_project` は設定ファイル・環境変数由来なのでここで検証しないと、
    /// 数値のプロジェクト ID などで `[permissions]` の個別設定を迂回できてしまう。
    pub(crate) fn resolve_project_key(
        &self,
        project: Option<ProjectKey>,
    ) -> Result<ProjectKey, BalomaError> {
        match project {
            Some(key) => Ok(key),
            None => {
                let raw = self.resolved.default_project.clone().ok_or_else(|| {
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
