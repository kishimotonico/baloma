use clap::Args;
use jiff::{Span, ToSpan};

use super::CLI_HELP_TEMPLATE;
use crate::error::BalomaError;
use crate::logging;
use crate::output::{Output, OutputFormat};
use crate::stats;

#[derive(Args)]
#[command(
    about = "API リクエストログを集計する",
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション"
)]
pub struct StatsArgs {
    /// 集計する期間(既定: 24h)
    #[arg(long, value_name = "期間")]
    pub since: Option<String>,
}

pub async fn run(args: StatsArgs, format: OutputFormat) -> Result<i32, BalomaError> {
    let since = parse_since(args.since.as_deref())?;
    let result = match logging::log_dir() {
        Some(dir) => stats::aggregate(&dir, since),
        None => stats::StatsResult::empty(),
    };

    let output = Output::new(format);
    match format {
        OutputFormat::Text => output.write_stats_text(&result),
        OutputFormat::Json => output.write_json_data(&result),
    }?;
    Ok(0)
}

fn parse_since(since: Option<&str>) -> Result<Span, BalomaError> {
    match since {
        Some(value) => value.parse::<Span>().map_err(|_| {
            BalomaError::invalid_request(
                format!("期間の書式が不正です: {value}"),
                Some("7d、24h、90m などの形式で指定してください".to_string()),
            )
        }),
        None => Ok(24.hours()),
    }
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
}
