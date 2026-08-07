use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(***)")
    }
}

pub(crate) fn mask_secrets(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        if is_api_key_param_start(bytes, i)
            && let Some(key_len) = api_key_prefix_len(bytes, i)
        {
            result.extend_from_slice(&bytes[i..i + key_len]);
            i += key_len;
            while i < bytes.len() && !is_value_terminator(bytes[i]) {
                i += 1;
            }
            result.extend_from_slice(b"***");
        } else {
            result.push(bytes[i]);
            i += 1;
        }
    }

    String::from_utf8(result).expect("mask_secrets preserves valid UTF-8")
}

fn is_api_key_param_start(bytes: &[u8], pos: usize) -> bool {
    pos == 0 || matches!(bytes[pos - 1], b'?' | b'&' | b'(')
}

fn api_key_prefix_len(bytes: &[u8], pos: usize) -> Option<usize> {
    const KEY: &[u8] = b"apikey=";
    if pos + KEY.len() > bytes.len() {
        return None;
    }
    for (j, &expected) in KEY.iter().enumerate() {
        if bytes[pos + j].to_ascii_lowercase() != expected {
            return None;
        }
    }
    Some(KEY.len())
}

fn is_value_terminator(byte: u8) -> bool {
    matches!(
        byte,
        b'&' | b'#' | b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b')'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_key_debug_does_not_expose_value() {
        let key = ApiKey::new("super-secret-key");
        let debug = format!("{key:?}");
        assert_eq!(debug, "ApiKey(***)");
        assert!(!debug.contains("super-secret"));
    }

    #[test]
    fn mask_secrets_normal_value() {
        let input = "https://example.com/api?apiKey=secret123&count=10";
        let masked = mask_secrets(input);
        assert!(!masked.contains("secret123"));
        assert!(masked.contains("apiKey=***"));
        assert!(masked.contains("&count=10"));
    }

    #[test]
    fn mask_secrets_empty_value() {
        let input = "https://example.com?apiKey=&next=1";
        let masked = mask_secrets(input);
        assert_eq!(masked, "https://example.com?apiKey=***&next=1");
    }

    #[test]
    fn mask_secrets_trailing_param() {
        let input = "https://example.com?foo=1&apiKey=";
        let masked = mask_secrets(input);
        assert_eq!(masked, "https://example.com?foo=1&apiKey=***");
    }

    #[test]
    fn mask_secrets_case_insensitive() {
        for input in ["APIKEY=secret", "ApiKey=secret", "apikey=secret"] {
            let masked = mask_secrets(input);
            assert!(!masked.contains("secret"), "input: {input}");
            assert!(masked.ends_with("=***"), "input: {input}");
        }
    }

    #[test]
    fn mask_secrets_percent_encoded_value() {
        let input = "https://example.com?apiKey=abc%2Fdef%2Bghi&x=1";
        let masked = mask_secrets(input);
        assert!(!masked.contains("abc%2Fdef"));
        assert!(masked.contains("apiKey=***&x=1"));
    }

    #[test]
    fn mask_secrets_reqwest_error_format() {
        let input = "error decoding response body for url (https://example.backlog.com/api/v2/users/myself?apiKey=real-key-value&p=1)";
        let masked = mask_secrets(input);
        assert!(!masked.contains("real-key-value"));
        assert!(masked.contains("apiKey=***&p=1)"));
    }

    #[test]
    fn mask_secrets_preserves_japanese_prefix() {
        let prefix = "Backlog API に接続できません: error sending request for url ";
        let input =
            format!("{prefix}(https://example.backlog.com/api/v2/issues?apiKey=secret123&count=1)");
        let masked = mask_secrets(&input);
        assert!(!masked.contains("secret123"));
        assert!(masked.contains("apiKey=***&count=1)"));
        assert!(masked.starts_with(prefix));
    }

    #[test]
    fn mask_secrets_does_not_match_embedded_apikey() {
        let input = "myapiKey=should-not-mask";
        let masked = mask_secrets(input);
        assert_eq!(masked, input);
    }

    #[test]
    fn api_key_serde_roundtrip() {
        let key = ApiKey::new("test-key");
        let json = serde_json::to_string(&key).unwrap();
        assert_eq!(json, "\"test-key\"");
        let decoded: ApiKey = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, key);
    }
}
