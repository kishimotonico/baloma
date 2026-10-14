use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use futures::future::try_join_all;
use jiff::tz::TimeZone;

use super::attachment::{AttachmentNaming, DownloadedAttachment};
use super::{ATTACHMENT_READ, COMMENT_READ, ISSUE_READ, IssueKey, ProjectKey, Service};
use crate::error::BalomaError;
use crate::export::{self, Staging};
use crate::models::{Comment, Issue};

#[derive(Debug, Clone)]
pub(crate) struct ExportInput {
    pub issue_keys: Vec<IssueKey>,
    pub output_dir: PathBuf,
    pub no_attachments: bool,
    pub full: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ExportedIssue {
    pub key: String,
    pub dir: PathBuf,
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ExportResult {
    pub exports: Vec<ExportedIssue>,
}

/// エクスポートする課題1件分の取得結果
struct IssueSnapshot {
    issue: Issue,
    comments: Vec<Comment>,
    attachments: Vec<DownloadedAttachment>,
}

impl Service {
    /// 課題ごとに `<出力先>/<課題キー>/` へ書き出す。全件取得できたときだけ出力先を置き換える。
    pub(crate) async fn export_issues(
        &self,
        input: ExportInput,
    ) -> Result<ExportResult, BalomaError> {
        // 同じ課題キーが重複指定されると、置換時に2回目の rename が失敗して
        // 「全件成功時のみ置換」の保証が崩れるため、先に取り除く
        let keys = dedupe_keys(&input.issue_keys);

        let (staging, exported) = self.prepare_export(&keys, &input).await.map_err(|err| {
            let key_strings: Vec<String> = keys.iter().map(ToString::to_string).collect();
            export::not_replaced(&key_strings, err)
        })?;

        let key_strings: Vec<String> = exported.iter().map(|e| e.key.clone()).collect();
        staging.replace(&key_strings).await?;

        let exports = exported
            .into_iter()
            .map(|mut exported| {
                exported.dir = input.output_dir.join(&exported.key);
                if let Ok(abs) = exported.dir.canonicalize() {
                    exported.dir = abs;
                }
                exported
            })
            .collect();
        Ok(ExportResult { exports })
    }

    /// 置換を始める前の段取り(権限検査、一時領域の作成、全件の取得)。
    /// 出力先は何も置き換わっていない。
    async fn prepare_export(
        &self,
        keys: &[IssueKey],
        input: &ExportInput,
    ) -> Result<(Staging, Vec<ExportedIssue>), BalomaError> {
        // 出力先を作るより前に検査する
        self.check_export_permissions(keys, !input.no_attachments)?;

        let staging = Staging::create(&input.output_dir).await?;
        let exported = try_join_all(
            keys.iter()
                .map(|issue_key| self.export_one_issue(issue_key, &staging, input)),
        )
        .await?;
        Ok((staging, exported))
    }

    fn check_export_permissions(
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

    async fn export_one_issue(
        &self,
        issue_key: &IssueKey,
        staging: &Staging,
        input: &ExportInput,
    ) -> Result<ExportedIssue, BalomaError> {
        let key = issue_key.to_string();
        let issue_dir = staging.issue_dir(&key);
        let attachments_dir = issue_dir.join("attachments");
        let snapshot = self
            .fetch_issue_snapshot(
                issue_key,
                (!input.no_attachments).then_some(attachments_dir.as_path()),
            )
            .await?;

        let mut id_to_rel_path: HashMap<u64, String> = HashMap::new();
        let mut files = vec!["issue.md".to_string()];
        for file in snapshot.attachments {
            let rel_path = format!("attachments/{}", file.name);
            id_to_rel_path.insert(file.id, rel_path.clone());
            files.push(rel_path);
        }
        files.sort();

        let issue_md = export::render_issue_md(
            &snapshot.issue,
            &snapshot.comments,
            self.space_url(),
            &id_to_rel_path,
            input.no_attachments,
            input.full,
            TimeZone::system(),
        )?;
        staging.write_issue_md(&key, &issue_md).await?;

        Ok(ExportedIssue {
            key,
            dir: issue_dir,
            files,
        })
    }

    /// 課題とコメント全件を取得する。`attachments_dir` を渡すと、添付を
    /// `<添付ID>_<名前>` でそこに保存する(添付がなければディレクトリを作らない)。
    #[tracing::instrument(skip_all, fields(issue = %issue_key))]
    async fn fetch_issue_snapshot(
        &self,
        issue_key: &IssueKey,
        attachments_dir: Option<&Path>,
    ) -> Result<IssueSnapshot, BalomaError> {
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

/// 課題キーの重複を取り除く(順序は維持)。プロジェクトキーは `IssueKey` が
/// 大文字に正規化済みなので、大文字小文字は意識しなくてよい。
fn dedupe_keys(keys: &[IssueKey]) -> Vec<IssueKey> {
    let mut seen = HashSet::new();
    keys.iter()
        .filter(|key| seen.insert((*key).clone()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_keys_ignores_case_and_keeps_order() {
        let keys: Vec<IssueKey> = vec!["PROJ-1", "proj-1", "PROJ-2"]
            .into_iter()
            .map(|s| s.parse().unwrap())
            .collect();
        let deduped: Vec<String> = dedupe_keys(&keys).iter().map(ToString::to_string).collect();
        assert_eq!(deduped, vec!["PROJ-1", "PROJ-2"]);
    }
}
