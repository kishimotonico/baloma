use std::fmt;
use std::str::FromStr;

use crate::error::BalomaError;
use crate::project_key::ProjectKey;

const ISSUE_KEY_FORMAT_HINT: &str = "PROJ-123 のような形式で指定してください";

/// Backlog の課題キー(`PROJ-123` 形式)。
///
/// `FromStr` で書式を検証してから保持するため、CLI の引数や service の入口で
/// 一度パースすれば、以降 client まで再検証なしに持ち回せる。プロジェクトキーは
/// 大文字に正規化して保持する(小文字入力も受け付ける)。数値 ID での指定は
/// 仕様上受け付けない。
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct IssueKey {
    project_key: ProjectKey,
    number: u64,
}

impl IssueKey {
    /// この課題が属するプロジェクトのキー(大文字に正規化済み)。
    pub(crate) fn project_key(&self) -> &ProjectKey {
        &self.project_key
    }

    /// 課題の画面の URL。`space_url` 末尾のスラッシュは取り除く。
    pub(crate) fn url(&self, space_url: &str) -> String {
        format!("{}/view/{self}", space_url.trim_end_matches('/'))
    }

    /// コメントのパーマリンク。
    pub(crate) fn comment_url(&self, space_url: &str, comment_id: u64) -> String {
        format!("{}#comment-{comment_id}", self.url(space_url))
    }

    #[cfg(test)]
    pub(crate) fn number(&self) -> u64 {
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

impl TryFrom<String> for IssueKey {
    type Error = IssueKeyParseError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

/// `<プロジェクトキー>-<番号>` を検証する。プロジェクトキーの文法は
/// [`ProjectKey::parse_relaxed`] に委ねる(小文字は大文字に正規化)。番号は 1 以上の整数。
fn parse(s: &str) -> Option<IssueKey> {
    let (project, number) = s.rsplit_once('-')?;
    if number.is_empty() {
        return None;
    }

    let project_key = ProjectKey::parse_relaxed(project).ok()?;

    let number: u64 = number.parse().ok()?;
    if number == 0 {
        return None;
    }

    Some(IssueKey {
        project_key,
        number,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_key() {
        let key: IssueKey = "PROJ-123".parse().unwrap();
        assert_eq!(key.project_key().as_str(), "PROJ");
        assert_eq!(key.number(), 123);
        assert_eq!(key.to_string(), "PROJ-123");
    }

    #[test]
    fn normalizes_lowercase_project_key() {
        let key: IssueKey = "proj-123".parse().unwrap();
        assert_eq!(key.project_key().as_str(), "PROJ");
        assert_eq!(key.to_string(), "PROJ-123");
    }

    #[test]
    fn builds_urls_without_double_slash() {
        let key: IssueKey = "PROJ-123".parse().unwrap();
        assert_eq!(
            key.url("https://example.backlog.com/"),
            "https://example.backlog.com/view/PROJ-123"
        );
        assert_eq!(
            key.comment_url("https://example.backlog.com/", 45),
            "https://example.backlog.com/view/PROJ-123#comment-45"
        );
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
}
