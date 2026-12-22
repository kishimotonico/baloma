use std::collections::HashSet;
use std::path::{Path, PathBuf};

use futures::future::try_join_all;
use tokio::io::AsyncWriteExt;

use super::{ATTACHMENT_READ, ATTACHMENT_WRITE, IssueKey, SpaceService};
use crate::client::{BacklogClient, HeldResponse, IssueWrite};
use crate::error::{BalomaError, ErrorKind, Reason};
use crate::models::{Attachment, Comment, UploadedAttachment};
use crate::resolver::format_candidates;

const MAX_ATTACHMENT_SIZE: u64 = 52_428_800;

#[derive(Debug, Clone)]
pub(crate) struct AttachmentListInput {
    pub issue_key: IssueKey,
}

#[derive(Debug, Clone)]
pub(crate) struct AttachmentListResult {
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone)]
pub(crate) struct AttachmentDownloadInput {
    pub issue_key: IssueKey,
    pub selection: AttachmentSelection,
    pub output_dir: PathBuf,
}

/// ダウンロードする添付の選び方
#[derive(Debug, Clone)]
pub(crate) enum AttachmentSelection {
    All,
    /// ID と名前(完全一致)で選ぶ。両方に当たった添付は1回だけ
    Pick {
        ids: Vec<u64>,
        names: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct DownloadedAttachment {
    pub id: u64,
    /// Backlog 上の名前。保存名は `path` の最終成分
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct AttachmentDownloadResult {
    pub files: Vec<DownloadedAttachment>,
}

#[derive(Debug, Clone)]
pub(crate) struct AttachAddInput {
    pub issue_key: IssueKey,
    pub file_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub(crate) struct AttachedFile {
    pub id: u64,
    pub name: String,
}

/// 登録できた添付と、登録されなかったファイルの名前。登録できたものが1件もなければエラーにする
#[derive(Debug, Clone)]
pub(crate) struct AttachAddResult {
    pub files: Vec<AttachedFile>,
    pub not_registered: Vec<String>,
}

/// 保存ファイル名の付け方。呼び出し側の用途で切り替える。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AttachmentNaming {
    /// 元のファイル名(attach download 用)
    Plain,
    /// `<添付ID>_<元の名前>`(export 用。同名衝突を防ぐ)
    PrefixedWithId,
}

impl SpaceService {
    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub(crate) async fn list_attachments(
        &self,
        input: AttachmentListInput,
    ) -> Result<AttachmentListResult, BalomaError> {
        self.check_project(input.issue_key.project_key(), &[ATTACHMENT_READ])?;
        let attachments = self.fetch_issue_attachments(&input.issue_key).await?;
        Ok(AttachmentListResult { attachments })
    }

    pub(super) async fn fetch_issue_attachments(
        &self,
        issue_key: &IssueKey,
    ) -> Result<Vec<Attachment>, BalomaError> {
        self.client
            .get_issue_attachments(issue_key)
            .await
            .map_err(|err| self.with_issue_context(err, issue_key))
    }

    pub(super) async fn download_issue_attachments(
        &self,
        issue_key: &IssueKey,
        output_dir: &Path,
        attachments: &[Attachment],
        naming: AttachmentNaming,
    ) -> Result<Vec<DownloadedAttachment>, BalomaError> {
        if attachments.is_empty() {
            return Ok(Vec::new());
        }

        tokio::fs::create_dir_all(output_dir).await.map_err(|e| {
            BalomaError::internal_error(format!(
                "保存先ディレクトリを作成できません: {} ({e})",
                output_dir.display()
            ))
        })?;

        let targets = plan_downloads(output_dir, attachments, naming).await?;

        try_join_all(
            targets
                .into_iter()
                .map(|target| download_attachment(&self.client, issue_key, output_dir, target)),
        )
        .await
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub(crate) async fn download_attachments(
        &self,
        input: AttachmentDownloadInput,
    ) -> Result<AttachmentDownloadResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        self.check_project(issue_key.project_key(), &[ATTACHMENT_READ])?;
        let all_attachments = self.fetch_issue_attachments(&issue_key).await?;

        let selected = select_attachments(&all_attachments, &input.selection)?;
        tracing::debug!(
            selected = selected.len(),
            available = all_attachments.len(),
            "downloading attachments"
        );
        let files = self
            .download_issue_attachments(
                &issue_key,
                &input.output_dir,
                &selected,
                AttachmentNaming::Plain,
            )
            .await?;

        Ok(AttachmentDownloadResult { files })
    }

    #[tracing::instrument(skip_all, fields(issue = %input.issue_key))]
    pub(crate) async fn add_attachments(
        &self,
        input: AttachAddInput,
    ) -> Result<AttachAddResult, BalomaError> {
        let issue_key = input.issue_key.clone();
        self.check_project(issue_key.project_key(), &[ATTACHMENT_WRITE])?;
        validate_attachment_files(&input.file_paths).await?;

        let existing = self.fetch_issue_attachments(&issue_key).await?;
        let before_ids: HashSet<u64> = existing.iter().map(|a| a.id).collect();

        let uploaded = self.upload_files(&input.file_paths).await?;

        let write = IssueWrite {
            attachment_ids: uploaded.iter().map(|a| a.id).collect(),
            ..Default::default()
        };

        let updated = self
            .client
            .update_issue(&issue_key, &write)
            .await
            .map_err(|err| self.with_issue_context(err, &issue_key))
            .map_err(|err| self.with_attachment_context(err, &uploaded))?;

        let (files, not_registered) =
            registered_attachments(&uploaded, &before_ids, updated.attachments);
        if files.is_empty() {
            return Err(nothing_registered(&issue_key, &not_registered));
        }

        tracing::debug!(files = files.len(), "attachments added");
        Ok(AttachAddResult {
            files,
            not_registered,
        })
    }

    /// 添付数の上限を超えたとき、Backlog は内部エラーとだけ返す
    pub(super) fn with_attachment_context(
        &self,
        err: BalomaError,
        uploaded: &[UploadedAttachment],
    ) -> BalomaError {
        if err.kind == ErrorKind::BacklogInternalError && !uploaded.is_empty() {
            err.with_reason(Reason::AttachmentWriteFailed {
                host: self.host().to_string(),
            })
        } else {
            err
        }
    }

    pub(super) async fn upload_files(
        &self,
        paths: &[PathBuf],
    ) -> Result<Vec<UploadedAttachment>, BalomaError> {
        let mut uploaded = Vec::with_capacity(paths.len());
        for path in paths {
            let (file_name, bytes) = read_file_to_upload(path).await?;
            let attachment = self.client.upload_attachment(&file_name, bytes).await?;
            uploaded.push(attachment);
        }
        Ok(uploaded)
    }
}

fn select_attachments(
    all: &[Attachment],
    selection: &AttachmentSelection,
) -> Result<Vec<Attachment>, BalomaError> {
    let (ids, names) = match selection {
        AttachmentSelection::All => return Ok(all.to_vec()),
        AttachmentSelection::Pick { ids, names } => (ids, names),
    };

    let mut selected = Vec::new();
    let mut seen_ids = HashSet::new();

    for id in ids {
        let attachment = all
            .iter()
            .find(|a| a.id == *id)
            .ok_or_else(|| not_found_by_id(*id))?;
        if seen_ids.insert(attachment.id) {
            selected.push(attachment.clone());
        }
    }

    for name in names {
        let matches: Vec<_> = all.iter().filter(|a| a.name == *name).collect();
        match matches.len() {
            0 => {
                let candidates: Vec<String> = all.iter().map(|a| a.name.clone()).collect();
                return Err(not_found_by_name(name, &candidates));
            }
            1 => {
                let attachment = matches[0];
                if seen_ids.insert(attachment.id) {
                    selected.push(attachment.clone());
                }
            }
            _ => {
                let ids: Vec<u64> = matches.iter().map(|a| a.id).collect();
                return Err(ambiguous_by_name(name, &ids));
            }
        }
    }

    Ok(selected)
}

struct DownloadTarget {
    id: u64,
    name: String,
    path: PathBuf,
}

/// 取得を始める前に保存名を決め、バッチ内の同名と保存先の既存ファイルとの衝突を検査する
async fn plan_downloads(
    output_dir: &Path,
    attachments: &[Attachment],
    naming: AttachmentNaming,
) -> Result<Vec<DownloadTarget>, BalomaError> {
    let mut targets = Vec::with_capacity(attachments.len());
    let mut seen = HashSet::new();
    for attachment in attachments {
        let file_name = download_file_name(attachment, naming);
        let path = output_dir.join(&file_name);
        let exists = tokio::fs::try_exists(&path).await.map_err(|e| {
            BalomaError::internal_error(format!("保存先を確認できません: {} ({e})", path.display()))
        })?;
        if exists || !seen.insert(file_name) {
            return Err(file_already_exists(&path));
        }
        targets.push(DownloadTarget {
            id: attachment.id,
            name: attachment.name.clone(),
            path,
        });
    }
    Ok(targets)
}

async fn download_attachment(
    client: &BacklogClient,
    issue_key: &IssueKey,
    output_dir: &Path,
    target: DownloadTarget,
) -> Result<DownloadedAttachment, BalomaError> {
    let response = client
        .download_issue_attachment(issue_key, target.id)
        .await?;
    let size = save_response(response, output_dir, &target.path).await?;

    Ok(DownloadedAttachment {
        id: target.id,
        name: target.name,
        path: target.path,
        size,
    })
}

fn download_file_name(attachment: &Attachment, naming: AttachmentNaming) -> String {
    let sanitized = sanitize_download_filename(&attachment.name, attachment.id);
    match naming {
        AttachmentNaming::Plain => sanitized,
        AttachmentNaming::PrefixedWithId => format!("{}_{}", attachment.id, sanitized),
    }
}

/// どの OS でも保存できるファイル名にする。
fn sanitize_download_filename(raw_name: &str, attachment_id: u64) -> String {
    let replaced: String = raw_name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = replaced.trim_end_matches(['.', ' ']);

    if trimmed.is_empty() {
        attachment_id.to_string()
    } else if is_windows_reserved_name(trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// Windows のデバイス名。拡張子を付けても予約されたままになる
fn is_windows_reserved_name(file_name: &str) -> bool {
    let stem = file_name.split('.').next().unwrap_or(file_name);
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    match stem.as_bytes() {
        b"CON" | b"PRN" | b"AUX" | b"NUL" => true,
        [b'C', b'O', b'M', n] | [b'L', b'P', b'T', n] => (b'1'..=b'9').contains(n),
        _ => false,
    }
}

/// レスポンス本文を `path` に保存し、サイズを返す。既存のファイルは上書きしない
async fn save_response(
    mut response: HeldResponse,
    dir: &Path,
    path: &Path,
) -> Result<u64, BalomaError> {
    // 最終パスと同じディレクトリに一時ファイルを作り、ダウンロード完了まで
    // 最終パスを作成しない。途中で接続が切れても、NamedTempFile の Drop で一時
    // ファイルが削除され、壊れたファイルが成功扱いで残ることを防ぐ。
    let temp_file = tempfile::Builder::new()
        .prefix(".baloma-download-")
        .tempfile_in(dir)
        .map_err(|e| {
            BalomaError::internal_error(format!(
                "一時ファイルを作成できません: {} ({e})",
                path.display()
            ))
        })?;
    let std_file = temp_file.reopen().map_err(|e| {
        BalomaError::internal_error(format!(
            "一時ファイルを開けません: {} ({e})",
            path.display()
        ))
    })?;
    let mut file = tokio::fs::File::from_std(std_file);

    let mut size = 0u64;
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len() as u64;
        file.write_all(&chunk).await.map_err(|e| {
            BalomaError::internal_error(format!(
                "ファイルへの書き込みに失敗しました: {} ({e})",
                path.display()
            ))
        })?;
    }

    // tokio::fs::File は内部にバッファを持ち、drop では書き込みの完了を待たない。
    // flush しないと中身が欠けたファイルが成功として残る
    file.flush().await.map_err(|e| {
        BalomaError::internal_error(format!(
            "ファイルへの書き込みを完了できませんでした: {} ({e})",
            path.display()
        ))
    })?;
    drop(file);

    // 既存ファイルの確認と配置を原子的に行う。同じバッチ内で同名になった場合もここで弾く。
    // 失敗時は NamedTempFile が Drop されるため一時ファイルも残らない。
    temp_file.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            file_already_exists(path)
        } else {
            BalomaError::internal_error(format!(
                "添付ファイルを配置できません: {} ({e})",
                path.display()
            ))
        }
    })?;

    Ok(size)
}

/// 更新後の添付のうち、更新前になかったものから、送ったファイルが登録されたかを調べる。
/// 登録された添付と、登録されなかったファイルの名前を返す
pub(super) fn registered_attachments(
    uploaded: &[UploadedAttachment],
    before_ids: &HashSet<u64>,
    current: Vec<Attachment>,
) -> (Vec<AttachedFile>, Vec<String>) {
    let appeared = current
        .into_iter()
        .filter(|a| !before_ids.contains(&a.id))
        .collect();
    match_uploaded_attachments(uploaded, appeared)
}

/// コメントの添付から、送ったファイルが登録されたかを調べる。
/// changeLog にはサイズがないので、ファイル名で1対1に消し込む
pub(super) fn missing_comment_attachments(
    uploaded: &[UploadedAttachment],
    comment: &Comment,
) -> Vec<String> {
    let mut remaining = comment.attachments().map(|a| &a.name).collect::<Vec<_>>();
    uploaded
        .iter()
        .filter(
            |file| match remaining.iter().position(|name| **name == file.name) {
                Some(index) => {
                    remaining.remove(index);
                    false
                }
                None => true,
            },
        )
        .map(|file| file.name.clone())
        .collect()
}

/// 1件も登録されなかった `attach add`。何も書き込まれていない
fn nothing_registered(issue_key: &IssueKey, missing: &[String]) -> BalomaError {
    BalomaError::invalid_request(
        format!(
            "課題 {issue_key} に添付ファイルが1件も登録されませんでした: {}",
            missing.join(", ")
        ),
        Some("課題には何も書き込まれていません。もう一度添付してください".to_string()),
    )
}

fn not_found_by_name(name: &str, candidates: &[String]) -> BalomaError {
    let hint = (!candidates.is_empty())
        .then(|| format!("この課題の添付ファイル: {}", format_candidates(candidates)));
    BalomaError::new(
        ErrorKind::NotFound,
        format!("添付ファイルが見つかりません: {name}"),
        hint,
    )
}

fn ambiguous_by_name(name: &str, ids: &[u64]) -> BalomaError {
    let list = ids
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    BalomaError::new(
        ErrorKind::NotFound,
        format!("添付ファイルが複数一致しました: {name}"),
        (!ids.is_empty()).then(|| format!("該当する ID: {list}")),
    )
}

fn not_found_by_id(id: u64) -> BalomaError {
    BalomaError::new(
        ErrorKind::NotFound,
        format!("添付ファイルが見つかりません (ID: {id})"),
        Some("課題の添付ファイルの一覧で ID を確認してください".to_string()),
    )
    .with_reason(Reason::AttachmentIdNotFound)
}

fn file_already_exists(path: &Path) -> BalomaError {
    BalomaError::invalid_request(
        format!("ファイルが既に存在します: {}", path.display()),
        Some("別の保存先を指定するか、既存のファイルを移動・削除してください".to_string()),
    )
    .with_reason(Reason::FileAlreadyExists)
}

/// 送ったファイルを、課題に増えた添付と名前・サイズで1対1に対応付ける。
///
/// 増えた件数を数えるだけだと、添付一覧を取ってから更新するまでの間に
/// 別の利用者が添付したものを自分の登録結果と取り違える。全部登録できたのに
/// 件数超過で失敗したり、逆に登録漏れが同時追加分で埋まって見逃されたりする。
/// アップロード API は元のファイル名とサイズをそのまま返すので、これで絞れる。
/// 対応付けできなかったファイルの名前も返す。
fn match_uploaded_attachments(
    uploaded: &[UploadedAttachment],
    mut appeared: Vec<Attachment>,
) -> (Vec<AttachedFile>, Vec<String>) {
    let mut matched = Vec::with_capacity(uploaded.len());
    let mut missing = Vec::new();

    for file in uploaded {
        // 同名同サイズを複数送ることもあるので、対応付けた分は候補から取り除く
        let found = appeared
            .iter()
            .position(|a| a.name == file.name && a.size == file.size);
        if let Some(index) = found {
            let attachment = appeared.remove(index);
            matched.push(AttachedFile {
                id: attachment.id,
                name: attachment.name,
            });
        } else {
            missing.push(file.name.clone());
        }
    }

    (matched, missing)
}

/// 送るファイルを1件も転送しないうちに検査する。1件目を送ったあとに
/// 2件目が上限超過で弾かれると、宙に浮いた添付が1時間残るため。
pub(super) async fn validate_attachment_files(paths: &[PathBuf]) -> Result<(), BalomaError> {
    for path in paths {
        validate_attachment_file(path).await?;
    }
    Ok(())
}

async fn validate_attachment_file(path: &Path) -> Result<(), BalomaError> {
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|e| BalomaError::file_read_error(path, &e))?;
    let size = metadata.len();
    if size == 0 {
        return Err(BalomaError::invalid_request(
            format!("空のファイルは添付できません: {}", path.display()),
            None,
        ));
    }
    if size > MAX_ATTACHMENT_SIZE {
        return Err(BalomaError::invalid_request(
            format!(
                "ファイルサイズが上限(50MiB)を超えています: {} ({size} バイト)",
                path.display()
            ),
            Some("ファイルを分割するか圧縮してから再実行してください".to_string()),
        ));
    }
    Ok(())
}

async fn read_file_to_upload(path: &Path) -> Result<(String, Vec<u8>), BalomaError> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            BalomaError::invalid_request(format!("ファイル名が不正です: {}", path.display()), None)
        })?
        .to_string();
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| BalomaError::file_read_error(path, &e))?;
    Ok((file_name, bytes))
}

#[cfg(test)]
mod tests {
    use httpmock::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::service::test_support::*;

    fn sample_attachments() -> Vec<Attachment> {
        vec![
            Attachment {
                id: 100,
                name: "design.png".to_string(),
                size: 100,
                created: None,
            },
            Attachment {
                id: 200,
                name: "spec.pdf".to_string(),
                size: 200,
                created: None,
            },
            Attachment {
                id: 300,
                name: "design.png".to_string(),
                size: 300,
                created: None,
            },
        ]
    }

    fn pick(ids: &[u64], names: &[&str]) -> AttachmentSelection {
        AttachmentSelection::Pick {
            ids: ids.to_vec(),
            names: names.iter().map(|n| n.to_string()).collect(),
        }
    }

    #[test]
    fn select_attachments_all_returns_every_attachment() {
        let all = sample_attachments();
        let selected = select_attachments(&all, &AttachmentSelection::All).unwrap();
        assert_eq!(selected.len(), 3);
    }

    #[test]
    fn select_attachments_by_id() {
        let all = sample_attachments();
        let selected = select_attachments(&all, &pick(&[200], &[])).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, 200);
    }

    #[test]
    fn select_attachments_by_id_deduplicates() {
        let all = sample_attachments();
        let selected = select_attachments(&all, &pick(&[100, 100], &[])).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, 100);
    }

    #[test]
    fn select_attachments_by_name() {
        let all = sample_attachments();
        let selected = select_attachments(&all, &pick(&[], &["spec.pdf"])).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, 200);
    }

    #[test]
    fn select_attachments_id_and_name_merged_without_duplicate() {
        let all = sample_attachments();
        let selected = select_attachments(&all, &pick(&[100], &["spec.pdf"])).unwrap();
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].id, 100);
        assert_eq!(selected[1].id, 200);
    }

    #[test]
    fn select_attachments_by_id_not_found() {
        let all = sample_attachments();
        let err = select_attachments(&all, &pick(&[999], &[])).unwrap_err();
        assert_eq!(err.code(), "not_found");
    }

    #[test]
    fn select_attachments_by_name_not_found() {
        let all = sample_attachments();
        let err = select_attachments(&all, &pick(&[], &["missing.txt"])).unwrap_err();
        assert_eq!(err.code(), "not_found");
    }

    #[test]
    fn select_attachments_by_name_ambiguous() {
        let all = sample_attachments();
        let err = select_attachments(&all, &pick(&[], &["design.png"])).unwrap_err();
        assert_eq!(err.code(), "not_found");
        assert!(err.message.contains("複数一致"));
    }

    #[track_caller]
    fn assert_sanitized(cases: &[(&str, &str)]) {
        for (raw, expected) in cases {
            assert_eq!(sanitize_download_filename(raw, 99), *expected, "{raw:?}");
        }
    }

    #[test]
    fn sanitize_download_filename_replaces_unusable_characters() {
        assert_sanitized(&[
            (r#"a<b>c:d"e/f\g|h?i*j.txt"#, "a_b_c_d_e_f_g_h_i_j.txt"),
            ("a\tb\nc\0d\u{7f}e\u{85}f", "a_b_c_d_e_f"),
            ("../../etc/passwd", ".._.._etc_passwd"),
            ("設計書 (最終版).pdf", "設計書 (最終版).pdf"),
            (".env", ".env"),
        ]);
    }

    #[test]
    fn sanitize_download_filename_trims_trailing_dots_and_spaces() {
        assert_sanitized(&[
            ("report. . ", "report"),
            (" a.txt ", " a.txt"),
            ("why?.", "why_"),
        ]);
    }

    #[test]
    fn sanitize_download_filename_prefixes_windows_reserved_names() {
        assert_sanitized(&[
            ("CON", "_CON"),
            ("prn", "_prn"),
            ("Aux", "_Aux"),
            ("nul.txt", "_nul.txt"),
            ("NUL.tar.gz", "_NUL.tar.gz"),
            ("nul .txt", "_nul .txt"),
            ("com1", "_com1"),
            ("COM9.log", "_COM9.log"),
            ("lpt1", "_lpt1"),
            ("LPT9.asdf", "_LPT9.asdf"),
            ("nul. ", "_nul"),
            ("COM0", "COM0"),
            ("COM10", "COM10"),
            ("console.log", "console.log"),
            ("a.nul", "a.nul"),
        ]);
    }

    #[test]
    fn sanitize_download_filename_falls_back_to_id_when_nothing_remains() {
        assert_sanitized(&[("", "99"), (".", "99"), ("..", "99"), (" . ", "99")]);
    }

    fn mock_download_flow(
        server: &MockServer,
        attachments: serde_json::Value,
    ) -> httpmock::Mock<'_> {
        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-123/attachments");
            then.status(200).json_body(attachments);
        });
        server.mock(|when, then| {
            when.method(GET)
                .path_includes("/api/v2/issues/PROJ-123/attachments/");
            then.status(200).body("content");
        })
    }

    fn download_input(dir: &Path) -> AttachmentDownloadInput {
        AttachmentDownloadInput {
            issue_key: ik("PROJ-123"),
            selection: AttachmentSelection::All,
            output_dir: dir.to_path_buf(),
        }
    }

    #[tokio::test]
    async fn download_rejects_existing_file_before_fetching_any_attachment() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"existing").unwrap();
        let download = mock_download_flow(
            &server,
            json!([
                {"id": 1, "name": "b.txt", "size": 1},
                {"id": 2, "name": "a.txt", "size": 1},
            ]),
        );

        let err = service
            .download_attachments(download_input(dir.path()))
            .await
            .unwrap_err();

        assert_eq!(err.reason(), Some(&Reason::FileAlreadyExists));
        download.assert_calls(0);
        assert!(!dir.path().join("b.txt").exists());
    }

    #[tokio::test]
    async fn download_rejects_duplicate_names_before_fetching_any_attachment() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let download = mock_download_flow(
            &server,
            json!([
                {"id": 1, "name": "design.png", "size": 1},
                {"id": 2, "name": "design.png", "size": 1},
            ]),
        );

        let err = service
            .download_attachments(download_input(dir.path()))
            .await
            .unwrap_err();

        assert_eq!(err.reason(), Some(&Reason::FileAlreadyExists));
        download.assert_calls(0);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn download_saves_japanese_file_name() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let download =
            mock_download_flow(&server, json!([{"id": 1, "name": "設計書.pdf", "size": 7}]));

        let result = service
            .download_attachments(download_input(dir.path()))
            .await
            .unwrap();

        download.assert_calls(1);
        assert_eq!(result.files[0].name, "設計書.pdf");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("設計書.pdf")).unwrap(),
            "content"
        );
    }

    #[tokio::test]
    async fn download_rejects_names_that_collide_after_sanitizing() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let download = mock_download_flow(
            &server,
            json!([
                {"id": 1, "name": "a?.txt", "size": 1},
                {"id": 2, "name": "a*.txt", "size": 1},
            ]),
        );

        let err = service
            .download_attachments(download_input(dir.path()))
            .await
            .unwrap_err();

        assert_eq!(err.reason(), Some(&Reason::FileAlreadyExists));
        download.assert_calls(0);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn add_attachments_rejects_silent_attachment_failure() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("shot.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/attachments")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        });

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(issue_json("PROJ-123", 123));
        });

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap_err();

        assert_eq!(err.code(), "invalid_request");
        assert!(err.message.contains("1件も登録されませんでした: shot.png"));
        assert!(err.hint.unwrap().contains("何も書き込まれていません"));
    }

    #[tokio::test]
    async fn add_attachments_marks_backlog_internal_error() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("shot.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-123/attachments");
            then.status(200).json_body(json!([]));
        });
        server.mock(|when, then| {
            when.method(POST).path("/api/v2/space/attachment");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        });
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-123");
            then.status(400)
                .json_body(json!({"errors": [{"message": "", "code": 1, "moreInfo": ""}]}));
        });

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap_err();

        assert_eq!(err.kind, ErrorKind::BacklogInternalError);
        assert_eq!(
            err.reason(),
            Some(&Reason::AttachmentWriteFailed {
                host: service.host().to_string()
            })
        );
    }

    #[test]
    fn attachment_context_is_only_for_internal_errors_with_attachments() {
        let server = MockServer::start();
        let service = service_for(&server);
        let uploaded: Vec<UploadedAttachment> =
            serde_json::from_value(json!([{"id": 999, "name": "shot.png", "size": 3}])).unwrap();
        let internal = || BalomaError::new(ErrorKind::BacklogInternalError, "", None);
        assert_eq!(
            service.with_attachment_context(internal(), &[]).reason(),
            None
        );
        let forbidden = BalomaError::new(ErrorKind::Forbidden, "", None);
        assert_eq!(
            service
                .with_attachment_context(forbidden, &uploaded)
                .reason(),
            None
        );
    }

    #[tokio::test]
    async fn add_attachments_reports_only_unregistered_files_on_partial_failure() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.png");
        let b = dir.path().join("b.png");
        std::fs::write(&a, b"png").unwrap();
        std::fs::write(&b, b"png").unwrap();

        server.mock(|when, then| {
            when.method(GET).path("/api/v2/issues/PROJ-123/attachments");
            then.status(200).json_body(json!([]));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .body_includes("a.png");
            then.status(200)
                .json_body(json!({"id": 998, "name": "a.png", "size": 3}));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .body_includes("b.png");
            then.status(200)
                .json_body(json!({"id": 999, "name": "b.png", "size": 3}));
        });
        let mut issue = issue_json("PROJ-123", 123);
        issue["attachments"] = json!([{"id": 501, "name": "a.png", "size": 3}]);
        server.mock(|when, then| {
            when.method(PATCH).path("/api/v2/issues/PROJ-123");
            then.status(200).json_body(issue);
        });

        let result = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![a, b],
            })
            .await
            .unwrap();

        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].id, 501);
        assert_eq!(result.not_registered, ["b.png"]);
    }

    #[tokio::test]
    async fn add_attachments_ignores_concurrently_added_attachment() {
        // 添付一覧の取得から更新までの間に別の利用者が添付しても、
        // 自分が送ったファイルだけを名前とサイズで見分ける
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("shot.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/attachments")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        });

        let mut issue = issue_json("PROJ-123", 123);
        issue["attachments"] = json!([
            {"id": 501, "name": "shot.png", "size": 3},
            {"id": 502, "name": "他人の資料.pdf", "size": 4096},
        ]);

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(issue);
        });

        let result = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap();

        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].id, 501);
        assert_eq!(result.files[0].name, "shot.png");
        assert!(result.not_registered.is_empty());
    }

    #[tokio::test]
    async fn add_attachments_detects_drop_masked_by_concurrent_addition() {
        // 自分の添付が黙って無視され、代わりに別の利用者の添付が増えた場合。
        // 件数だけを見ていると成功と誤判定するケース
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("shot.png");
        std::fs::write(&file_path, b"png").unwrap();

        server.mock(|when, then| {
            when.method(GET)
                .path("/api/v2/issues/PROJ-123/attachments")
                .query_param("apiKey", "test-key");
            then.status(200).json_body(json!([]));
        });

        server.mock(|when, then| {
            when.method(POST)
                .path("/api/v2/space/attachment")
                .query_param("apiKey", "test-key");
            then.status(200)
                .json_body(json!({"id": 999, "name": "shot.png", "size": 3}));
        });

        let mut issue = issue_json("PROJ-123", 123);
        issue["attachments"] = json!([{"id": 502, "name": "他人の資料.pdf", "size": 4096}]);

        server.mock(|when, then| {
            when.method(PATCH)
                .path("/api/v2/issues/PROJ-123")
                .query_param("apiKey", "test-key")
                .form_urlencoded_tuple("attachmentId[]", "999");
            then.status(200).json_body(issue);
        });

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap_err();

        assert!(err.message.contains("1件も登録されませんでした: shot.png"));
    }

    #[tokio::test]
    async fn upload_rejects_empty_file() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("empty.txt");
        std::fs::write(&file_path, b"").unwrap();

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap_err();

        assert!(err.message.contains("空のファイルは添付できません"));
    }

    #[tokio::test]
    async fn upload_rejects_oversized_file() {
        let server = MockServer::start();
        let service = service_for(&server);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("large.bin");
        std::fs::write(
            &file_path,
            vec![0u8; usize::try_from(MAX_ATTACHMENT_SIZE + 1).unwrap()],
        )
        .unwrap();

        let err = service
            .add_attachments(AttachAddInput {
                issue_key: ik("PROJ-123"),
                file_paths: vec![file_path],
            })
            .await
            .unwrap_err();

        assert!(
            err.message
                .contains("ファイルサイズが上限(50MiB)を超えています")
        );
    }
}
