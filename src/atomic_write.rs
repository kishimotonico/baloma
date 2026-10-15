//! 一時ファイルに書いてから置き換える書き込み。失敗しても既存のファイルは残り、一時ファイルも消える。

use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// `content` を 0600 のファイルとして `path` へ書き込む。親ディレクトリがなければ 0700 で作り、
/// 既存のディレクトリには触れない。Windows ではユーザープロファイル配下の既定のアクセス権に任せる。
pub(crate) fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(parent_dir(path))
        .map_err(|e| context("ディレクトリを作成できません", e))?;

    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        Some(fs::Permissions::from_mode(0o600))
    };
    #[cfg(not(unix))]
    let permissions = None;
    replace(path, content, permissions)
}

/// `content` を `path` へ書き込む。親ディレクトリには触れない。`permissions` が `None` なら
/// 一時ファイルの既定(unix は 0600)のままにする。
pub(crate) fn replace(
    path: &Path,
    content: &[u8],
    permissions: Option<fs::Permissions>,
) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(parent_dir(path))
        .map_err(|e| context("一時ファイルを作成できません", e))?;
    file.write_all(content)
        .and_then(|()| file.flush())
        .map_err(|e| context("書き込めません", e))?;
    if let Some(permissions) = permissions {
        file.as_file_mut()
            .set_permissions(permissions)
            .map_err(|e| context("権限を設定できません", e))?;
    }
    // 電源断のあとに空のファイルへ置き換わらないよう、中身をディスクに書き出してから置き換える
    file.as_file()
        .sync_all()
        .map_err(|e| context("書き込めません", e))?;
    file.persist(path)
        .map(|_| ())
        .map_err(|e| context("置き換えられません", e.error))
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn context(message: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{message}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn write_private_uses_private_modes() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("app").join("file.json");

        write_private(&path, b"{}").unwrap();

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn write_private_keeps_existing_directory_mode() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let existing = directory.path().join("app");
        fs::create_dir(&existing).unwrap();
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o755)).unwrap();
        let path = existing.join("a").join("b").join("file.json");

        write_private(&path, b"{}").unwrap();

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&existing), 0o755);
        assert_eq!(mode(&existing.join("a")), 0o700);
        assert_eq!(mode(&existing.join("a").join("b")), 0o700);
    }

    #[test]
    fn persist_failure_keeps_existing_target_and_removes_temp_file() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), "keep me").unwrap();

        let error = replace(&target, b"new", None).unwrap_err();

        assert!(error.to_string().contains("置き換えられません"));
        assert_eq!(fs::read_to_string(target.join("keep")).unwrap(), "keep me");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
