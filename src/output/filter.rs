//! `--jq` の式の評価。jaq で式を JSON に当て、結果を1つにつき1行へ整える。

use jaq_core::load::{Arena, File, Loader};
use jaq_core::{Compiler, Ctx, Vars, data, unwrap_valr};
use jaq_json::{Val, read};

use crate::error::BalomaError;

#[derive(Clone)]
pub(crate) struct JqFilter {
    code: String,
}

impl JqFilter {
    /// 式を構文と名前の解決まで確かめる。誤りは API を呼ぶ前に `usage_error` にする。
    pub(crate) fn parse(code: &str) -> Result<Self, BalomaError> {
        compile_with(code, |_| ()).map_err(|message| {
            BalomaError::usage_error(
                format!("--jq の式が不正です: {message}"),
                Some("jq の式を確認してください(例: --jq '.data[] | .issueKey')".to_string()),
            )
        })?;
        Ok(Self {
            code: code.to_string(),
        })
    }

    /// JSON に式を当てて、結果を1つにつき1行で返す。文字列は引用符を付けない。
    /// 最後まで評価し、途中で失敗したら何も返さない。
    pub(crate) fn apply(&self, json: &[u8]) -> Result<Vec<String>, String> {
        let input = read::parse_single(json).map_err(|e| format!("JSON として読めません: {e}"))?;
        compile_with(&self.code, |filter| {
            let ctx = Ctx::<data::JustLut<Val>>::new(&filter.lut, Vars::new([]));
            filter
                .id
                .run((ctx, input))
                .map(unwrap_valr)
                .map(|result| match result {
                    Ok(Val::TStr(bytes)) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
                    Ok(value) => Ok(value.to_string()),
                    Err(e) => Err(e.to_string()),
                })
                .collect::<Result<Vec<_>, _>>()
        })?
    }
}

fn compile_with<T>(
    code: &str,
    run: impl FnOnce(&jaq_core::compile::Filter<jaq_core::Native<data::JustLut<Val>>>) -> T,
) -> Result<T, String> {
    let defs = jaq_core::defs()
        .chain(jaq_std::defs())
        .chain(jaq_json::defs());
    let funs = jaq_core::funs()
        .chain(jaq_std::funs())
        .chain(jaq_json::funs());
    let arena = Arena::default();
    let modules = Loader::new(defs)
        .load(&arena, File { code, path: () })
        .map_err(|errors| describe_load_errors(code, &errors))?;
    let filter = Compiler::default()
        .with_funs(funs)
        .compile(modules)
        .map_err(|errors| describe_compile_errors(code, &errors))?;
    Ok(run(&filter))
}

/// エラーの `near`(式の一部を指すスライス)の位置を「N 文字目付近(`抜粋`)」で表す。
fn locate(code: &str, near: &str) -> String {
    let start = (near.as_ptr() as usize).wrapping_sub(code.as_ptr() as usize);
    if start >= code.len() || !code.is_char_boundary(start) {
        return "式の末尾".to_string();
    }
    let chars = code[..start].chars().count() + 1;
    let excerpt: String = code[start..].chars().take(12).collect();
    format!("{chars} 文字目付近(`{excerpt}`)")
}

fn describe_lex_expect(expect: &jaq_core::load::lex::Expect<&str>) -> String {
    use jaq_core::load::lex::Expect;

    match expect {
        Expect::Digit => "数字".to_string(),
        Expect::Ident => "識別子".to_string(),
        Expect::Delim("(") => "対応する閉じ括弧 )".to_string(),
        Expect::Delim("[") => "対応する閉じ括弧 ]".to_string(),
        Expect::Delim("{") => "対応する閉じ括弧 }".to_string(),
        Expect::Delim("\"") => "文字列を閉じる \"".to_string(),
        Expect::Escape => "有効なエスケープ列".to_string(),
        Expect::Unicode => "4桁の16進数のコードポイント".to_string(),
        Expect::Token => "有効なトークン".to_string(),
        other => other.as_str().to_string(),
    }
}

fn describe_parse_expect(expect: &jaq_core::load::parse::Expect<&str>) -> String {
    use jaq_core::load::parse::Expect;

    match expect {
        Expect::Just(token) => format!("`{token}`"),
        Expect::Var => "変数".to_string(),
        Expect::Pattern => "パターン".to_string(),
        Expect::ElseOrEnd => "`else` または `end`".to_string(),
        Expect::CommaOrRBrack => "`,` または `]`".to_string(),
        Expect::CommaOrRBrace => "`,` または `}`".to_string(),
        Expect::SemicolonOrRParen => "`;` または `)`".to_string(),
        Expect::Term => "式".to_string(),
        Expect::Key => "キー".to_string(),
        Expect::Ident => "識別子".to_string(),
        Expect::Arg => "引数".to_string(),
        Expect::Str => "文字列".to_string(),
        other => other.as_str().to_string(),
    }
}

fn describe_load_errors(code: &str, errors: &jaq_core::load::Errors<&str, ()>) -> String {
    use jaq_core::load::Error;

    let mut messages = Vec::new();
    for (_, error) in errors {
        match error {
            Error::Lex(items) => {
                messages.extend(items.iter().map(|(expect, near)| {
                    format!(
                        "{}で {} が必要です",
                        locate(code, near),
                        describe_lex_expect(expect)
                    )
                }));
            }
            Error::Parse(items) => {
                messages.extend(items.iter().map(|(expect, near)| {
                    format!(
                        "{}で {} が必要です",
                        locate(code, near),
                        describe_parse_expect(expect)
                    )
                }));
            }
            Error::Io(items) => messages.extend(items.iter().map(|(_, e)| e.clone())),
        }
    }
    messages.join("、")
}

fn describe_compile_errors(code: &str, errors: &jaq_core::compile::Errors<&str, ()>) -> String {
    use jaq_core::compile::Undefined;

    errors
        .iter()
        .flat_map(|(_, items)| items)
        .map(|(name, undefined)| {
            let kind = match undefined {
                Undefined::Var => "変数",
                Undefined::Mod => "モジュール",
                Undefined::Label => "ラベル",
                Undefined::Filter(_) => "関数",
                other => other.as_str(),
            };
            let arity = match undefined {
                Undefined::Filter(arity) => format!("(引数 {arity} 個)"),
                _ => String::new(),
            };
            format!(
                "{}で未定義の{kind} `{name}`{arity}が使われています",
                locate(code, name)
            )
        })
        .collect::<Vec<_>>()
        .join("、")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(code: &str, json: &str) -> Result<Vec<String>, String> {
        JqFilter::parse(code).unwrap().apply(json.as_bytes())
    }

    #[test]
    fn strings_are_unquoted_and_other_values_are_json() {
        let json = r#"{"data":[{"k":"A-1","n":2},{"k":"A-2","n":null}]}"#;
        assert_eq!(run(".data[].k", json).unwrap(), ["A-1", "A-2"]);
        assert_eq!(run(".data[0]", json).unwrap(), [r#"{"k":"A-1","n":2}"#]);
        assert_eq!(run(".data[1].n", json).unwrap(), ["null"]);
        assert_eq!(run(".data | map(.n) | length", json).unwrap(), ["2"]);
    }

    #[test]
    fn numbers_keep_their_json_form() {
        let json = r#"{"big":12345678901234567890,"f":1.5,"i":3}"#;
        assert_eq!(
            run(".", json).unwrap(),
            [r#"{"big":12345678901234567890,"f":1.5,"i":3}"#]
        );
        assert_eq!(run(".i / 2", json).unwrap(), ["1.5"]);
    }

    #[test]
    fn std_functions_are_available() {
        let json = r#"{"a":[3,1,2]}"#;
        assert_eq!(run(".a | sort | join(\",\")", json).unwrap(), ["1,2,3"]);
        assert_eq!(run(".a | map(tostring) | add", json).unwrap(), ["312"]);
    }

    #[test]
    fn runtime_failure_returns_nothing() {
        let err = run(".[] | error(\"boom\")", "[1]").unwrap_err();
        assert!(err.contains("boom"), "{err}");
        assert!(run("[.[] | tonumber]", r#"["1","x"]"#).is_err());
    }

    #[test]
    fn syntax_errors_say_where_and_what_was_expected() {
        let message = |code: &str| JqFilter::parse(code).err().unwrap().message;
        let m = message(".data[");
        assert!(m.contains("6 文字目付近") || m.contains("式の末尾"), "{m}");
        assert!(m.contains("閉じ括弧 ]"), "{m}");
        let m = message(".a | if . then 1");
        assert!(m.contains("`else` または `end`"), "{m}");
        let m = message(".a | foo(1)");
        assert!(m.contains("6 文字目付近(`foo(1)`)"), "{m}");
        assert!(m.contains("未定義の関数 `foo`"), "{m}");
        let m = message(".a | $x");
        assert!(m.contains("未定義の変数"), "{m}");
        assert!(!m.contains("Pattern"));
    }

    #[test]
    fn rejects_bad_syntax_and_unknown_functions() {
        assert!(JqFilter::parse(".data[").is_err());
        assert!(JqFilter::parse("no_such_fn").is_err());
    }
}
