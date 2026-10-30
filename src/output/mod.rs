//! CLI の表示層。結果は stdout、診断情報は stderr に出す。
//! テキストの行は text、`--json` の `data` の型は json で組み立てる。

pub(crate) mod json;
pub(crate) mod text;

use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;

use crate::client::RateLimitNotice;
use crate::config::ConfigSource;
use crate::error::{ApiSubError, BalomaError};
use crate::models::User;
use crate::service::ApiResponse;
use crate::space::SpaceHost;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
}

impl OutputFormat {
    pub(crate) fn from_json_flag(json: bool) -> Self {
        if json { Self::Json } else { Self::Text }
    }
}

/// `auth status` の1スペース分。ユーザーを取得できなかったときはそのエラー。
pub(crate) struct SpaceStatus {
    pub host: SpaceHost,
    pub source: ConfigSource,
    pub usable_in: Option<Vec<PathBuf>>,
    pub usable_here: bool,
    pub user: Result<User, BalomaError>,
}

/// `--json` の `meta`。一覧系は件数を、ページングするものは続きの有無も入れる
#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    space: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_more: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    omitted_count: Option<usize>,
}

impl Meta {
    pub(crate) fn none() -> Self {
        Self::default()
    }

    pub(crate) fn count(count: usize) -> Self {
        Self {
            count: Some(count),
            ..Self::default()
        }
    }

    pub(crate) fn page(count: usize, has_more: bool) -> Self {
        Self {
            count: Some(count),
            has_more: Some(has_more),
            ..Self::default()
        }
    }

    /// 既定の表示から省いた件数を加える
    pub(crate) fn omitted(self, count: usize) -> Self {
        Self {
            omitted_count: Some(count),
            ..self
        }
    }

    /// 対象スペースのホストを加える。スペースが定まらない結果には付けない
    pub(crate) fn in_space(self, space: Option<&SpaceHost>) -> Self {
        Self {
            space: space.map(ToString::to_string),
            ..self
        }
    }
}

#[derive(Serialize)]
struct SuccessEnvelope<T: Serialize> {
    data: T,
    meta: Meta,
}

#[derive(Serialize)]
struct ErrorEnvelope<'a> {
    error: ErrorBody<'a>,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    errors: Option<&'a [ApiSubError]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<&'a serde_json::Value>,
}

/// stdout へ1行書き出す。`baloma issue list | head` のように読み手が先に閉じた場合、
/// `println!` はパニックするため、SIGPIPE 相当として静かに終了する。
fn write_stdout_line(line: &str) -> Result<(), BalomaError> {
    use std::io::Write;

    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    map_stdout_result(writeln!(handle, "{line}"))
}

/// ANSI の装飾付きの行を stdout へ書き出す。端末でないときや `NO_COLOR` のときの
/// 装飾の除去は anstream に任せる。
fn write_styled_stdout_line(line: &str) -> Result<(), BalomaError> {
    use std::io::Write;

    let stdout = anstream::stdout();
    let mut handle = stdout.lock();
    map_stdout_result(writeln!(handle, "{line}"))
}

/// stdout へバイト列を書き出す。BrokenPipe は静かに終了する。
fn write_stdout_bytes(bytes: &[u8]) -> Result<(), BalomaError> {
    use std::io::Write;

    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    map_stdout_result(handle.write_all(bytes))
}

fn map_stdout_result(result: std::io::Result<()>) -> Result<(), BalomaError> {
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Err(BalomaError::broken_pipe()),
        Err(e) => Err(BalomaError::internal_error(format!(
            "標準出力への書き込みに失敗しました: {e}"
        ))),
    }
}

#[derive(Clone)]
pub struct Output {
    format: OutputFormat,
}

impl Output {
    pub fn new(format: OutputFormat) -> Self {
        Self { format }
    }

    /// コマンドの結果を出す。`--json` なら `data` と `meta` のエンベロープで、
    /// テキストなら `text` の行を出す。使わない側は組み立てない。
    pub(crate) fn write<T: Serialize>(
        &self,
        meta: Meta,
        data: impl FnOnce() -> T,
        text: impl FnOnce() -> Vec<String>,
    ) -> Result<(), BalomaError> {
        self.write_with(meta, data, text, write_stdout_line)
    }

    /// `write` と同じだが、テキストの行に含まれる ANSI の装飾を端末にだけ出す。
    pub(crate) fn write_styled<T: Serialize>(
        &self,
        meta: Meta,
        data: impl FnOnce() -> T,
        text: impl FnOnce() -> Vec<String>,
    ) -> Result<(), BalomaError> {
        self.write_with(meta, data, text, write_styled_stdout_line)
    }

    fn write_with<T: Serialize>(
        &self,
        meta: Meta,
        data: impl FnOnce() -> T,
        text: impl FnOnce() -> Vec<String>,
        write_line: fn(&str) -> Result<(), BalomaError>,
    ) -> Result<(), BalomaError> {
        match self.format {
            OutputFormat::Text => text().iter().try_for_each(|line| write_line(line)),
            OutputFormat::Json => {
                let envelope = SuccessEnvelope { data: data(), meta };
                let json = serde_json::to_string_pretty(&envelope).map_err(|e| {
                    BalomaError::internal_error(format!("JSON の生成に失敗しました: {e}"))
                })?;
                write_stdout_line(&json)
            }
        }
    }

    pub fn write_error(&self, error: &BalomaError) -> Result<(), BalomaError> {
        match self.format {
            OutputFormat::Text => {
                match &error.hint {
                    Some(hint) => eprintln!("エラー: {}({hint})", error.message),
                    None => eprintln!("エラー: {}", error.message),
                }
                if let Some(errors) = &error.errors {
                    for sub in errors {
                        eprintln!("API からの詳細: {}", sub.message);
                    }
                }
                Ok(())
            }
            OutputFormat::Json => {
                let envelope = ErrorEnvelope {
                    error: ErrorBody {
                        code: error.code(),
                        message: &error.message,
                        hint: error.hint.as_deref(),
                        errors: error.errors.as_deref(),
                        details: error.details.as_deref(),
                    },
                };
                let json = serde_json::to_string(&envelope).map_err(|e| {
                    BalomaError::internal_error(format!("JSON の生成に失敗しました: {e}"))
                })?;
                eprintln!("{json}");
                Ok(())
            }
        }
    }

    pub(crate) fn note(&self, message: impl AsRef<str>) {
        eprintln!("{}", message.as_ref());
    }

    /// テキスト出力のときだけ stderr に出す注記。`--json` では meta で伝える内容に使う
    pub(crate) fn text_note(&self, message: impl AsRef<str>) {
        if self.format == OutputFormat::Text {
            self.note(message);
        }
    }

    /// client がレート制限で待機するときに、待機秒数を note として知らせる。
    pub(crate) fn rate_limit_notice(&self) -> RateLimitNotice {
        let output = self.clone();
        Arc::new(move |wait_secs| {
            output.note(format!(
                "レート制限に達しました。{wait_secs} 秒待機して再試行します…"
            ));
        })
    }

    /// ANSI の装飾付きの行を stderr へ書き出す。装飾の除去は anstream に任せる。
    pub(crate) fn note_styled_lines(&self, lines: &[impl AsRef<str>]) {
        use std::io::Write;

        let mut stderr = anstream::stderr().lock();
        for line in lines {
            let _ = writeln!(stderr, "{}", line.as_ref());
        }
    }

    /// api コマンドのレスポンス出力。JSON なら整形して、それ以外は生バイトのまま stdout へ。
    pub(crate) fn write_api_response(&self, response: &ApiResponse) -> Result<(), BalomaError> {
        use std::io::IsTerminal;

        if response.body.is_empty() {
            return Ok(());
        }

        if response.is_json
            && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&response.body)
        {
            let json = serde_json::to_string_pretty(&value).map_err(|e| {
                BalomaError::internal_error(format!("JSON の生成に失敗しました: {e}"))
            })?;
            return write_stdout_line(&json);
        }

        if std::io::stdout().is_terminal() {
            return Err(BalomaError::invalid_request(
                "JSON ではないレスポンスを端末に出力しようとしました",
                Some(
                    "ファイルへリダイレクトしてください(例: baloma api /users/1/icon > icon.png)"
                        .to_string(),
                ),
            ));
        }

        write_stdout_bytes(&response.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_omits_absent_counts() {
        let value = |meta| serde_json::to_value(meta).unwrap();
        assert_eq!(value(Meta::none()), serde_json::json!({}));
        assert_eq!(value(Meta::count(2)), serde_json::json!({"count": 2}));
        assert_eq!(
            value(Meta::page(20, true)),
            serde_json::json!({"count": 20, "hasMore": true})
        );
        let host = SpaceHost::parse_input("acme.backlog.jp").unwrap();
        let meta = Meta::page(20, true).in_space(Some(&host));
        assert_eq!(
            serde_json::to_string(&meta).unwrap(),
            r#"{"space":"acme.backlog.jp","count":20,"hasMore":true}"#
        );
    }
}
