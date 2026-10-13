use clap::Args;
use jiff::{Span, ToSpan};

use crate::environment::Environment;
use crate::error::BalomaError;
use crate::output::{Output, OutputFormat};
use crate::stats;

#[derive(Args)]
#[command(about = "API リクエストログを集計する")]
pub struct StatsArgs {
    /// 集計する期間(既定: 24h)
    #[arg(long, value_name = "期間")]
    pub since: Option<String>,
}

pub fn run(args: StatsArgs, env: &Environment, output: &Output) -> Result<(), BalomaError> {
    let since = parse_since(args.since.as_deref())?;
    let result = match &env.paths.log_dir {
        Some(dir) => stats::aggregate(dir, since),
        None => stats::StatsResult::empty(),
    };

    match output.format() {
        OutputFormat::Text => output.write_stats_text(&result),
        OutputFormat::Json => output.write_json_data(&result),
    }
}

fn parse_since(since: Option<&str>) -> Result<Span, BalomaError> {
    let Some(value) = since else {
        return Ok(24.hours());
    };
    let invalid = || {
        BalomaError::invalid_request(
            format!("期間の書式が不正です: {value}"),
            Some("7d、24h、90m などの正の期間で指定してください".to_string()),
        )
    };
    let span = value.parse::<Span>().map_err(|_| invalid())?;
    // 負やゼロの期間は集計開始が未来になり、空の集計を正常終了で返してしまう
    if span.is_negative() || span.is_zero() {
        return Err(invalid());
    }
    Ok(span)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ヘルプで案内する書き方が jiff のパーサで通ることを固定する。
    /// ここが外れると集計対象が黙って0件になる
    #[test]
    fn parse_since_accepts_documented_formats() {
        assert_eq!(parse_since(None).unwrap().fieldwise(), 24.hours());
        assert_eq!(parse_since(Some("7d")).unwrap().fieldwise(), 7.days());
        assert_eq!(parse_since(Some("24h")).unwrap().fieldwise(), 24.hours());
        assert_eq!(parse_since(Some("90m")).unwrap().fieldwise(), 90.minutes());
        assert!(parse_since(Some("not-a-duration")).is_err());
    }

    #[test]
    fn parse_since_rejects_non_positive_spans() {
        assert!(parse_since(Some("-1d")).is_err());
        assert!(parse_since(Some("0h")).is_err());
    }
}
