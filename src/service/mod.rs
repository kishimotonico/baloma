mod api;
mod attachment;
mod comment;
mod export;
mod issue;
mod mention;
#[cfg(test)]
mod test_support;

use crate::client::{BacklogClient, RateLimitNotice};
use crate::config::{self, LoadedConfig, ResolvedConfig};
use crate::error::{BalomaError, ErrorKind};
pub use crate::issue_key::{ClearableIssueKey, IssueKey};
use crate::models::User;
use crate::permission::{Action, Permission, PermissionLayers, Resource};
pub use crate::project_key::ProjectKey;
use crate::resolver::Resolver;
use crate::secrets::ApiKey;

pub use api::{ApiRequestInput, ApiResponse};
pub use attachment::{
    AttachAddInput, AttachedFile, AttachmentDownloadInput, AttachmentListInput,
    DownloadedAttachment,
};
pub use comment::{CommentAddInput, CommentEditInput, CommentListInput};
pub use issue::{
    CustomFieldAssignment, IssueAttrs, IssueCreateInput, IssueListInput, IssueUpdateInput,
};

const PAGE_SIZE: u32 = 100;
const MAX_COUNT: u32 = 100;
const DEFAULT_COUNT: u32 = 20;

const ISSUE_NOT_FOUND_HINT: &str =
    "課題キーを確認するか、baloma issue list で一覧を確認してください";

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
            Some(ISSUE_NOT_FOUND_HINT.to_string()),
        )
    } else {
        err
    }
}

pub struct Service {
    client: BacklogClient,
    resolver: Resolver,
    resolved: ResolvedConfig,
}

impl Service {
    pub fn from_config(notice: RateLimitNotice) -> Result<Self, BalomaError> {
        let loaded = config::load()?;
        Self::from_loaded(&loaded, notice)
    }

    pub fn from_loaded(
        loaded: &LoadedConfig,
        notice: RateLimitNotice,
    ) -> Result<Self, BalomaError> {
        let resolved = loaded.resolve()?;
        let client = BacklogClient::new(&resolved.space_url, &resolved.api_key)?
            .with_rate_limit_notice(notice);
        let resolver = Resolver::new(client.clone(), &resolved.space_url, &resolved.api_key);

        Ok(Self {
            client,
            resolver,
            resolved,
        })
    }

    /// 設定ファイルを経ずに認証情報だけで作る(`auth login` の確認用)。
    pub fn with_credentials(
        space_url: String,
        api_key: ApiKey,
        notice: RateLimitNotice,
    ) -> Result<Self, BalomaError> {
        let resolved = ResolvedConfig {
            space_url,
            api_key,
            default_project: None,
            done_statuses: config::default_done_statuses(),
            permissions: PermissionLayers::default(),
        };
        let client = BacklogClient::new(&resolved.space_url, &resolved.api_key)?
            .with_rate_limit_notice(notice);
        let resolver = Resolver::new(client.clone(), &resolved.space_url, &resolved.api_key);

        Ok(Self {
            client,
            resolver,
            resolved,
        })
    }

    pub async fn current_user(&self) -> Result<User, BalomaError> {
        self.client.get_myself().await
    }

    /// 参加しているプロジェクトの一覧。権限の対象にならない(`permission edit` の選択肢用)。
    pub async fn list_projects(&self) -> Result<Vec<crate::models::Project>, BalomaError> {
        self.client.get_projects().await
    }

    pub fn space_url(&self) -> &str {
        &self.resolved.space_url
    }

    /// 実効権限の検査に使う。
    pub fn permissions(&self) -> &PermissionLayers {
        &self.resolved.permissions
    }

    /// `--project` (既に検証済みの `ProjectKey`)が指定されていればそれを使い、
    /// 省略時は設定の `default_project`(未検証の生文字列)をここで検証する。
    /// `--project` は CLI の value_parser で不正値を弾くため API を呼ばずに失敗するが、
    /// `default_project` は設定ファイル・環境変数由来なのでここで検証しないと、
    /// 数値のプロジェクト ID などで `[permissions]` の個別設定を迂回できてしまう。
    pub fn resolve_project_key(
        &self,
        project: Option<ProjectKey>,
    ) -> Result<ProjectKey, BalomaError> {
        match project {
            Some(key) => Ok(key),
            None => {
                let raw = self
                    .resolved
                    .default_project
                    .clone()
                    .ok_or_else(BalomaError::project_required)?;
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

fn clamp_count(count: u32) -> u32 {
    count.clamp(1, MAX_COUNT)
}

pub fn default_count() -> u32 {
    DEFAULT_COUNT
}
