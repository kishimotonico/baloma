//! Backlog のプロジェクトキー(`MYAPP` 形式)の検証済み型。
//!
//! 文法は [`crate::issue_key`] の課題キーのプロジェクトキー部分と、
//! [`crate::permission`] の `[permissions]` 個別設定キーで別々に実装されていたため、
//! ここに一本化する。数値 ID での指定は受け付けない(先頭は英字必須)。
//! Backlog の API は数値のプロジェクト ID もキーとして解決してしまうため、数値を
//! 素通しすると `[permissions]` の個別設定をプロジェクト ID で迂回できてしまう。
//!
//! CLI の `--project` や `default_project` は小文字入力を大文字化して受け付ける
//! ([`ProjectKey::parse_relaxed`])。一方、設定ファイルの `[permissions]` の
//! 個別設定キーは元の綴りがすでに大文字であることを要求する
//! ([`ProjectKey::parse_strict`])。

use std::fmt;
use std::str::FromStr;

/// 検証済み・大文字正規化済みのプロジェクトキー。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ProjectKey(String);

impl ProjectKey {
    /// 英字で始まり、英字・数字・`_` からなる入力を受け付け、大文字化して保持する。
    /// CLI の `--project` や `default_project` のように、小文字入力も許す場所に使う。
    pub(crate) fn parse_relaxed(s: &str) -> Result<Self, ProjectKeyParseError> {
        if !has_valid_grammar(s, false) {
            return Err(ProjectKeyParseError(s.to_string()));
        }
        Ok(Self(s.to_ascii_uppercase()))
    }

    /// 大文字化せず、元の綴りがすでに英大文字で始まり英大文字・数字・`_` からなることを
    /// 要求する。設定ファイルの `[permissions]` の個別設定キーに使う。
    pub(crate) fn parse_strict(s: &str) -> Result<Self, ProjectKeyParseError> {
        if !has_valid_grammar(s, true) {
            return Err(ProjectKeyParseError(s.to_string()));
        }
        Ok(Self(s.to_string()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// プロジェクトキーの文法(数字始まりを拒否するため、大文字化前後どちらでも共有する)。
/// `require_uppercase` が true なら英大文字のみ、false なら英字全般(大文字化前提)を許す。
fn has_valid_grammar(s: &str, require_uppercase: bool) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let first_ok = if require_uppercase {
        first.is_ascii_uppercase()
    } else {
        first.is_ascii_alphabetic()
    };
    if !first_ok {
        return false;
    }
    chars.all(|c| {
        if require_uppercase {
            c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'
        } else {
            c.is_ascii_alphanumeric() || c == '_'
        }
    })
}

impl fmt::Display for ProjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `ProjectKey::parse_relaxed` / `parse_strict` の失敗を表すエラー。
/// `std::error::Error` を実装するため、clap の value_parser がそのまま
/// `FromStr::Err` から推論できる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectKeyParseError(String);

impl fmt::Display for ProjectKeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "不正なプロジェクトキーです: {}", self.0)
    }
}

impl std::error::Error for ProjectKeyParseError {}

/// `--project` の value_parser に使う。CLI 入力は大文字化して受け付ける。
impl FromStr for ProjectKey {
    type Err = ProjectKeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_relaxed(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_relaxed_uppercases_lowercase_input() {
        let key = ProjectKey::parse_relaxed("myapp").unwrap();
        assert_eq!(key.as_str(), "MYAPP");
        assert_eq!(key.to_string(), "MYAPP");
    }

    #[test]
    fn parse_relaxed_accepts_already_uppercase() {
        let key = ProjectKey::parse_relaxed("MYAPP").unwrap();
        assert_eq!(key.as_str(), "MYAPP");
    }

    #[test]
    fn parse_relaxed_accepts_digits_and_underscore_after_first_char() {
        let key = ProjectKey::parse_relaxed("my_app1").unwrap();
        assert_eq!(key.as_str(), "MY_APP1");
    }

    #[test]
    fn parse_relaxed_rejects_numeric_only() {
        // 数値のプロジェクト ID で個別設定を迂回できないよう、数字始まりは拒否する
        assert!(ProjectKey::parse_relaxed("123").is_err());
    }

    #[test]
    fn parse_relaxed_rejects_digit_first_char() {
        assert!(ProjectKey::parse_relaxed("1app").is_err());
    }

    #[test]
    fn parse_relaxed_rejects_empty() {
        assert!(ProjectKey::parse_relaxed("").is_err());
    }

    #[test]
    fn parse_relaxed_rejects_non_ascii() {
        assert!(ProjectKey::parse_relaxed("課題").is_err());
    }

    #[test]
    fn parse_relaxed_rejects_hyphen() {
        assert!(ProjectKey::parse_relaxed("MY-APP").is_err());
    }

    #[test]
    fn parse_strict_accepts_uppercase() {
        let key = ProjectKey::parse_strict("MYAPP").unwrap();
        assert_eq!(key.as_str(), "MYAPP");
    }

    #[test]
    fn parse_strict_rejects_lowercase() {
        assert!(ProjectKey::parse_strict("myapp").is_err());
        assert!(ProjectKey::parse_strict("Myapp").is_err());
    }

    #[test]
    fn parse_strict_rejects_numeric_only() {
        assert!(ProjectKey::parse_strict("123").is_err());
    }

    #[test]
    fn from_str_matches_parse_relaxed() {
        let key: ProjectKey = "myapp".parse().unwrap();
        assert_eq!(key.as_str(), "MYAPP");
    }

    #[test]
    fn ord_matches_string_ordering() {
        let a = ProjectKey::parse_relaxed("AAA").unwrap();
        let b = ProjectKey::parse_relaxed("BBB").unwrap();
        assert!(a < b);
    }
}
