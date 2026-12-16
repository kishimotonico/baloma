use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::models::TextFormattingRule;
use crate::resolver::without_whitespace;

const FRAGMENT_MAX_CHARS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MentionKind {
    User,
    Team,
}

/// メンションの宛先。`names` のいずれかで一致し、`<@U{id}>` / `<@T{id}>` に変換される
#[derive(Debug, Clone)]
pub(crate) struct MentionTarget {
    pub kind: MentionKind,
    pub id: u64,
    /// 曖昧のときに候補として見せる名前(ログイン ID、チーム名など)
    pub label: String,
    pub names: Vec<String>,
}

/// 変換できなかった `@`。`fragment` は `@` から始まる本文の断片
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unresolved {
    NotFound {
        fragment: String,
    },
    Ambiguous {
        fragment: String,
        candidates: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Converted {
    pub text: String,
    pub unresolved: Vec<Unresolved>,
}

/// 変換の対象になりうる `@` が本文にあるか。候補の取得が要るかの判定に使う
pub(crate) fn has_mention_candidates(text: &str, format: TextFormattingRule) -> bool {
    !mention_positions(text, format).is_empty()
}

/// 本文の `<@U{id}>` / `<@T{id}>` を `@表示名` に戻す。`name` が `None` の ID は記法のまま残す
pub(crate) fn revert<'a>(text: &str, name: impl Fn(MentionKind, u64) -> Option<&'a str>) -> String {
    let mut reverted = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<@") {
        reverted.push_str(&rest[..start]);
        let tail = &rest[start..];
        let parsed = parse_notation(tail).and_then(|(kind, id, len)| Some((name(kind, id)?, len)));
        match parsed {
            Some((name, len)) => {
                reverted.push('@');
                reverted.push_str(name);
                rest = &tail[len..];
            }
            None => {
                reverted.push_str("<@");
                rest = &tail[2..];
            }
        }
    }
    reverted.push_str(rest);
    reverted
}

/// 先頭の `<@U123>` / `<@T123>` を読み、種類・ID・バイト長を返す
fn parse_notation(text: &str) -> Option<(MentionKind, u64, usize)> {
    let body = text.strip_prefix("<@")?;
    let kind = match body.chars().next()? {
        'U' => MentionKind::User,
        'T' => MentionKind::Team,
        _ => return None,
    };
    let (digits, _) = body[1..].split_once('>')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((kind, digits.parse().ok()?, 4 + digits.len()))
}

pub(crate) fn convert(
    text: &str,
    format: TextFormattingRule,
    targets: &[MentionTarget],
) -> Converted {
    let keys = build_keys(targets);
    let mut converted = String::with_capacity(text.len());
    let mut unresolved: Vec<Unresolved> = Vec::new();
    let mut copied = 0;

    for at in mention_positions(text, format) {
        if at < copied {
            continue;
        }
        let rest = &text[at + 1..];
        match lookup(rest, &keys) {
            Lookup::Found { target, len } => {
                converted.push_str(&text[copied..at]);
                let target = &targets[target];
                let prefix = match target.kind {
                    MentionKind::User => 'U',
                    MentionKind::Team => 'T',
                };
                converted.push_str(&format!("<@{prefix}{}>", target.id));
                copied = at + 1 + len;
            }
            Lookup::NotFound => push_unique(
                &mut unresolved,
                Unresolved::NotFound {
                    fragment: fragment(&text[at..]),
                },
            ),
            Lookup::Ambiguous(indices) => {
                let mut candidates: Vec<String> = Vec::new();
                for index in indices {
                    let label = &targets[index].label;
                    if !candidates.contains(label) {
                        candidates.push(label.clone());
                    }
                }
                push_unique(
                    &mut unresolved,
                    Unresolved::Ambiguous {
                        fragment: fragment(&text[at..]),
                        candidates,
                    },
                );
            }
        }
    }
    converted.push_str(&text[copied..]);

    Converted {
        text: converted,
        unresolved,
    }
}

fn push_unique(list: &mut Vec<Unresolved>, item: Unresolved) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// 空白を除いた照合用のキー。どの宛先のものかを `target` に持つ
struct Key {
    chars: Vec<char>,
    target: usize,
}

fn build_keys(targets: &[MentionTarget]) -> Vec<Key> {
    let mut keys = Vec::new();
    for (target, entry) in targets.iter().enumerate() {
        for name in &entry.names {
            let chars: Vec<char> = without_whitespace(name).chars().collect();
            if !chars.is_empty() {
                keys.push(Key { chars, target });
            }
        }
    }
    keys
}

enum Lookup {
    Found { target: usize, len: usize },
    NotFound,
    Ambiguous(Vec<usize>),
}

/// `@` の直後の文字列に先頭一致する最長のキーを探す
fn lookup(rest: &str, keys: &[Key]) -> Lookup {
    let mut best_len = 0;
    let mut best_bytes = 0;
    let mut targets: Vec<usize> = Vec::new();

    for key in keys {
        let Some(bytes) = match_key(rest, &key.chars) else {
            continue;
        };
        if ends_inside_word(&key.chars, &rest[bytes..]) {
            continue;
        }
        let len = key.chars.len();
        if len > best_len {
            best_len = len;
            best_bytes = bytes;
            targets.clear();
        }
        if len == best_len && !targets.contains(&key.target) {
            targets.push(key.target);
        }
    }

    match targets.as_slice() {
        [] => Lookup::NotFound,
        [target] => Lookup::Found {
            target: *target,
            len: best_bytes,
        },
        _ => Lookup::Ambiguous(targets),
    }
}

/// キーの文字を順に照合し、一致したら本文側で消費したバイト数を返す。
/// 2文字目以降の手前では、半角空白・タブ・全角空白を読み飛ばす
fn match_key(rest: &str, key: &[char]) -> Option<usize> {
    let mut chars = rest.char_indices().peekable();
    let mut end = 0;
    for (position, &expected) in key.iter().enumerate() {
        if position > 0 {
            while chars.next_if(|&(_, c)| is_skippable_space(c)).is_some() {}
        }
        let (index, c) = chars.next()?;
        if c != expected {
            return None;
        }
        end = index + c.len_utf8();
    }
    Some(end)
}

/// 名前の最後が英数字で、本文の続きも英数字なら、単語の途中で終わっている
fn ends_inside_word(key: &[char], after: &str) -> bool {
    key.last().is_some_and(char::is_ascii_alphanumeric)
        && after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

fn is_skippable_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{3000}')
}

fn fragment(from_at: &str) -> String {
    let word: String = from_at
        .chars()
        .take_while(|c| !c.is_whitespace())
        .take(FRAGMENT_MAX_CHARS + 1)
        .collect();
    if word.chars().count() > FRAGMENT_MAX_CHARS {
        let truncated: String = word.chars().take(FRAGMENT_MAX_CHARS).collect();
        format!("{truncated}…")
    } else {
        word
    }
}

/// 変換の対象になりうる `@` のバイト位置
fn mention_positions(text: &str, format: TextFormattingRule) -> Vec<usize> {
    if !text.contains('@') {
        return Vec::new();
    }
    let mut excluded = match format {
        TextFormattingRule::Markdown => markdown_excluded(text),
        TextFormattingRule::Backlog => backlog_excluded(text),
    };
    excluded.extend(url_ranges(text));
    text.match_indices('@')
        .map(|(index, _)| index)
        .filter(|&index| is_candidate(text, index))
        .filter(|index| !excluded.iter().any(|range| range.contains(index)))
        .collect()
}

fn is_candidate(text: &str, at: usize) -> bool {
    let before = &text[..at];
    let after = &text[at + 1..];
    if before
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        return false;
    }
    match after.chars().next() {
        None => false,
        Some(c) if c.is_whitespace() || c == '@' => false,
        Some(_) => !is_me(after) && !is_direct_notation(before, after),
    }
}

/// `@` の直後が単語として独立した `me`
fn is_me(after: &str) -> bool {
    after
        .get(..2)
        .is_some_and(|head| head.eq_ignore_ascii_case("me"))
        && !after[2..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

/// `<@U123>` / `<@T123>` の形で直接書かれたメンション
fn is_direct_notation(before: &str, after: &str) -> bool {
    if !before.ends_with('<') {
        return false;
    }
    let Some(rest) = after.strip_prefix(['U', 'T']) else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with('>')
}

fn markdown_excluded(text: &str) -> Vec<Range<usize>> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut ranges = Vec::new();
    // 直前のイベントの終端。リンク・画像の終了時には、中身の終端(これ以降がリンク先)になる
    let mut previous_end = 0;
    let parser = Parser::new_ext(text, options);
    ranges.extend(
        parser
            .reference_definitions()
            .iter()
            .map(|(_, definition)| definition.span.clone()),
    );
    for (event, range) in parser.into_offset_iter() {
        let content_end = std::mem::replace(&mut previous_end, range.end);
        match event {
            Event::Start(Tag::CodeBlock(_) | Tag::BlockQuote(_)) | Event::Code(_) => {
                ranges.push(range);
            }
            Event::Start(Tag::Link { link_type, .. } | Tag::Image { link_type, .. }) => {
                if matches!(link_type, LinkType::Autolink | LinkType::Email) {
                    ranges.push(range.clone());
                }
                previous_end = range.start + 1;
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                ranges.push(content_end..range.end);
            }
            _ => {}
        }
    }
    ranges
}

/// 空白で区切られた語のうち `://` を含むものの範囲
fn url_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = None;
    for (index, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (start, c.is_whitespace()) {
            (None, false) => start = Some(index),
            (Some(from), true) => {
                if let Some(found) = text[from..index].find("://") {
                    let before_scheme = text[from..from + found]
                        .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || "+.-".contains(c));
                    ranges.push(from + before_scheme.len()..index);
                }
                start = None;
            }
            _ => {}
        }
    }
    ranges
}

fn backlog_excluded(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();

    let mut position = 0;
    while let Some(relative) = text[position..].find('{') {
        let start = position + relative;
        let rest = &text[start..];
        let opened = if rest.starts_with("{quote}") {
            Some(("{/quote}", "{quote}".len()))
        } else if let Some(after) = rest.strip_prefix("{code") {
            code_open_len(after).map(|len| ("{/code}", "{code".len() + len))
        } else {
            None
        };
        match opened {
            Some((close, open_len)) => {
                let body = start + open_len;
                let end = text[body..]
                    .find(close)
                    .map_or(text.len(), |found| body + found + close.len());
                ranges.push(start..end);
                position = end;
            }
            None => position = start + 1,
        }
    }

    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with('>') {
            ranges.push(offset..offset + line.len());
        }
        offset += line.len();
    }

    ranges
}

/// `{code` の続きが `}` または `:言語}` ならその長さ
fn code_open_len(after: &str) -> Option<usize> {
    if after.starts_with('}') {
        return Some(1);
    }
    let language = after.strip_prefix(':')?;
    let close = language.find(['}', '\n'])?;
    language[close..].starts_with('}').then_some(1 + close + 1)
}

#[cfg(test)]
mod tests {
    #[test]
    fn revert_restores_known_notations_only() {
        let name = |kind, id| match (kind, id) {
            (MentionKind::User, 5) => Some("だみー ゆーざー🐇"),
            (MentionKind::Team, 7) => Some("開発チーム"),
            _ => None,
        };
        assert_eq!(
            revert(
                "<@U5> と <@T7> と <@U9> と <@T5> と <@U> と <@Ux> と <@U5",
                name
            ),
            "@だみー ゆーざー🐇 と @開発チーム と <@U9> と <@T5> と <@U> と <@Ux> と <@U5"
        );
        assert_eq!(revert("<@<@U5>>", name), "<@@だみー ゆーざー🐇>");
    }

    use super::*;

    use TextFormattingRule::{Backlog, Markdown};

    fn user(id: u64, label: &str, names: &[&str]) -> MentionTarget {
        MentionTarget {
            kind: MentionKind::User,
            id,
            label: label.to_string(),
            names: names.iter().map(|n| n.to_string()).collect(),
        }
    }

    fn team(id: u64, name: &str) -> MentionTarget {
        MentionTarget {
            kind: MentionKind::Team,
            id,
            label: name.to_string(),
            names: vec![name.to_string()],
        }
    }

    fn sato_taro() -> MentionTarget {
        user(1, "sato", &["佐藤 太郎", "sato", "taro_sato"])
    }

    fn md(text: &str, targets: &[MentionTarget]) -> String {
        convert(text, Markdown, targets).text
    }

    fn bl(text: &str, targets: &[MentionTarget]) -> String {
        convert(text, Backlog, targets).text
    }

    fn not_found(fragment: &str) -> Unresolved {
        Unresolved::NotFound {
            fragment: fragment.to_string(),
        }
    }

    #[test]
    fn converts_user_by_display_name() {
        assert_eq!(
            md("@佐藤 太郎 さん、確認お願いします", &[sato_taro()]),
            "<@U1> さん、確認お願いします"
        );
    }

    #[test]
    fn ignores_whitespace_differences_in_name() {
        let targets = [user(1, "sato", &["佐藤 太郎"])];
        assert_eq!(md("@佐藤太郎 です", &targets), "<@U1> です");
        assert_eq!(md("@佐藤 太郎 です", &targets), "<@U1> です");
        assert_eq!(md("@佐藤　太郎 です", &targets), "<@U1> です");
        assert_eq!(md("@佐藤\t太郎 です", &targets), "<@U1> です");
        assert_eq!(md("@佐藤  　 太郎 です", &targets), "<@U1> です");
    }

    #[test]
    fn full_width_space_in_registered_name_matches_any_space() {
        let targets = [user(1, "sato", &["佐藤　太郎"])];
        assert_eq!(md("@佐藤 太郎", &targets), "<@U1>");
        assert_eq!(md("@佐藤太郎", &targets), "<@U1>");
        assert_eq!(md("@佐藤　太郎", &targets), "<@U1>");
    }

    #[test]
    fn does_not_skip_whitespace_right_after_at_sign() {
        let result = convert("@ 佐藤太郎", Markdown, &[sato_taro()]);
        assert_eq!(result.text, "@ 佐藤太郎");
        assert!(result.unresolved.is_empty());
    }

    #[test]
    fn does_not_skip_newline_inside_name() {
        let result = convert("@佐藤\n太郎", Markdown, &[sato_taro()]);
        assert_eq!(result.text, "@佐藤\n太郎");
        assert_eq!(result.unresolved, vec![not_found("@佐藤")]);
    }

    #[test]
    fn name_followed_directly_by_japanese_text() {
        assert_eq!(
            md("@佐藤太郎さん、お願いします", &[sato_taro()]),
            "<@U1>さん、お願いします"
        );
    }

    #[test]
    fn trailing_whitespace_after_name_is_kept() {
        assert_eq!(md("@佐藤 太郎 さん", &[sato_taro()]), "<@U1> さん");
        assert_eq!(
            md("@佐藤 太郎\u{3000}さん", &[sato_taro()]),
            "<@U1>\u{3000}さん"
        );
        assert_eq!(md("@sato  \n次の行", &[sato_taro()]), "<@U1>  \n次の行");
    }

    #[test]
    fn matches_login_id_and_unique_id() {
        let targets = [user(7, "yamada", &["山田", "yamada", "yamada_unique"])];
        assert_eq!(md("@yamada よろしく", &targets), "<@U7> よろしく");
        assert_eq!(md("@yamada_unique よろしく", &targets), "<@U7> よろしく");
    }

    #[test]
    fn converts_team_to_team_notation() {
        let targets = [team(5, "開発チーム"), sato_taro()];
        assert_eq!(md("@開発チーム 全員に共有", &targets), "<@T5> 全員に共有");
    }

    #[test]
    fn converts_multiple_mentions() {
        let targets = [sato_taro(), user(2, "suzuki", &["鈴木 一郎", "suzuki"])];
        assert_eq!(
            md("@佐藤太郎 と @鈴木一郎 へ", &targets),
            "<@U1> と <@U2> へ"
        );
    }

    #[test]
    fn same_user_mentioned_twice() {
        assert_eq!(md("@sato @sato", &[sato_taro()]), "<@U1> <@U1>");
    }

    #[test]
    fn case_sensitive() {
        let result = convert("@Sato", Markdown, &[sato_taro()]);
        assert_eq!(result.text, "@Sato");
        assert_eq!(result.unresolved, vec![not_found("@Sato")]);
    }

    #[test]
    fn longest_match_wins() {
        let targets = [
            user(1, "sato1", &["佐藤", "sato1"]),
            user(2, "sato2", &["佐藤 太郎", "sato2"]),
        ];
        assert_eq!(md("@佐藤 太郎 さん", &targets), "<@U2> さん");
        assert_eq!(md("@佐藤 さん", &targets), "<@U1> さん");
        assert_eq!(md("@佐藤さん", &targets), "<@U1>さん");
    }

    #[test]
    fn same_name_users_are_ambiguous() {
        let targets = [
            user(1, "sato1", &["佐藤", "sato1"]),
            user(2, "sato2", &["佐藤", "sato2"]),
        ];
        let result = convert("@佐藤 さん", Markdown, &targets);
        assert_eq!(result.text, "@佐藤 さん");
        assert_eq!(
            result.unresolved,
            vec![Unresolved::Ambiguous {
                fragment: "@佐藤".to_string(),
                candidates: vec!["sato1".to_string(), "sato2".to_string()],
            }]
        );
    }

    #[test]
    fn user_and_team_with_same_name_are_ambiguous() {
        let targets = [user(1, "dev", &["開発"]), team(9, "開発")];
        let result = convert("@開発", Markdown, &targets);
        assert_eq!(result.text, "@開発");
        assert_eq!(
            result.unresolved,
            vec![Unresolved::Ambiguous {
                fragment: "@開発".to_string(),
                candidates: vec!["dev".to_string(), "開発".to_string()],
            }]
        );
    }

    #[test]
    fn longer_team_name_beats_shorter_user_name() {
        let targets = [user(1, "dev", &["開発"]), team(9, "開発チーム")];
        assert_eq!(md("@開発チーム へ", &targets), "<@T9> へ");
        assert_eq!(md("@開発 へ", &targets), "<@U1> へ");
    }

    #[test]
    fn one_user_matching_by_name_and_login_id_is_not_ambiguous() {
        let targets = [user(1, "sato", &["sato", "sato"])];
        assert_eq!(md("@sato", &targets), "<@U1>");
    }

    #[test]
    fn ambiguity_applies_only_to_longest_keys() {
        let targets = [
            user(1, "a", &["佐藤", "佐藤 太郎"]),
            user(2, "b", &["佐藤"]),
        ];
        assert_eq!(md("@佐藤太郎", &targets), "<@U1>");
    }

    #[test]
    fn empty_keys_are_ignored() {
        let targets = [user(1, "x", &["", "  　 ", "taro"])];
        let result = convert("@ @@ @taro", Markdown, &targets);
        assert_eq!(result.text, "@ @@ <@U1>");
        assert!(result.unresolved.is_empty());
    }

    #[test]
    fn unknown_name_is_reported_and_kept() {
        let result = convert("@鈴木 さん", Markdown, &[sato_taro()]);
        assert_eq!(result.text, "@鈴木 さん");
        assert_eq!(result.unresolved, vec![not_found("@鈴木")]);
    }

    #[test]
    fn unresolved_fragments_are_deduplicated_and_truncated() {
        let result = convert("@nobody @nobody", Markdown, &[sato_taro()]);
        assert_eq!(result.unresolved, vec![not_found("@nobody")]);

        let long = format!("@{}", "あ".repeat(40));
        let result = convert(&long, Markdown, &[sato_taro()]);
        assert_eq!(
            result.unresolved,
            vec![not_found(&format!("@{}…", "あ".repeat(19)))]
        );
    }

    #[test]
    fn email_address_is_not_a_mention() {
        let targets = [user(1, "example", &["example"])];
        let result = convert("foo@example.com に連絡", Markdown, &targets);
        assert_eq!(result.text, "foo@example.com に連絡");
        assert!(result.unresolved.is_empty());
        assert!(!has_mention_candidates("foo@example.com", Markdown));
        assert!(!has_mention_candidates("9@example.com", Markdown));
    }

    #[test]
    fn mention_after_non_alphanumeric_is_converted() {
        assert_eq!(md("(@sato)", &[sato_taro()]), "(<@U1>)");
        assert_eq!(md("宛先:@sato", &[sato_taro()]), "宛先:<@U1>");
        assert_eq!(md("宛先は佐藤@sato", &[sato_taro()]), "宛先は佐藤<@U1>");
    }

    #[test]
    fn directly_written_notation_is_kept() {
        let targets = [user(1, "U12", &["U12"]), user(2, "x", &["T3", "x"])];
        let result = convert("<@U12> と <@T3> と <@U1234>", Markdown, &targets);
        assert_eq!(result.text, "<@U12> と <@T3> と <@U1234>");
        assert!(result.unresolved.is_empty());
        assert!(!has_mention_candidates("<@U12>", Markdown));
    }

    #[test]
    fn at_sign_at_line_end_and_text_end_is_ignored() {
        for text in ["@", "@\n", "a @", "a @\nb", "@ x", "@\r\n", "@@", "@@\n"] {
            let result = convert(text, Markdown, &[sato_taro()]);
            assert_eq!(result.text, text);
            assert!(result.unresolved.is_empty(), "{text:?}");
            assert!(!has_mention_candidates(text, Markdown), "{text:?}");
        }
    }

    #[test]
    fn double_at_converts_the_second() {
        assert_eq!(md("@@sato", &[sato_taro()]), "@<@U1>");
    }

    #[test]
    fn text_ending_in_the_middle_of_a_name_does_not_panic() {
        let result = convert("@佐藤 ", Markdown, &[sato_taro()]);
        assert_eq!(result.unresolved, vec![not_found("@佐藤")]);
        let result = convert("@佐", Markdown, &[sato_taro()]);
        assert_eq!(result.unresolved, vec![not_found("@佐")]);
        let result = convert("@佐藤 太", Markdown, &[sato_taro()]);
        assert_eq!(result.unresolved, vec![not_found("@佐藤")]);
    }

    #[test]
    fn emoji_and_combining_characters_do_not_break_boundaries() {
        let targets = [sato_taro(), user(2, "emoji", &["🍣 寿司"])];
        assert_eq!(md("🙂👍 @佐藤太郎 🎉", &targets), "🙂👍 <@U1> 🎉");
        assert_eq!(md("@🍣寿司🍣", &targets), "<@U2>🍣");
        assert_eq!(md("e\u{301}@sato", &targets), "e\u{301}<@U1>");
        assert_eq!(md("@sato\u{301}", &targets), "<@U1>\u{301}");
        assert_eq!(md("👨‍👩‍👧 @", &targets), "👨‍👩‍👧 @");
        let result = convert("@🍣", Markdown, &targets);
        assert_eq!(result.unresolved, vec![not_found("@🍣")]);
    }

    #[test]
    fn crlf_text() {
        assert_eq!(
            md(
                "確認お願いします\r\n@佐藤 太郎 さん\r\n以上\r\n",
                &[sato_taro()]
            ),
            "確認お願いします\r\n<@U1> さん\r\n以上\r\n"
        );
        assert_eq!(
            bl("> 引用 @sato\r\n@sato です\r\n", &[sato_taro()]),
            "> 引用 @sato\r\n<@U1> です\r\n"
        );
    }

    #[test]
    fn markdown_fenced_code_block_is_not_converted() {
        let text = "```\n@sato\n```\n@sato";
        assert_eq!(md(text, &[sato_taro()]), "```\n@sato\n```\n<@U1>");
        let text = "~~~rust\n@sato\n~~~\n";
        assert_eq!(md(text, &[sato_taro()]), text);
    }

    #[test]
    fn markdown_unclosed_fence_covers_rest() {
        let text = "@sato\n```\n@sato\n続き @sato";
        assert_eq!(md(text, &[sato_taro()]), "<@U1>\n```\n@sato\n続き @sato");
    }

    #[test]
    fn markdown_indented_code_block_is_not_converted() {
        let text = "説明です\n\n    @sato\n    @sato 2\n\n@sato";
        assert_eq!(
            md(text, &[sato_taro()]),
            "説明です\n\n    @sato\n    @sato 2\n\n<@U1>"
        );
    }

    #[test]
    fn markdown_inline_code_is_not_converted() {
        assert_eq!(
            md("`@sato` と @sato と ``@sato``", &[sato_taro()]),
            "`@sato` と <@U1> と ``@sato``"
        );
        assert_eq!(md("`a` @sato `b`", &[sato_taro()]), "`a` <@U1> `b`");
    }

    #[test]
    fn markdown_blockquote_is_not_converted() {
        assert_eq!(
            md("> @sato の発言\n\n@sato", &[sato_taro()]),
            "> @sato の発言\n\n<@U1>"
        );
    }

    #[test]
    fn markdown_nested_blockquote_is_not_converted() {
        let text = "> 外 @sato\n>> 内 @sato\n> 外2 @sato\n\n後 @sato";
        assert_eq!(
            md(text, &[sato_taro()]),
            "> 外 @sato\n>> 内 @sato\n> 外2 @sato\n\n後 <@U1>"
        );
    }

    #[test]
    fn markdown_lazy_continuation_of_blockquote_is_not_converted() {
        assert_eq!(
            md("> 引用\n続き @sato\n\n@sato", &[sato_taro()]),
            "> 引用\n続き @sato\n\n<@U1>"
        );
    }

    #[test]
    fn markdown_text_right_after_code_is_converted() {
        assert_eq!(md("`x`@sato", &[sato_taro()]), "`x`<@U1>");
        assert_eq!(
            md("```\ncode\n```\n@sato", &[sato_taro()]),
            "```\ncode\n```\n<@U1>"
        );
    }

    #[test]
    fn markdown_list_table_and_emphasis_are_converted() {
        assert_eq!(md("- @sato\n- b", &[sato_taro()]), "- <@U1>\n- b");
        assert_eq!(
            md("- [ ] @sato が対応", &[sato_taro()]),
            "- [ ] <@U1> が対応"
        );
        assert_eq!(
            md("| a | b |\n|---|---|\n| @sato | x |", &[sato_taro()]),
            "| a | b |\n|---|---|\n| <@U1> | x |"
        );
        assert_eq!(
            md("**@sato** ~~@sato~~", &[sato_taro()]),
            "**<@U1>** ~~<@U1>~~"
        );
    }

    #[test]
    fn markdown_code_in_list_is_not_converted() {
        assert_eq!(
            md("- 手順 `@sato` @sato", &[sato_taro()]),
            "- 手順 `@sato` <@U1>"
        );
    }

    #[test]
    fn backlog_code_block_is_not_converted() {
        let text = "{code}\n@sato\n{/code}\n@sato";
        assert_eq!(bl(text, &[sato_taro()]), "{code}\n@sato\n{/code}\n<@U1>");
    }

    #[test]
    fn backlog_code_block_with_language() {
        let text = "{code:java}\n@sato\n{/code}\n@sato";
        assert_eq!(
            bl(text, &[sato_taro()]),
            "{code:java}\n@sato\n{/code}\n<@U1>"
        );
    }

    #[test]
    fn backlog_inline_code_tags() {
        assert_eq!(
            bl("前 @sato {code}@sato{/code} 後 @sato", &[sato_taro()]),
            "前 <@U1> {code}@sato{/code} 後 <@U1>"
        );
    }

    #[test]
    fn backlog_unclosed_code_covers_rest() {
        let text = "@sato\n{code}\n@sato\n続き @sato";
        assert_eq!(bl(text, &[sato_taro()]), "<@U1>\n{code}\n@sato\n続き @sato");
    }

    #[test]
    fn backlog_quote_block_is_not_converted() {
        let text = "{quote}\n@sato\n{/quote}\n@sato";
        assert_eq!(bl(text, &[sato_taro()]), "{quote}\n@sato\n{/quote}\n<@U1>");
        let text = "@sato\n{quote}\n@sato\n続き @sato";
        assert_eq!(
            bl(text, &[sato_taro()]),
            "<@U1>\n{quote}\n@sato\n続き @sato"
        );
    }

    #[test]
    fn backlog_line_starting_with_gt_is_not_converted() {
        let text = "> @sato の発言\n@sato\n>@sato\n @sato\n";
        assert_eq!(
            bl(text, &[sato_taro()]),
            "> @sato の発言\n<@U1>\n>@sato\n <@U1>\n"
        );
    }

    #[test]
    fn backlog_ignores_markdown_syntax() {
        let text = "```\n@sato\n```\n`@sato`";
        assert_eq!(bl(text, &[sato_taro()]), "```\n<@U1>\n```\n`<@U1>`");
    }

    #[test]
    fn markdown_ignores_backlog_syntax() {
        let text = "{code}\n@sato\n{/code}";
        assert_eq!(md(text, &[sato_taro()]), "{code}\n<@U1>\n{/code}");
    }

    #[test]
    fn backlog_braces_that_are_not_tags_are_ignored() {
        assert_eq!(
            bl("{codex} {code:java\n@sato {x} @sato", &[sato_taro()]),
            "{codex} {code:java\n<@U1> {x} <@U1>"
        );
    }

    #[test]
    fn excluded_mentions_do_not_trigger_candidate_lookup() {
        assert!(!has_mention_candidates("`@sato`", Markdown));
        assert!(!has_mention_candidates("> @sato", Markdown));
        assert!(!has_mention_candidates("{code}@sato{/code}", Backlog));
        assert!(has_mention_candidates("`x` @sato", Markdown));
        assert!(!has_mention_candidates("本文に @ なし", Markdown));
    }

    #[test]
    fn unresolved_mentions_in_code_are_not_reported() {
        let result = convert("`@nobody` @nobody2", Markdown, &[sato_taro()]);
        assert_eq!(result.unresolved, vec![not_found("@nobody2")]);
    }

    #[test]
    fn no_targets_reports_not_found() {
        let result = convert("@sato", Markdown, &[]);
        assert_eq!(result.text, "@sato");
        assert_eq!(result.unresolved, vec![not_found("@sato")]);
    }

    #[test]
    fn name_does_not_match_inside_longer_ascii_word() {
        let targets = [user(1, "sato", &["sato"])];
        let result = convert("@satoko", Markdown, &targets);
        assert_eq!(result.text, "@satoko");
        assert_eq!(result.unresolved, vec![not_found("@satoko")]);
        let result = convert("@sato1", Markdown, &targets);
        assert_eq!(result.unresolved, vec![not_found("@sato1")]);
    }

    #[test]
    fn name_followed_by_non_alphanumeric_matches() {
        let targets = [user(1, "sato", &["sato"])];
        assert_eq!(md("@sato_", &targets), "<@U1>_");
        assert_eq!(md("@sato.", &targets), "<@U1>.");
        assert_eq!(md("@sato さん", &targets), "<@U1> さん");
        assert_eq!(md("@satoさん", &targets), "<@U1>さん");
    }

    #[test]
    fn shorter_key_boundary_does_not_block_longer_key() {
        let targets = [user(1, "sato", &["sato"]), user(2, "satoko", &["satoko"])];
        assert_eq!(md("@satoko", &targets), "<@U2>");
        assert_eq!(md("@sato", &targets), "<@U1>");
    }

    #[test]
    fn boundary_ignores_names_not_ending_in_ascii_alphanumeric() {
        let targets = [user(1, "sato", &["佐藤"]), user(2, "emoji", &["寿司🍣"])];
        assert_eq!(md("@佐藤abc", &targets), "<@U1>abc");
        assert_eq!(md("@寿司🍣abc", &targets), "<@U2>abc");
    }

    #[test]
    fn at_sign_inside_url_is_not_converted() {
        let targets = [user(1, "foo", &["foo", "b"])];
        for text in [
            "https://github.com/@foo",
            "https://example.com/a@b",
            "見て https://github.com/@foo を",
        ] {
            assert_eq!(md(text, &targets), text);
            assert_eq!(bl(text, &targets), text);
            assert!(!has_mention_candidates(text, Markdown), "{text:?}");
        }
    }

    #[test]
    fn mention_right_after_url_is_converted() {
        assert_eq!(
            md("https://x.test/a @sato", &[sato_taro()]),
            "https://x.test/a <@U1>"
        );
        assert_eq!(
            bl("https://x.test/a\n@sato", &[sato_taro()]),
            "https://x.test/a\n<@U1>"
        );
    }

    #[test]
    fn markdown_link_text_is_converted_but_destination_is_kept() {
        assert_eq!(
            md("[@sato](https://x.test/@sato)", &[sato_taro()]),
            "[<@U1>](https://x.test/@sato)"
        );
        assert_eq!(
            md("[@sato](/@sato \"@sato\") @sato", &[sato_taro()]),
            "[<@U1>](/@sato \"@sato\") <@U1>"
        );
        assert_eq!(md("![@sato](/@sato)", &[sato_taro()]), "![<@U1>](/@sato)");
        assert_eq!(
            md("[![@sato](/@sato)](/@sato)", &[sato_taro()]),
            "[![<@U1>](/@sato)](/@sato)"
        );
        assert_eq!(
            md("[**@sato**](/@sato)", &[sato_taro()]),
            "[**<@U1>**](/@sato)"
        );
    }

    #[test]
    fn markdown_reference_definition_is_kept() {
        let targets = [sato_taro()];
        let text = "[参照][x]\n\n[x]: /@sato";
        assert_eq!(md(text, &targets), text);
        assert_eq!(
            md("[@sato][x]\n\n[x]: /@sato", &targets),
            "[<@U1>][x]\n\n[x]: /@sato"
        );
        let titled = "[x]: /@sato \"@sato\"\n\n@sato";
        assert_eq!(md(titled, &targets), "[x]: /@sato \"@sato\"\n\n<@U1>");
        assert!(!has_mention_candidates("[x]: /@sato", Markdown));
    }

    #[test]
    fn standalone_at_me_is_not_converted() {
        let targets = [user(1, "me", &["me", "山田"]), sato_taro()];
        for text in ["@me よろしく", "@me。", "(@me)", "@ME", "@Me です"] {
            assert_eq!(md(text, &targets), text);
            assert_eq!(bl(text, &targets), text);
            assert!(!has_mention_candidates(text, Markdown), "{text:?}");
            assert!(convert(text, Markdown, &targets).unresolved.is_empty());
        }
        assert_eq!(md("@me @sato", &targets), "@me <@U1>");
    }

    #[test]
    fn at_names_starting_with_me_are_converted() {
        let targets = [
            user(1, "member", &["member"]),
            user(2, "meeting", &["meeting"]),
        ];
        assert_eq!(md("@member と @meeting", &targets), "<@U1> と <@U2>");
        assert!(has_mention_candidates("@member", Markdown));
        assert!(has_mention_candidates("@meX", Markdown));
    }

    #[test]
    fn markdown_autolink_is_not_converted() {
        let text = "<https://x.test/@sato> と <a@sato.jp>";
        assert_eq!(md(text, &[sato_taro()]), text);
        assert_eq!(
            md("<https://x.test/@sato> @sato", &[sato_taro()]),
            "<https://x.test/@sato> <@U1>"
        );
    }

    #[test]
    fn backlog_url_is_not_converted() {
        assert_eq!(
            bl("https://x.test/@sato @sato", &[sato_taro()]),
            "https://x.test/@sato <@U1>"
        );
    }

    #[test]
    fn replacement_range_swallows_inner_at_signs() {
        let targets = [user(1, "x", &["a@b"])];
        assert_eq!(md("@a@b です", &targets), "<@U1> です");
    }
}
