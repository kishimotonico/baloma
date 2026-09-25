use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use directories::BaseDirs;
use jiff::civil::Date;
use jiff::{ToSpan, Zoned};
use tracing_subscriber::{EnvFilter, fmt, prelude::*};

use crate::error::BalomaError;
use crate::secrets::mask_secrets;

const LOG_RETENTION_DAYS: i64 = 14;
const LOG_FILE_PREFIX: &str = "baloma-";
const LOG_FILE_SUFFIX: &str = ".log";

pub fn init(verbose: bool) {
    let _ = try_init(verbose);
}

/// 全ログ行に付与するルートスパン。複数プロセスが同じ日付ファイルへ
/// 追記しても、実行単位でログ行を追えるようにする。
pub fn invocation_span(command: &str) -> tracing::Span {
    tracing::info_span!("invocation", id = %invocation_id(), command = command)
}

fn invocation_id() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    // RandomState はプロセスごとに乱数シードを持つため、依存を増やさずに
    // 実行ごとへ十分ばらける短い ID を作れる
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    format!("{:08x}", hasher.finish() as u32)
}

pub fn log_startup() {
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting");
}

pub fn log_error(err: &BalomaError) {
    tracing::error!(
        code = err.code(),
        exit_code = err.exit_code(),
        message = %mask_secrets(&err.message),
        hint = %mask_secrets(err.hint.as_deref().unwrap_or("")),
        "command failed"
    );
}

fn try_init(verbose: bool) -> Result<(), ()> {
    let log_dir = log_dir().ok_or(())?;
    create_log_dir(&log_dir).map_err(|_| ())?;
    prune_old_logs(&log_dir).map_err(|_| ())?;
    let log_path = log_file_path(&log_dir).map_err(|_| ())?;
    let file = open_log_file(&log_path).map_err(|_| ())?;

    let env_filter =
        EnvFilter::try_from_env("BALOMA_LOG").unwrap_or_else(|_| EnvFilter::new("info"));

    let file_layer = fmt::layer()
        .json()
        .flatten_event(true)
        .with_span_list(true)
        .with_current_span(false)
        .with_ansi(false)
        .with_writer(Mutex::new(file))
        .with_filter(env_filter);

    if verbose {
        let stderr_layer = fmt::layer()
            .with_writer(std::io::stderr)
            .with_filter(EnvFilter::new("debug"));
        tracing_subscriber::registry()
            .with(file_layer)
            .with(stderr_layer)
            .try_init()
            .map_err(|_| ())?;
    } else {
        tracing_subscriber::registry()
            .with(file_layer)
            .try_init()
            .map_err(|_| ())?;
    }

    Ok(())
}

pub(crate) fn log_dir() -> Option<PathBuf> {
    let base = BaseDirs::new()?;
    let parent = match base.state_dir() {
        Some(state) => state.to_path_buf(),
        None => base.data_local_dir().to_path_buf(),
    };
    Some(parent.join("baloma").join("logs"))
}

fn create_log_dir(log_dir: &Path) -> io::Result<()> {
    if !log_dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;

            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700).create(log_dir)?;
        }

        // Windows ではユーザープロファイル配下の既定のアクセス権に任せる
        #[cfg(not(unix))]
        {
            fs::create_dir_all(log_dir)?;
        }
    }

    #[cfg(unix)]
    ensure_dir_mode(log_dir, 0o700)?;

    Ok(())
}

#[cfg(unix)]
fn ensure_dir_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let current = fs::metadata(path)?.permissions().mode() & 0o777;
    if current != mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn open_log_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let file = options.open(path)?;

    #[cfg(unix)]
    ensure_file_mode(path, 0o600)?;

    Ok(file)
}

#[cfg(unix)]
fn ensure_file_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let current = fs::metadata(path)?.permissions().mode() & 0o777;
    if current != mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn log_file_path(log_dir: &Path) -> io::Result<PathBuf> {
    Ok(log_dir.join(log_file_name_for_date(local_today())))
}

fn local_today() -> Date {
    Zoned::now().date()
}

pub(crate) fn log_file_name_for_date(date: Date) -> String {
    format!("{LOG_FILE_PREFIX}{date}{LOG_FILE_SUFFIX}")
}

fn prune_old_logs(log_dir: &Path) -> io::Result<()> {
    let cutoff = local_today() - LOG_RETENTION_DAYS.days();

    let entries = match fs::read_dir(log_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };

    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if let Some(date) = parse_log_date(&file_name)
            && date < cutoff
        {
            let _ = fs::remove_file(entry.path());
        }
    }

    Ok(())
}

pub(crate) fn parse_log_date(file_name: &str) -> Option<Date> {
    let date_part = file_name
        .strip_prefix(LOG_FILE_PREFIX)?
        .strip_suffix(LOG_FILE_SUFFIX)?;
    date_part.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch_log(path: &Path) {
        open_log_file(path).expect("ログファイルを作成できません");
    }

    #[test]
    fn invocation_id_is_8_hex_chars() {
        let id = invocation_id();
        assert_eq!(id.len(), 8);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn log_file_name_matches_expected_format() {
        let date = "2026-08-07".parse::<Date>().unwrap();
        assert_eq!(log_file_name_for_date(date), "baloma-2026-08-07.log");
    }

    #[test]
    fn parse_log_date_accepts_expected_format() {
        let date = parse_log_date("baloma-2026-08-07.log").unwrap();
        assert_eq!(date.to_string(), "2026-08-07");
        assert!(parse_log_date("baloma.log").is_none());
        assert!(parse_log_date("other-2026-08-07.log").is_none());
    }

    #[test]
    fn prune_old_logs_removes_only_files_older_than_retention() {
        let temp = tempfile::tempdir().unwrap();
        let log_dir = temp.path();

        let today = local_today();
        let keep_date = today - LOG_RETENTION_DAYS.days();
        let delete_date = keep_date - 1.days();

        let keep_path = log_dir.join(log_file_name_for_date(keep_date));
        let delete_path = log_dir.join(log_file_name_for_date(delete_date));
        let recent_path = log_dir.join(log_file_name_for_date(today));

        touch_log(&keep_path);
        touch_log(&delete_path);
        touch_log(&recent_path);

        prune_old_logs(log_dir).unwrap();

        assert!(keep_path.exists());
        assert!(recent_path.exists());
        assert!(!delete_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn open_log_file_creates_with_mode_0600() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("baloma-2026-08-07.log");

        open_log_file(&path).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn create_log_dir_creates_with_mode_0700() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let log_dir = temp.path().join("logs");

        create_log_dir(&log_dir).unwrap();

        let mode = fs::metadata(&log_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn create_log_dir_fixes_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let log_dir = temp.path().join("logs");
        fs::create_dir_all(&log_dir).unwrap();
        fs::set_permissions(&log_dir, fs::Permissions::from_mode(0o755)).unwrap();

        create_log_dir(&log_dir).unwrap();

        let mode = fs::metadata(&log_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn open_log_file_fixes_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("baloma-2026-08-07.log");
        fs::write(&path, b"").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        open_log_file(&path).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// stats はこの書式を前提に集計するため、フィールド構成を固定する。
    /// グローバルの subscriber を差し替えると同じテストバイナリの他のテストに
    /// 影響するので、このテストの間だけ有効な subscriber を使う。
    #[test]
    fn json_file_log_includes_invocation_span_and_flattened_http_fields() {
        use std::sync::Mutex;

        use tracing_subscriber::{EnvFilter, fmt, prelude::*};

        let temp = tempfile::tempdir().unwrap();
        let log_path = temp.path().join("baloma-2026-08-14.log");
        let file = open_log_file(&log_path).unwrap();

        let file_layer = fmt::layer()
            .json()
            .flatten_event(true)
            .with_span_list(true)
            .with_current_span(false)
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .with_filter(EnvFilter::new("info"));

        let subscriber = tracing_subscriber::registry().with(file_layer);
        tracing::subscriber::with_default(subscriber, || {
            let span = invocation_span("api");
            let _guard = span.enter();
            tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting");
            tracing::info!(
                method = "GET",
                path = "/api/v2/users",
                status = 404_u16,
                elapsed_ms = 42_u64,
                "HTTP request"
            );
        });

        let contents = fs::read_to_string(&log_path).unwrap();

        let http_line = contents
            .lines()
            .find(|line| line.contains("\"HTTP request\""))
            .expect("HTTP リクエスト行が見つかりません");
        let value: serde_json::Value = serde_json::from_str(http_line).unwrap();

        assert_eq!(value["message"], "HTTP request");
        assert_eq!(value["method"], "GET");
        assert_eq!(value["path"], "/api/v2/users");
        assert_eq!(value["status"], 404);
        assert_eq!(value["elapsed_ms"], 42);
        assert_eq!(value["spans"][0]["name"], "invocation");
        assert_eq!(value["spans"][0]["command"], "api");
        assert!(value.get("fields").is_none());
    }
}
