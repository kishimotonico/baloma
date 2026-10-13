use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use jiff::civil::Date;
use jiff::{ToSpan, Zoned};
use tracing_subscriber::{EnvFilter, fmt, prelude::*};

use crate::error::BalomaError;
use crate::secrets::mask_secrets;

pub const ENV_LOG: &str = "BALOMA_LOG";
const LOG_RETENTION_DAYS: i64 = 14;
const LOG_FILE_PREFIX: &str = "baloma-";
const LOG_FILE_SUFFIX: &str = ".log";

/// `filter` は `ENV_LOG` の値。なければ `info`。
pub fn init(verbose: bool, log_dir: Option<&Path>, filter: Option<&str>) {
    let file_layer = match open_today_log(log_dir) {
        Ok(file) => {
            let env_filter = filter
                .and_then(|filter| EnvFilter::try_new(filter).ok())
                .unwrap_or_else(|| EnvFilter::new("info"));
            Some(json_file_layer(file).with_filter(env_filter))
        }
        Err(e) => {
            eprintln!("警告: ログファイルを使えないため、ログを記録しません: {e}");
            None
        }
    };
    let stderr_layer = verbose.then(|| {
        fmt::layer()
            .with_writer(io::stderr)
            .with_filter(EnvFilter::new("debug"))
    });

    // 二重初期化は無視する
    let _ = tracing_subscriber::registry()
        .with(file_layer)
        .with(stderr_layer)
        .try_init();
}

/// ログファイルの書式(JSON Lines。イベントのフィールドは行の直下、スパンは `spans` の配列)。
/// stats がこの書式と下の定数・記録関数を前提に集計する。
fn json_file_layer<S>(file: File) -> impl tracing_subscriber::Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fmt::layer()
        .json()
        .flatten_event(true)
        .with_span_list(true)
        .with_current_span(false)
        .with_ansi(false)
        .with_writer(Mutex::new(file))
}

/// ルートスパンの名前
pub(crate) const INVOCATION_SPAN: &str = "invocation";
/// ルートスパンのコマンド名のフィールド(`invocation_span` と同じ名前)
pub(crate) const COMMAND_FIELD: &str = "command";
/// HTTP 応答のログのメッセージ
pub(crate) const HTTP_REQUEST_MESSAGE: &str = "HTTP request";
/// HTTP リクエスト自体の失敗のログのメッセージ
pub(crate) const HTTP_REQUEST_FAILED_MESSAGE: &str = "HTTP request failed";
/// HTTP 応答のログのステータスのフィールド(`log_http_response` と同じ名前)
pub(crate) const STATUS_FIELD: &str = "status";

/// 全ログ行に付与するルートスパン。複数プロセスが同じ日付ファイルへ
/// 追記しても、実行単位でログ行を追えるようにする。
pub fn invocation_span(command: &str) -> tracing::Span {
    tracing::info_span!(INVOCATION_SPAN, id = %invocation_id(), command = command)
}

pub(crate) fn log_http_response(method: &str, path: &str, status: u16, elapsed: Duration) {
    tracing::info!(
        method = method,
        path = path,
        status = status,
        elapsed_ms = elapsed.as_millis() as u64,
        "{}",
        HTTP_REQUEST_MESSAGE
    );
}

pub(crate) fn log_http_failure(method: &str, path: &str, elapsed: Duration, error: &str) {
    tracing::warn!(
        method = method,
        path = path,
        elapsed_ms = elapsed.as_millis() as u64,
        error = %error,
        "{}",
        HTTP_REQUEST_FAILED_MESSAGE
    );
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

fn open_today_log(dir: Option<&Path>) -> io::Result<File> {
    let dir = dir.ok_or_else(|| io::Error::other("保存先を決定できません"))?;
    create_log_dir(dir)?;
    prune_old_logs(dir);
    open_log_file(&dir.join(log_file_name_for_date(local_today())))
}

fn create_log_dir(log_dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);

    // Windows ではユーザープロファイル配下の既定のアクセス権に任せる
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }

    builder.create(log_dir)
}

fn open_log_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    options.open(path)
}

fn local_today() -> Date {
    Zoned::now().date()
}

pub(crate) fn log_file_name_for_date(date: Date) -> String {
    format!("{LOG_FILE_PREFIX}{date}{LOG_FILE_SUFFIX}")
}

/// 削除の失敗はログの記録を妨げないよう無視する。
fn prune_old_logs(log_dir: &Path) {
    let cutoff = local_today() - LOG_RETENTION_DAYS.days();
    let Ok(entries) = fs::read_dir(log_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let file_name = entry.file_name();
        if let Some(date) = parse_log_date(&file_name.to_string_lossy())
            && date < cutoff
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub(crate) fn parse_log_date(file_name: &str) -> Option<Date> {
    let date_part = file_name
        .strip_prefix(LOG_FILE_PREFIX)?
        .strip_suffix(LOG_FILE_SUFFIX)?;
    date_part.parse().ok()
}

/// `invocation_span("api")` の中で `emit` が出したログを、本番と同じ書式で `path` へ書く。
/// グローバルの subscriber を差し替えると同じテストバイナリの他のテストに影響するので、
/// `emit` の間だけ有効な subscriber を使う。
#[cfg(test)]
pub(crate) fn write_test_log(path: &Path, emit: impl FnOnce()) {
    let file_layer =
        json_file_layer(open_log_file(path).unwrap()).with_filter(EnvFilter::new("info"));
    let subscriber = tracing_subscriber::registry().with(file_layer);
    tracing::subscriber::with_default(subscriber, || {
        let span = invocation_span("api");
        let _guard = span.enter();
        log_startup();
        emit();
    });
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

        prune_old_logs(log_dir);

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

    #[test]
    fn create_log_dir_accepts_existing_dir() {
        let temp = tempfile::tempdir().unwrap();
        create_log_dir(temp.path()).unwrap();
    }

    #[test]
    fn http_log_lines_use_the_published_names() {
        let temp = tempfile::tempdir().unwrap();
        let log_path = temp.path().join("baloma-2026-08-14.log");
        write_test_log(&log_path, || {
            log_http_response("GET", "/api/v2/users", 404, Duration::from_millis(42));
            log_http_failure("GET", "/api/v2/users", Duration::from_millis(7), "timeout");
        });

        let contents = fs::read_to_string(&log_path).unwrap();
        let lines: Vec<serde_json::Value> = contents
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let [starting, response, failure] = lines.as_slice() else {
            panic!("ログ行が3行ではありません: {contents}");
        };

        assert_eq!(starting["message"], "starting");
        assert_eq!(response["message"], HTTP_REQUEST_MESSAGE);
        assert_eq!(response["method"], "GET");
        assert_eq!(response["path"], "/api/v2/users");
        assert_eq!(response[STATUS_FIELD], 404);
        assert_eq!(response["elapsed_ms"], 42);
        assert_eq!(response["spans"][0]["name"], INVOCATION_SPAN);
        assert_eq!(response["spans"][0][COMMAND_FIELD], "api");
        assert!(response.get("fields").is_none());
        assert_eq!(failure["message"], HTTP_REQUEST_FAILED_MESSAGE);
        assert_eq!(failure["error"], "timeout");
    }
}
