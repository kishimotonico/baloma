use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;

use jiff::{Span, Timestamp, Zoned};

use crate::logging::{
    COMMAND_FIELD, HTTP_REQUEST_FAILED_MESSAGE, HTTP_REQUEST_MESSAGE, INVOCATION_SPAN,
    STATUS_FIELD, parse_log_date,
};

const STATUS_ERROR: &str = "error";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatsResult {
    pub total_requests: u64,
    pub by_command: BTreeMap<String, u64>,
    pub by_status: BTreeMap<String, u64>,
}

impl StatsResult {
    pub(crate) fn empty() -> Self {
        Self {
            total_requests: 0,
            by_command: BTreeMap::new(),
            by_status: BTreeMap::new(),
        }
    }
}

pub(crate) fn aggregate(log_dir: &Path, since: Span) -> StatsResult {
    let now = Zoned::now();
    let since_zoned = now.clone() - since;
    let since_ts = since_zoned.timestamp();
    let since_date = since_zoned.date();
    let now_date = now.date();

    let entries = match fs::read_dir(log_dir) {
        Ok(entries) => entries,
        Err(_) => return StatsResult::empty(),
    };

    let mut result = StatsResult::empty();

    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().to_string();
        let file_date = match parse_log_date(&file_name) {
            Some(date) => date,
            None => continue,
        };
        if file_date < since_date || file_date > now_date {
            continue;
        }

        let file = match fs::File::open(entry.path()) {
            Ok(file) => file,
            Err(_) => continue,
        };

        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if line.is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            process_line(&value, since_ts, &mut result);
        }
    }

    result
}

fn process_line(line: &serde_json::Value, since_ts: Timestamp, result: &mut StatsResult) {
    let Some(message) = line_message(line) else {
        return;
    };
    if message != HTTP_REQUEST_MESSAGE && message != HTTP_REQUEST_FAILED_MESSAGE {
        return;
    }

    let Some(ts) = line_timestamp(line) else {
        return;
    };
    if ts < since_ts {
        return;
    }

    let command = line_command(line).unwrap_or_else(|| "unknown".to_string());
    let status = if message == HTTP_REQUEST_FAILED_MESSAGE {
        STATUS_ERROR.to_string()
    } else {
        line_status(line).unwrap_or_else(|| STATUS_ERROR.to_string())
    };

    result.total_requests += 1;
    *result.by_command.entry(command).or_insert(0) += 1;
    *result.by_status.entry(status).or_insert(0) += 1;
}

fn line_message(line: &serde_json::Value) -> Option<&str> {
    line.get("message")?.as_str()
}

fn line_timestamp(line: &serde_json::Value) -> Option<Timestamp> {
    let raw = line.get("timestamp")?.as_str()?;
    raw.parse().ok()
}

fn line_command(line: &serde_json::Value) -> Option<String> {
    let spans = line.get("spans")?.as_array()?;
    let invocation = spans.first()?;
    if invocation.get("name")?.as_str()? != INVOCATION_SPAN {
        return None;
    }
    invocation
        .get(COMMAND_FIELD)
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

fn line_status(line: &serde_json::Value) -> Option<String> {
    line.get(STATUS_FIELD)
        .and_then(|value| value.as_u64())
        .map(|status| status.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logging::{log_http_failure, log_http_response, write_test_log};
    use jiff::{ToSpan, Zoned};
    use std::io::Write;
    use std::time::Duration;

    #[test]
    fn aggregate_reads_lines_written_by_the_logger() {
        let temp = tempfile::tempdir().unwrap();
        let today = Zoned::now().date().to_string();
        write_test_log(&temp.path().join(format!("baloma-{today}.log")), || {
            let space = "acme.backlog.jp";
            log_http_response(
                space,
                "GET",
                "/api/v2/issues",
                200,
                Duration::from_millis(5),
            );
            log_http_response(
                space,
                "GET",
                "/api/v2/issues",
                429,
                Duration::from_millis(5),
            );
            log_http_failure(
                space,
                "GET",
                "/api/v2/issues",
                Duration::from_millis(5),
                "timeout",
            );
        });

        let result = aggregate(temp.path(), 24.hours());

        assert_eq!(result.total_requests, 3);
        assert_eq!(result.by_command.get("api"), Some(&3));
        assert_eq!(result.by_status.get("200"), Some(&1));
        assert_eq!(result.by_status.get("429"), Some(&1));
        assert_eq!(result.by_status.get(STATUS_ERROR), Some(&1));
    }

    fn write_log(path: &Path, lines: &[&str]) {
        let mut file = fs::File::create(path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }

    fn http_request_line(timestamp: &str, command: &str, status: u64, message: &str) -> String {
        serde_json::json!({
            "timestamp": timestamp,
            "level": "INFO",
            "spans": [{"name": "invocation", "id": "a1b2c3d4", "command": command}],
            "target": "baloma::client",
            "message": message,
            "method": "GET",
            "path": "/api/v2/issues",
            "status": status,
            "elapsed_ms": 120,
        })
        .to_string()
    }

    #[test]
    fn aggregate_counts_requests_by_command_and_status() {
        let temp = tempfile::tempdir().unwrap();
        let today = Zoned::now().date().to_string();
        let log_path = temp.path().join(format!("baloma-{today}.log"));
        let ts = Zoned::now().timestamp().to_string();

        write_log(
            &log_path,
            &[
                &http_request_line(&ts, "issue list", 200, HTTP_REQUEST_MESSAGE),
                &http_request_line(&ts, "issue list", 429, HTTP_REQUEST_MESSAGE),
                &http_request_line(&ts, "auth status", 200, HTTP_REQUEST_MESSAGE),
                &http_request_line(&ts, "api", 0, HTTP_REQUEST_FAILED_MESSAGE),
            ],
        );

        let result = aggregate(temp.path(), 24.hours());

        assert_eq!(result.total_requests, 4);
        assert_eq!(result.by_command.get("issue list"), Some(&2));
        assert_eq!(result.by_command.get("auth status"), Some(&1));
        assert_eq!(result.by_command.get("api"), Some(&1));
        assert_eq!(result.by_status.get("200"), Some(&2));
        assert_eq!(result.by_status.get("429"), Some(&1));
        assert_eq!(result.by_status.get(STATUS_ERROR), Some(&1));
    }

    #[test]
    fn aggregate_filters_by_timestamp() {
        let temp = tempfile::tempdir().unwrap();
        let today = Zoned::now().date().to_string();
        let log_path = temp.path().join(format!("baloma-{today}.log"));
        let old_ts = (Zoned::now() - 48.hours()).timestamp().to_string();
        let recent_ts = Zoned::now().timestamp().to_string();

        write_log(
            &log_path,
            &[
                &http_request_line(&old_ts, "issue list", 200, HTTP_REQUEST_MESSAGE),
                &http_request_line(&recent_ts, "issue list", 200, HTTP_REQUEST_MESSAGE),
            ],
        );

        let result = aggregate(temp.path(), 24.hours());

        assert_eq!(result.total_requests, 1);
        assert_eq!(result.by_command.get("issue list"), Some(&1));
    }

    #[test]
    fn aggregate_skips_unparseable_lines() {
        let temp = tempfile::tempdir().unwrap();
        let today = Zoned::now().date().to_string();
        let log_path = temp.path().join(format!("baloma-{today}.log"));
        let ts = Zoned::now().timestamp().to_string();

        write_log(
            &log_path,
            &[
                "not json",
                &http_request_line(&ts, "issue list", 200, HTTP_REQUEST_MESSAGE),
                r#"{"timestamp":"#,
            ],
        );

        let result = aggregate(temp.path(), 24.hours());

        assert_eq!(result.total_requests, 1);
    }

    #[test]
    fn aggregate_returns_empty_when_no_logs() {
        let temp = tempfile::tempdir().unwrap();
        let result = aggregate(temp.path(), 24.hours());
        assert_eq!(result, StatsResult::empty());
    }

    #[test]
    fn aggregate_skips_non_http_lines() {
        let temp = tempfile::tempdir().unwrap();
        let today = Zoned::now().date().to_string();
        let log_path = temp.path().join(format!("baloma-{today}.log"));
        let ts = Zoned::now().timestamp().to_string();

        write_log(
            &log_path,
            &[&serde_json::json!({
                "timestamp": ts,
                "level": "INFO",
                "message": "starting",
            })
            .to_string()],
        );

        let result = aggregate(temp.path(), 24.hours());
        assert_eq!(result.total_requests, 0);
    }
}
