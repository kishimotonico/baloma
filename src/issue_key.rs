use std::fmt;
use std::str::FromStr;

use crate::error::BalomaError;

const ISSUE_KEY_FORMAT_HINT: &str = "PROJ-123 のような形式で指定してください";

/// Backlog の課題キー(`PROJ-123` 形式)。
///
/// `FromStr` で書式を検証してから保持するため、CLI の引数や service の入口で
/// 一度パースすれば、以降 client まで再検証なしに持ち回せる。プロジェクトキーは
/// 大文字に正規化して保持する(小文字入力も受け付ける)。数値 ID での指定は
/// 仕様上受け付けない。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IssueKey {
    project_key: String,
    number: u64,
}

impl IssueKey {
    /// この課題が属するプロジェクトのキー(大文字に正規化済み)。
    pub fn project_key(&self) -> &str {
        &self.project_key
    }

    pub fn number(&self) -> u64 {
        self.number
    }
}

impl fmt::Display for IssueKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.project_key, self.number)
    }
}

/// `IssueKey::from_str` の失敗を表すエラー。`std::error::Error` を実装するため、
/// clap の value_parser がそのまま `FromStr::Err` から推論できる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueKeyParseError {
    message: String,
    hint: String,
}

impl fmt::Display for IssueKeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.message, self.hint)
    }
}

impl std::error::Error for IssueKeyParseError {}

impl From<IssueKeyParseError> for BalomaError {
    fn from(err: IssueKeyParseError) -> Self {
        BalomaError::invalid_request(err.message, Some(err.hint))
    }
}

fn format_error(issue_key: &str) -> IssueKeyParseError {
    IssueKeyParseError {
        message: format!("課題キーの書式が不正です: {issue_key}"),
        hint: ISSUE_KEY_FORMAT_HINT.to_string(),
    }
}

impl FromStr for IssueKey {
    type Err = IssueKeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse(s).ok_or_else(|| format_error(s))
    }
}

/// `<プロジェクトキー>-<番号>` を検証する。プロジェクトキーは英字で始まり、
/// 英字・数字・`_` からなる(小文字は大文字に正規化)。番号は 1 以上の整数。
fn parse(s: &str) -> Option<IssueKey> {
    let (project, number) = s.rsplit_once('-')?;
    if project.is_empty() || number.is_empty() {
        return None;
    }

    let mut chars = project.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }

    let number: u64 = number.parse().ok()?;
    if number == 0 {
        return None;
    }

    Some(IssueKey {
        project_key: project.to_ascii_uppercase(),
        number,
    })
}

/// `--parent` のように、課題キーの指定と「空文字でクリア」を両方受け付ける引数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClearableIssueKey {
    /// 空文字が指定された(クリア指定)。
    Clear,
    Key(IssueKey),
}

impl FromStr for ClearableIssueKey {
    type Err = IssueKeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() {
            Ok(ClearableIssueKey::Clear)
        } else {
            IssueKey::from_str(s).map(ClearableIssueKey::Key)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_key() {
        let key: IssueKey = "PROJ-123".parse().unwrap();
        assert_eq!(key.project_key(), "PROJ");
        assert_eq!(key.number(), 123);
        assert_eq!(key.to_string(), "PROJ-123");
    }

    #[test]
    fn normalizes_lowercase_project_key() {
        let key: IssueKey = "proj-123".parse().unwrap();
        assert_eq!(key.project_key(), "PROJ");
        assert_eq!(key.to_string(), "PROJ-123");
    }

    #[test]
    fn rejects_path_traversal() {
        let err = "../x".parse::<IssueKey>().unwrap_err();
        assert!(err.to_string().contains("課題キーの書式が不正です"));
    }

    #[test]
    fn rejects_zero_number() {
        assert!("PROJ-0".parse::<IssueKey>().is_err());
    }

    #[test]
    fn rejects_missing_number() {
        assert!("PROJ-".parse::<IssueKey>().is_err());
    }

    #[test]
    fn rejects_numeric_id_only() {
        assert!("123".parse::<IssueKey>().is_err());
    }

    #[test]
    fn rejects_non_ascii_project_key() {
        assert!("課題-1".parse::<IssueKey>().is_err());
    }

    #[test]
    fn rejects_extra_path_segment() {
        assert!("PROJ-1/comments".parse::<IssueKey>().is_err());
    }

    #[test]
    fn rejects_empty_string() {
        assert!("".parse::<IssueKey>().is_err());
    }

    #[test]
    fn rejects_dash_within_project_key() {
        assert!("PROJ-1-2".parse::<IssueKey>().is_err());
    }

    #[test]
    fn error_converts_to_baloma_error_with_hint() {
        let err = "invalid".parse::<IssueKey>().unwrap_err();
        let baloma_err: BalomaError = err.into();
        assert_eq!(baloma_err.message, "課題キーの書式が不正です: invalid");
        assert_eq!(
            baloma_err.hint.as_deref(),
            Some("PROJ-123 のような形式で指定してください")
        );
    }

    #[test]
    fn clearable_issue_key_accepts_empty_as_clear() {
        assert_eq!(
            "".parse::<ClearableIssueKey>().unwrap(),
            ClearableIssueKey::Clear
        );
    }

    #[test]
    fn clearable_issue_key_accepts_valid_key() {
        let parsed = "PROJ-1".parse::<ClearableIssueKey>().unwrap();
        assert_eq!(parsed, ClearableIssueKey::Key("PROJ-1".parse().unwrap()));
    }

    #[test]
    fn clearable_issue_key_rejects_invalid_key() {
        assert!("../x".parse::<ClearableIssueKey>().is_err());
    }
}
