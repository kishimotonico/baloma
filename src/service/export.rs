use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use futures::future::try_join_all;
use jiff::tz::TimeZone;

use super::attachment::{AttachmentNaming, DownloadedAttachment};
use super::{
    ATTACHMENT_READ, COMMENT_READ, ISSUE_READ, IssueKey, ProjectKey, Service, SpaceService,
};
use crate::error::BalomaError;
use crate::export::{self, Replacement, Staging};
use crate::models::{Comment, IssueWithParent};
use crate::space::SpaceHost;

/// 出力先の決め方
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExportDestination {
    /// 指定したディレクトリの下に `<課題キー>/` を作る
    Dir(PathBuf),
    /// 指定したディレクトリの下にスペースごとのディレクトリを作り、その下に `<課題キー>/` を作る
    PerSpace(PathBuf),
}

#[derive(Debug, Clone)]
pub(crate) struct ExportInput {
    pub issue_keys: Vec<IssueKey>,
    pub space: Option<SpaceHost>,
    pub destination: ExportDestination,
    pub no_attachments: bool,
    pub full: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ExportedIssue {
    pub space: SpaceHost,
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
    issue: IssueWithParent,
    comments: Vec<Comment>,
    attachments: Vec<DownloadedAttachment>,
}

/// エクスポートする課題1件と、その対象スペース・出力先
struct ExportTarget<'a> {
    issue_key: IssueKey,
    space: &'a SpaceService,
    output_dir: PathBuf,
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
        let targets = self.export_targets(&keys, &input).await?;

        let (replacements, mut exported) =
            prepare_export(&targets, &input).await.map_err(|err| {
                let keys: Vec<String> = targets
                    .iter()
                    .map(|target| target.issue_key.to_string())
                    .collect();
                export::not_replaced(&keys, err)
            })?;
        export::replace_all(replacements).await?;

        exported.sort_unstable_by_key(|(index, _)| *index);
        let exports = exported
            .into_iter()
            .map(|(_, mut exported)| {
                if let Ok(abs) = dunce::canonicalize(&exported.dir) {
                    exported.dir = abs;
                }
                exported
            })
            .collect();
        Ok(ExportResult { exports })
    }

    /// すべての課題の対象スペースと出力先を決める。API を呼ぶのはスペースの探索だけ。
    async fn export_targets(
        &self,
        keys: &[IssueKey],
        input: &ExportInput,
    ) -> Result<Vec<ExportTarget<'_>>, BalomaError> {
        let mut projects: Vec<ProjectKey> =
            keys.iter().map(|key| key.project_key().clone()).collect();
        projects.sort_unstable();
        projects.dedup();
        let spaces = self.for_projects(&projects, input.space.as_ref()).await?;
        let space_of: HashMap<&ProjectKey, &SpaceService> = projects.iter().zip(spaces).collect();

        let targets: Vec<ExportTarget> = keys
            .iter()
            .map(|key| {
                let space = space_of[key.project_key()];
                let output_dir = match &input.destination {
                    ExportDestination::Dir(dir) => dir.clone(),
                    ExportDestination::PerSpace(base) => {
                        base.join(space.host.file_name_component())
                    }
                };
                ExportTarget {
                    issue_key: key.clone(),
                    space,
                    output_dir,
                }
            })
            .collect();
        Ok(targets)
    }
}

/// 置換を始める前の段取り(権限検査、一時領域の作成、全件の取得)。出力先は何も置き換わっていない。
/// 取得結果は `targets` での位置つきで返す。
async fn prepare_export(
    targets: &[ExportTarget<'_>],
    input: &ExportInput,
) -> Result<(Vec<Replacement>, Vec<(usize, ExportedIssue)>), BalomaError> {
    // 出力先を作るより前に検査する
    check_export_permissions(targets, !input.no_attachments)?;

    // 出力先ごとの一時領域と、そこへ書き出す課題の `targets` での位置
    let mut outputs: BTreeMap<&Path, (Staging, Vec<usize>)> = BTreeMap::new();
    for (index, target) in targets.iter().enumerate() {
        let (_, members) = match outputs.entry(&target.output_dir) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                entry.insert((Staging::create(&target.output_dir).await?, Vec::new()))
            }
        };
        members.push(index);
    }

    let exported = try_join_all(outputs.values().flat_map(|(staging, members)| {
        members.iter().map(move |&index| async move {
            let target = &targets[index];
            let mut exported = target
                .space
                .export_one_issue(&target.issue_key, staging, input)
                .await?;
            exported.dir = target.output_dir.join(&exported.key);
            Ok::<_, BalomaError>((index, exported))
        })
    }))
    .await?;

    let replacements = outputs
        .into_values()
        .map(|(staging, members)| Replacement {
            staging,
            keys: members
                .iter()
                .map(|&index| targets[index].issue_key.to_string())
                .collect(),
        })
        .collect();
    Ok((replacements, exported))
}

/// (スペース, プロジェクト)の組すべてについて、エクスポートに必要な権限を確かめる。
fn check_export_permissions(
    targets: &[ExportTarget<'_>],
    with_attachments: bool,
) -> Result<(), BalomaError> {
    let mut required = vec![ISSUE_READ, COMMENT_READ];
    if with_attachments {
        required.push(ATTACHMENT_READ);
    }
    let mut pairs: Vec<(&SpaceService, &ProjectKey)> = targets
        .iter()
        .map(|target| (target.space, target.issue_key.project_key()))
        .collect();
    pairs.sort_unstable_by(|a, b| (&a.0.host, a.1).cmp(&(&b.0.host, b.1)));
    pairs.dedup_by(|a, b| a.0.host == b.0.host && a.1 == b.1);
    for (space, project_key) in pairs {
        space.check_project(project_key, &required)?;
    }
    Ok(())
}

impl SpaceService {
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
            let file_name = file.path.file_name().unwrap_or_default();
            let rel_path = format!("attachments/{}", file_name.to_string_lossy());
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
            space: self.host.clone(),
            key,
            dir: issue_dir,
            files,
        })
    }

    /// 課題とコメント全件を取得する。`attachments_dir` を渡すと、添付を
    /// `<添付ID>_<保存名>` でそこに保存する(添付がなければディレクトリを作らない)。
    #[tracing::instrument(skip_all, fields(issue = %issue_key))]
    async fn fetch_issue_snapshot(
        &self,
        issue_key: &IssueKey,
        attachments_dir: Option<&Path>,
    ) -> Result<IssueSnapshot, BalomaError> {
        let issue = self.fetch_issue(issue_key).await?;
        let issue = self.with_parent(issue).await?;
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
