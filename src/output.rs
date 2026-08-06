use serde::Serialize;

use crate::error::{ApiSubError, BalomaError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
}

impl OutputFormat {
    pub fn from_json_flag(json: bool) -> Self {
        if json { Self::Json } else { Self::Text }
    }
}

#[derive(Serialize)]
struct SuccessEnvelope<T: Serialize> {
    data: T,
    meta: serde_json::Value,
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
}

/// stdout へ1行書き出す。`baloma issue list | head` のように読み手が先に閉じた場合、
/// `println!` はパニックするため、SIGPIPE 相当として静かに終了する。
fn write_stdout_line(line: &str) -> Result<(), BalomaError> {
    use std::io::Write;

    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    match writeln!(handle, "{line}") {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(0),
        Err(e) => Err(BalomaError::internal_error(format!(
            "標準出力への書き込みに失敗しました: {e}"
        ))),
    }
}

pub struct Output {
    format: OutputFormat,
}

impl Output {
    pub fn new(format: OutputFormat) -> Self {
        Self { format }
    }

    pub fn write_json_data<T: Serialize>(&self, data: &T) -> Result<(), BalomaError> {
        let envelope = SuccessEnvelope {
            data,
            meta: serde_json::json!({}),
        };
        let json = serde_json::to_string_pretty(&envelope)
            .map_err(|e| BalomaError::internal_error(format!("JSON の生成に失敗しました: {e}")))?;
        write_stdout_line(&json)
    }

    pub fn write_text_lines(&self, lines: &[impl AsRef<str>]) -> Result<(), BalomaError> {
        for line in lines {
            write_stdout_line(line.as_ref())?;
        }
        Ok(())
    }

    pub fn write_error(&self, error: &BalomaError) -> Result<(), BalomaError> {
        match self.format {
            OutputFormat::Text => {
                match &error.hint {
                    Some(hint) => eprintln!("エラー: {}({hint})", error.message),
                    None => eprintln!("エラー: {}", error.message),
                }
                Ok(())
            }
            OutputFormat::Json => {
                let envelope = ErrorEnvelope {
                    error: ErrorBody {
                        code: &error.code,
                        message: &error.message,
                        hint: error.hint.as_deref(),
                        errors: error.errors.as_deref(),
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

    pub fn note(&self, message: impl AsRef<str>) {
        eprintln!("{}", message.as_ref());
    }

    pub fn format(&self) -> OutputFormat {
        self.format
    }
}
