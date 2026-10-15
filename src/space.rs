//! スペースを指すホスト。正規化はここ1か所だけで行い、設定・キャッシュ・ログで同じ値を使う。

use std::fmt;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use url::Url;

use crate::error::BalomaError;

/// 正規化済みのスペースのホスト。小文字で、443 以外のポートは `host:port`(例: `acme.backlog.jp`)。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct SpaceHost(String);

impl SpaceHost {
    /// 設定ファイルのキー用。正規化済みの形だけを受け付け、そうでなければ正規化した形を案内する。
    pub(crate) fn parse_config(value: &str) -> Result<Self, BalomaError> {
        let host = Self::parse_input(value).map_err(|_| {
            BalomaError::config_invalid_with_hint(
                format!("スペースのホストの書き方が不正です: {value}"),
                "正規化したホスト名(例: acme.backlog.jp)で書いてください",
            )
        })?;
        if host.0 == value {
            Ok(host)
        } else {
            Err(BalomaError::config_invalid_with_hint(
                format!("スペースのホストが正規化された形ではありません: {value}"),
                format!("{host} と書いてください"),
            ))
        }
    }

    /// `auth login` の URL・環境変数・`--space` 用。`https://Acme.backlog.jp/` のような URL の形も受け付けて正規化する。
    pub(crate) fn parse_input(value: &str) -> Result<Self, BalomaError> {
        let trimmed = value.trim();
        let invalid = |reason: &str| {
            BalomaError::config_invalid_with_hint(
                format!("スペースの指定が不正です: {value}"),
                format!(
                    "{reason}。acme.backlog.jp や https://acme.backlog.jp の形で指定してください"
                ),
            )
        };
        if trimmed.is_empty() {
            return Err(invalid("空です"));
        }

        if trimmed.contains('\\') {
            return Err(invalid("バックスラッシュは含められません"));
        }
        if trimmed.starts_with("//") {
            return Err(invalid("// で始まる形は使えません"));
        }

        let candidate = match trimmed.split_once("://") {
            Some((scheme, _)) if scheme.eq_ignore_ascii_case("https") => trimmed.to_string(),
            Some((scheme, _)) if scheme.eq_ignore_ascii_case("http") => {
                return Err(invalid("http:// は使えません。接続は https 固定です"));
            }
            Some(_) => return Err(invalid("https:// 以外のスキームは使えません")),
            None => format!("https://{trimmed}"),
        };
        let url = Url::parse(&candidate).map_err(|_| invalid("URL として解釈できません"))?;

        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid("ユーザー名やパスワードは含められません"));
        }
        if url.query().is_some() {
            return Err(invalid("クエリ文字列は含められません"));
        }
        if url.fragment().is_some() {
            return Err(invalid("フラグメントは含められません"));
        }
        if !matches!(url.path(), "" | "/") {
            return Err(invalid("パスは含められません"));
        }

        if url.port() == Some(0) {
            return Err(invalid("ポート 0 は使えません"));
        }
        let name = url
            .host_str()
            .map(|host| host.strip_suffix('.').unwrap_or(host))
            .filter(|host| !host.is_empty())
            .ok_or_else(|| invalid("ホスト名がありません"))?;
        if name.split('.').any(str::is_empty) {
            return Err(invalid("空のラベルがあります"));
        }
        // 既定ポート(443)のときは port() が None を返すので、そのまま省ける
        Ok(Self(match url.port() {
            Some(port) => format!("{name}:{port}"),
            None => name.to_string(),
        }))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn base_url(&self) -> String {
        format!("https://{}", self.0)
    }

    /// ファイル名・ディレクトリ名に使える形。英数字・`.`・`-` 以外(ポートの `:` など)を
    /// パーセントエンコードする。ホストごとに別の名前になる。
    pub(crate) fn file_name_component(&self) -> String {
        const UNSAFE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'.').remove(b'-');
        utf8_percent_encode(&self.0, UNSAFE).to_string()
    }
}

impl fmt::Display for SpaceHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(value: &str) -> String {
        SpaceHost::parse_input(value).unwrap().to_string()
    }

    #[test]
    fn parse_input_normalizes_urls_and_hosts() {
        for (value, expected) in [
            ("acme.backlog.jp", "acme.backlog.jp"),
            ("Acme.Backlog.JP", "acme.backlog.jp"),
            ("https://acme.backlog.jp", "acme.backlog.jp"),
            ("https://Acme.backlog.jp/", "acme.backlog.jp"),
            ("  https://acme.backlog.jp  ", "acme.backlog.jp"),
            ("HTTPS://Acme.backlog.jp", "acme.backlog.jp"),
            ("https://acme.backlog.jp:443", "acme.backlog.jp"),
            ("acme.backlog.jp.", "acme.backlog.jp"),
            ("https://acme.backlog.jp./", "acme.backlog.jp"),
            ("backlog.example.com:8443", "backlog.example.com:8443"),
            (
                "https://backlog.example.com:8443/",
                "backlog.example.com:8443",
            ),
            ("https://127.0.0.1:8443", "127.0.0.1:8443"),
        ] {
            assert_eq!(input(value), expected, "{value}");
        }
    }

    #[test]
    fn parse_input_converts_idn_to_punycode() {
        assert_eq!(input("https://日本語.jp"), "xn--wgv71a119e.jp");
    }

    #[test]
    fn parse_input_rejects_invalid_values() {
        for value in [
            "",
            "   ",
            "https://",
            "http://acme.backlog.jp",
            "ftp://acme.backlog.jp",
            "https://user:pass@acme.backlog.jp",
            "https://acme.backlog.jp?apiKey=leak",
            "https://acme.backlog.jp#frag",
            "https://acme.backlog.jp/view/PROJ-1",
            "https://ex ample.backlog.jp",
            "not a url",
            "acme.backlog.jp:0",
            "https://acme.backlog.jp:0",
            ".acme.backlog.jp",
            "acme..backlog.jp",
            "acme.backlog.jp..",
            "https://acme.backlog.jp../",
            "//acme.backlog.jp",
            "https:\\\\acme.backlog.jp",
            "acme.backlog.jp\\view",
        ] {
            assert!(
                SpaceHost::parse_input(value).is_err(),
                "受け入れてはいけない値を受け入れた: {value:?}"
            );
        }
    }

    #[test]
    fn parse_input_explains_that_http_is_not_supported() {
        for value in ["http://acme.backlog.jp", "HTTP://acme.backlog.jp"] {
            let error = SpaceHost::parse_input(value).unwrap_err();
            assert!(error.hint.unwrap().contains("https 固定"), "{value}");
        }
    }

    #[test]
    fn parse_config_accepts_only_normalized_hosts() {
        for value in [
            "acme.backlog.jp",
            "backlog.example.com:8443",
            "xn--wgv71a119e.jp",
        ] {
            assert_eq!(SpaceHost::parse_config(value).unwrap().to_string(), value);
        }
    }

    #[test]
    fn parse_config_suggests_the_normalized_form() {
        for (value, expected) in [
            ("Acme.backlog.jp", "acme.backlog.jp"),
            ("https://acme.backlog.jp", "acme.backlog.jp"),
            ("acme.backlog.jp:443", "acme.backlog.jp"),
            ("acme.backlog.jp.", "acme.backlog.jp"),
            ("日本語.jp", "xn--wgv71a119e.jp"),
        ] {
            let error = SpaceHost::parse_config(value).unwrap_err();
            assert_eq!(error.code(), "config_invalid", "{value}");
            assert!(error.message.contains(value), "{value}: {}", error.message);
            assert_eq!(
                error.hint.as_deref(),
                Some(format!("{expected} と書いてください").as_str()),
                "{value}"
            );
        }
    }

    #[test]
    fn parse_config_rejects_unnormalizable_values() {
        for value in [
            "http://acme.backlog.jp",
            "acme.backlog.jp/view",
            "user@acme.backlog.jp",
            "",
            "acme.backlog.jp:0",
            ".acme.backlog.jp",
            "acme..backlog.jp",
            "acme.backlog.jp..",
            "//acme.backlog.jp",
            "acme.backlog.jp\\view",
        ] {
            let error = SpaceHost::parse_config(value).unwrap_err();
            assert_eq!(error.code(), "config_invalid", "{value}");
            assert_eq!(
                error.hint.as_deref(),
                Some("正規化したホスト名(例: acme.backlog.jp)で書いてください"),
                "{value}"
            );
        }
    }

    #[test]
    fn base_url_is_always_https() {
        let host = SpaceHost::parse_input("backlog.example.com:8443").unwrap();
        assert_eq!(host.base_url(), "https://backlog.example.com:8443");
    }

    #[test]
    fn file_name_component_encodes_unsafe_characters() {
        let name = |value: &str| SpaceHost::parse_input(value).unwrap().file_name_component();
        assert_eq!(name("acme.backlog.jp"), "acme.backlog.jp");
        assert_eq!(name("my-space01.backlog.com"), "my-space01.backlog.com");
        assert_eq!(
            name("backlog.example.com:8443"),
            "backlog.example.com%3A8443"
        );
        assert_eq!(name("backlog_8443"), "backlog%5F8443");
        assert_eq!(name("https://[::1]:8443"), "%5B%3A%3A1%5D%3A8443");
        assert_ne!(name("backlog:8443"), name("backlog_8443"));
    }
}
