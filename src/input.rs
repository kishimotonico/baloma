//! 書式を検証してから保持する入力値。CLI の引数で一度パースすれば、service・client まで
//! 再検証なしに持ち回せる。`FromStr` を実装しているので clap の value_parser にそのまま使える。

use std::fmt;
use std::str::FromStr;

/// 入力値の書式エラー。clap の value_parser が `FromStr::Err` から推論できるよう
/// `std::error::Error` を実装する
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputParseError {
    message: String,
    hint: &'static str,
}

impl InputParseError {
    pub(crate) fn new(message: String, hint: &'static str) -> Self {
        Self { message, hint }
    }
}

impl fmt::Display for InputParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.message, self.hint)
    }
}

impl std::error::Error for InputParseError {}

/// API が1回に返す件数の上限
pub(crate) const MAX_COUNT: u32 = 100;

/// 一覧で1回に取得する件数(1〜`MAX_COUNT`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Count(u32);

impl Count {
    pub(crate) const DEFAULT: Self = Self(20);

    pub(crate) fn get(self) -> u32 {
        self.0
    }
}

impl FromStr for Count {
    type Err = InputParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.parse::<u32>() {
            Ok(count) if (1..=MAX_COUNT).contains(&count) => Ok(Self(count)),
            _ => Err(InputParseError::new(
                format!("取得件数が不正です: {s}"),
                "1〜100 の整数で指定してください",
            )),
        }
    }
}

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// 値の設定か、空文字によるクリアの指定
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Clearable<T> {
    Clear,
    Set(T),
}

impl<T> Clearable<T> {
    /// 設定する値。クリアなら `None`
    pub(crate) fn as_set(&self) -> Option<&T> {
        match self {
            Self::Clear => None,
            Self::Set(value) => Some(value),
        }
    }
}

impl<T: FromStr> FromStr for Clearable<T> {
    type Err = T::Err;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() {
            Ok(Self::Clear)
        } else {
            s.parse().map(Self::Set)
        }
    }
}

/// `yyyy-MM-dd` 形式の日付。入力の表記のまま送る
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Date(String);

impl FromStr for Date {
    type Err = InputParseError;

    /// API は yyyy-MM-dd の桁数どおりを要求する。strptime は `2026-9-30` のような
    /// ゼロ埋めなしも通すため、長さで先に弾く。
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() == 10 && jiff::civil::Date::strptime("%Y-%m-%d", s).is_ok() {
            Ok(Self(s.to_string()))
        } else {
            Err(InputParseError::new(
                format!("日付の書式が不正です: {s}"),
                "yyyy-MM-dd 形式で指定してください(例: 2026-09-30)",
            ))
        }
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 時間数(小数可、有限の数値)。入力の表記のまま送る
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hours(String);

impl FromStr for Hours {
    type Err = InputParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.parse::<f64>().is_ok_and(f64::is_finite) {
            Ok(Self(s.to_string()))
        } else {
            Err(InputParseError::new(
                format!("時間は数値で指定してください: {s}"),
                "時間数を指定してください(例: 2.5)",
            ))
        }
    }
}

impl fmt::Display for Hours {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issue_key::IssueKey;

    #[test]
    fn clearable_accepts_empty_as_clear() {
        assert_eq!("".parse::<Clearable<IssueKey>>().unwrap(), Clearable::Clear);
    }

    #[test]
    fn clearable_parses_value() {
        let parsed = "PROJ-1".parse::<Clearable<IssueKey>>().unwrap();
        assert_eq!(parsed, Clearable::Set("PROJ-1".parse().unwrap()));
    }

    #[test]
    fn clearable_keeps_inner_error() {
        assert!("../x".parse::<Clearable<IssueKey>>().is_err());
    }

    #[test]
    fn date_requires_zero_padded_ymd() {
        assert_eq!(
            "2026-09-30".parse::<Date>().unwrap().to_string(),
            "2026-09-30"
        );
        let err = "2026-9-30".parse::<Date>().unwrap_err();
        assert_eq!(
            err.to_string(),
            "日付の書式が不正です: 2026-9-30(yyyy-MM-dd 形式で指定してください(例: 2026-09-30))"
        );
        assert!("2026-02-30".parse::<Date>().is_err());
    }

    #[test]
    fn hours_accepts_finite_numbers_only() {
        assert_eq!("2.5".parse::<Hours>().unwrap().to_string(), "2.5");
        assert!("abc".parse::<Hours>().is_err());
        assert!("inf".parse::<Hours>().is_err());
        assert!("NaN".parse::<Hours>().is_err());
    }
}
