use std::path::Path;

use super::attachment::{AttachmentNaming, DownloadedAttachment};
use super::{ATTACHMENT_READ, COMMENT_READ, ISSUE_READ, IssueKey, ProjectKey, Service};
use crate::error::BalomaError;
use crate::models::{Comment, Issue};

/// エクスポートする課題1件分の取得結果
#[derive(Debug, Clone)]
pub(crate) struct IssueSnapshot {
    pub issue: Issue,
    pub comments: Vec<Comment>,
    pub attachments: Vec<DownloadedAttachment>,
}

impl Service {
    /// エクスポートする課題のプロジェクトすべてについて、権限をまとめて検査する。
    /// 1つでも足りなければ、何も取得しないうちに失敗させるために使う。
    pub(crate) fn check_export_permissions(
        &self,
        issue_keys: &[IssueKey],
        with_attachments: bool,
    ) -> Result<(), BalomaError> {
        let mut required = vec![ISSUE_READ, COMMENT_READ];
        if with_attachments {
            required.push(ATTACHMENT_READ);
        }
        let mut project_keys: Vec<&ProjectKey> =
            issue_keys.iter().map(|key| key.project_key()).collect();
        project_keys.sort_unstable();
        project_keys.dedup();
        for project_key in project_keys {
            self.permissions().check_project(project_key, &required)?;
        }
        Ok(())
    }

    /// 課題とコメント全件を取得する。`attachments_dir` を渡すと、添付を
    /// `<添付ID>_<名前>` でそこに保存する(添付がなければディレクトリを作らない)。
    #[tracing::instrument(skip_all, fields(issue = %issue_key))]
    pub(crate) async fn fetch_for_export(
        &self,
        issue_key: &IssueKey,
        attachments_dir: Option<&Path>,
    ) -> Result<IssueSnapshot, BalomaError> {
        self.check_export_permissions(std::slice::from_ref(issue_key), attachments_dir.is_some())?;
        let issue = self.fetch_issue(issue_key).await?;
        let comments = self.fetch_all_comments(issue_key).await?;
        let attachments = match attachments_dir {
            Some(dir) => {
                let attachments = self.fetch_issue_attachments(issue_key).await?;
                self.download_issue_attachments(
                    issue_key,
                    dir,
                    &attachments,
                    AttachmentNaming::PrefixedWithId,
                )
                .await?
            }
            None => Vec::new(),
        };
        Ok(IssueSnapshot {
            issue,
            comments,
            attachments,
        })
    }
}
