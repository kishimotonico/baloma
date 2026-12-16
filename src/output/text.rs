//! `auth`・`permission`・`stats` のテキスト出力の行。プレーンな形にする(`permission` の表は例外)。

use anstyle::{AnsiColor, Color, Style};
use unicode_width::UnicodeWidthStr;

use super::SpaceStatus;
use crate::config::ConfigSource;
use crate::permission::{
    LayerSource, Permission, PermissionBreakdown, PermissionLayers, PermissionTarget, Resource,
    all_permissions,
};
use crate::stats::StatsResult;

/// タブ・改行を含む件名を1行表示用に正規化する。
/// 1行1課題の構造を壊す文字だけを置き換え、それ以外は原文のまま残す。
pub(crate) fn sanitize_single_line(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\t' | '\n' | '\r' => ' ',
            other => other,
        })
        .collect()
}

/// `auth status` のテキスト表示。スペースごとに、ホスト・API キーの出どころ・ユーザー(失敗したらエラー)。
pub(crate) fn auth_status_lines(statuses: &[SpaceStatus]) -> Vec<String> {
    let mut lines = Vec::new();
    for (index, status) in statuses.iter().enumerate() {
        if index > 0 {
            lines.push(String::new());
        }
        lines.push(format!("スペース: {}", status.host));
        lines.push(format!(
            "APIキー: 設定済み ({})",
            match status.source {
                ConfigSource::Env => "環境変数",
                ConfigSource::File => "認証情報ファイル",
            }
        ));
        lines.push(match &status.usable_in {
            None => "使える場所: どこでも".to_string(),
            Some(places) => format!(
                "使える場所: {}",
                places
                    .iter()
                    .map(|place| place.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        });
        lines.push(format!(
            "この場所で使える: {}",
            if status.usable_here {
                "はい"
            } else {
                "いいえ"
            }
        ));
        match &status.user {
            Ok(user) => lines.push(format!("ユーザー: {} ({})", user.name, user.display_id())),
            Err(error) => lines.push(format!(
                "エラー: {}: {}",
                error.code(),
                sanitize_single_line(&error.message)
            )),
        }
    }
    lines
}

/// stats コマンドのテキスト表示。
pub(crate) fn stats_lines(stats: &StatsResult) -> Vec<String> {
    if stats.spaces.is_empty() {
        return vec!["集計対象のリクエストログがありません".to_string()];
    }

    let mut lines = Vec::new();
    for (index, space) in stats.spaces.iter().enumerate() {
        if index > 0 {
            lines.push(String::new());
        }
        lines.push(match space.space.as_deref() {
            Some(host) => format!("スペース: {host}"),
            None => "スペース不明".to_string(),
        });
        lines.push(format!("総リクエスト数: {}", space.total_requests));

        lines.push("コマンド別:".to_string());
        for (command, count) in &space.by_command {
            lines.push(format!("  {command}: {count}"));
        }

        lines.push("HTTPステータス別:".to_string());
        for (status, count) in &space.by_status {
            let label = if status == "429" {
                "429 (レートリミット)".to_string()
            } else {
                status.clone()
            };
            lines.push(format!("  {label}: {count}"));
        }
    }

    lines
}

/// `permission show` の表示。読み込んだ設定ファイルと、`targets` ごとの権限の表。
pub(crate) fn permission_show_lines(
    layers: &PermissionLayers,
    targets: &[PermissionTarget],
) -> Vec<String> {
    let path_label = |path: Option<&std::path::Path>| {
        path.map_or("なし".to_string(), |path| path.display().to_string())
    };
    let mut lines = vec![
        format!(
            "グローバル設定: {}",
            path_label(layers.global_config_path())
        ),
        format!("ローカル設定: {}", path_label(layers.local_config_path())),
    ];

    for target in targets {
        lines.push(String::new());
        lines.push(target.to_string());
        lines.extend(permission_table_lines(target, &layers.breakdown(target)));
    }
    lines
}

const STYLE_ALLOWED: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Green)));
const STYLE_DENIED: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Red)));
const STYLE_DIM: Style = Style::new().dimmed();

const TABLE_INDENT: &str = "  ";
const TABLE_COLUMN_GAP: &str = "  ";

/// 権限の表の1セル。`Unrestricted` はその層が制限しないことを表す。
#[derive(Clone, Copy)]
enum Mark {
    Allowed,
    Denied,
    Unrestricted,
}

impl Mark {
    fn from_allowed(allowed: bool) -> Self {
        if allowed { Self::Allowed } else { Self::Denied }
    }

    fn symbol(self) -> &'static str {
        match self {
            Self::Allowed => "✓",
            Self::Denied => "✗",
            Self::Unrestricted => "·",
        }
    }

    fn render(self, colored: bool) -> String {
        let symbol = self.symbol();
        let style = match self {
            Self::Allowed if colored => STYLE_ALLOWED,
            Self::Denied if colored => STYLE_DENIED,
            Self::Unrestricted => STYLE_DIM,
            _ => return symbol.to_string(),
        };
        format!("{style}{symbol}{style:#}")
    }
}

/// 権限の表(列見出し・権限ごとの行・必要なら注記)を行に組み立てる。
/// 有効の列だけ色を付けた ANSI 付きの文字列を返すので、端末への出力は anstream 経由で行う。
/// 列幅は表示幅(全角は 2)で揃え、見出しの下に記号を中央寄せで置く。
pub(crate) fn permission_table_lines(
    target: &PermissionTarget,
    breakdown: &PermissionBreakdown,
) -> Vec<String> {
    let rows: Vec<Permission> = all_permissions()
        .into_iter()
        .filter(|permission| {
            !matches!(target, PermissionTarget::Project(..))
                || permission.resource() != Resource::Api
        })
        .collect();
    let name_width = rows
        .iter()
        .map(|permission| permission.to_string().width())
        .max()
        .unwrap_or(0);

    let inherited: Vec<(&str, LayerSource)> = [
        ("グローバル", Some(&breakdown.global)),
        ("ローカル", breakdown.local.as_ref()),
    ]
    .into_iter()
    .filter_map(|(name, layer)| Some((name, layer?)))
    .filter(|(_, layer)| layer.is_inherited_by(target))
    .map(|(name, layer)| (name, layer.source))
    .collect();
    let headers = ["グローバル", "ローカル", "有効"];

    let mut lines = Vec::with_capacity(rows.len() + 2);
    let mut header = format!("{TABLE_INDENT}{}", " ".repeat(name_width));
    for text in &headers {
        header.push_str(TABLE_COLUMN_GAP);
        header.push_str(text);
    }
    lines.push(header);

    for permission in rows {
        let name = permission.to_string();
        let marks = [
            Mark::from_allowed(breakdown.global.permissions.contains(&permission)),
            match &breakdown.local {
                Some(local) => Mark::from_allowed(local.permissions.contains(&permission)),
                None => Mark::Unrestricted,
            },
            Mark::from_allowed(breakdown.effective.contains(&permission)),
        ];
        let mut line = format!(
            "{TABLE_INDENT}{name}{}",
            " ".repeat(name_width - name.width())
        );
        for (index, (mark, header)) in marks.iter().zip(&headers).enumerate() {
            let left = (header.width() - 1) / 2;
            line.push_str(TABLE_COLUMN_GAP);
            line.push_str(&" ".repeat(left));
            line.push_str(&mark.render(index == 2));
            if index < 2 {
                line.push_str(&" ".repeat(header.width() - 1 - left));
            }
        }
        lines.push(line);
    }

    if let Some(note) = inherited_note(&inherited) {
        lines.push(format!("{TABLE_INDENT}{STYLE_DIM}{note}{STYLE_DIM:#}"));
    }
    lines
}

/// 広い範囲の設定を使う層の注記。例: 「グローバルは全体の既定、ローカルはスペースの既定を使用」
fn inherited_note(inherited: &[(&str, LayerSource)]) -> Option<String> {
    let mut groups: Vec<(LayerSource, Vec<&str>)> = Vec::new();
    for (name, source) in inherited {
        match groups.iter_mut().find(|(group, _)| group == source) {
            Some((_, names)) => names.push(name),
            None => groups.push((*source, vec![name])),
        }
    }
    if groups.is_empty() {
        return None;
    }
    let parts: Vec<String> = groups
        .iter()
        .map(|(source, names)| format!("{}は{}", names.join("・"), source.label()))
        .collect();
    Some(format!("{}を使用", parts.join("、")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::SpaceHost;

    #[test]
    fn sanitize_single_line_replaces_tab_and_newline() {
        assert_eq!(sanitize_single_line("a\tb\nc"), "a b c");
        assert_eq!(
            sanitize_single_line("タブ\t改行\r\n件名"),
            "タブ 改行  件名"
        );
    }

    #[test]
    fn sanitize_single_line_keeps_other_characters_as_is() {
        // 連続する空白や全角スペースは原文のまま残す(件名を書き換えないため)
        assert_eq!(sanitize_single_line("設計　書  案"), "設計　書  案");
    }

    fn host(value: &str) -> SpaceHost {
        SpaceHost::parse_config(value).unwrap()
    }

    fn acme() -> SpaceHost {
        host("acme.backlog.jp")
    }

    fn common() -> PermissionTarget {
        PermissionTarget::Common
    }

    fn space() -> PermissionTarget {
        PermissionTarget::Space(acme())
    }

    fn project(key: &str) -> PermissionTarget {
        PermissionTarget::Project(acme(), key.parse().unwrap())
    }

    type Entries<'a> = &'a [(PermissionTarget, &'a [&'a str])];

    fn permission_layers(global: Entries, local: Option<Entries>) -> PermissionLayers {
        use crate::permission::{Layer, PermissionConfig};
        let layer = |entries: Entries| {
            let mut permissions = PermissionConfig::default();
            for (target, items) in entries {
                permissions.set_entry(target, items.iter().map(|s| s.parse().unwrap()).collect());
            }
            Layer {
                path: "config.toml".into(),
                permissions,
            }
        };
        PermissionLayers {
            global: Some(layer(global)),
            local: local.map(layer),
            ..PermissionLayers::default()
        }
    }

    fn plain_table(layers: &PermissionLayers, target: &PermissionTarget) -> Vec<String> {
        permission_table_lines(target, &layers.breakdown(target))
            .iter()
            .map(|line| anstream::adapter::strip_str(line).to_string())
            .collect()
    }

    /// `needle` が始まる表示桁(全角を 2 として数える)。
    fn display_column(line: &str, needle: &str) -> usize {
        line[..line.find(needle).unwrap()].width()
    }

    #[test]
    fn permission_table_exact_layout_for_common_target() {
        let layers = permission_layers(
            &[(common(), &["issue:read", "api:read"])],
            Some(&[(common(), &["issue:read", "issue:write"])]),
        );
        let lines = plain_table(&layers, &common());

        assert_eq!(lines.len(), 1 + 8);
        assert_eq!(
            lines[0],
            format!("  {}  グローバル  ローカル  有効", " ".repeat(16))
        );
        assert_eq!(
            lines[1],
            format!(
                "  issue:read{}  {}✓{}  {}✓{}  {}✓",
                " ".repeat(6),
                " ".repeat(4),
                " ".repeat(5),
                " ".repeat(3),
                " ".repeat(4),
                " "
            )
        );
        assert_eq!(
            lines[2],
            format!(
                "  issue:write{}  {}✗{}  {}✓{}  {}✗",
                " ".repeat(5),
                " ".repeat(4),
                " ".repeat(5),
                " ".repeat(3),
                " ".repeat(4),
                " "
            )
        );
        assert!(lines[7].starts_with("  api:read"));
        assert!(lines[8].starts_with("  api:write"));
        assert!(lines.iter().all(|line| !line.contains('·')));
    }

    #[test]
    fn permission_table_columns_align_by_display_width() {
        let layers = permission_layers(
            &[
                (common(), &["issue:read"]),
                (project("MYAPP"), &["issue:read"]),
            ],
            Some(&[(project("MYAPP"), &["issue:read", "comment:read"])]),
        );
        for target in layers.targets(&[]) {
            let lines = plain_table(&layers, &target);
            let header = &lines[0];
            let cols = ["グローバル", "ローカル", "有効"].map(|h| {
                let start = display_column(header, h);
                (start, start + (h.width() - 1) / 2)
            });
            // 記号はすべて見出しの中央の桁にある(全角見出しでもずれない)
            for line in &lines[1..] {
                for (_, center) in cols {
                    let symbol_columns: Vec<usize> = line
                        .char_indices()
                        .filter(|(_, c)| ['✓', '✗', '·'].contains(c))
                        .map(|(i, _)| line[..i].width())
                        .collect();
                    if line.contains(':') {
                        assert!(
                            symbol_columns.contains(&center),
                            "桁 {center} に記号がありません: {line:?} / {header:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn permission_table_notes_the_scope_it_inherits_from() {
        let layers = permission_layers(
            &[
                (common(), &["issue:read"]),
                (project("MYAPP"), &["issue:read"]),
                (space(), &["issue:read"]),
            ],
            Some(&[
                (common(), &["issue:read"]),
                (project("INFRA"), &["issue:read"]),
            ]),
        );

        // MYAPP: グローバルは個別設定、ローカルは全体の既定から
        let myapp = plain_table(&layers, &project("MYAPP"));
        assert_eq!(myapp[0], "                    グローバル  ローカル  有効");
        assert_eq!(myapp.last().unwrap(), "  ローカルは全体の既定を使用");
        // INFRA: グローバルはスペースの既定から、ローカルは個別設定
        let infra = plain_table(&layers, &project("INFRA"));
        assert_eq!(infra.last().unwrap(), "  グローバルはスペースの既定を使用");
        // 別々の範囲から
        let other = plain_table(&layers, &project("OTHER"));
        assert_eq!(
            other.last().unwrap(),
            "  グローバルはスペースの既定、ローカルは全体の既定を使用"
        );
        // 同じ範囲から
        let myco = PermissionTarget::Project(host("myco.backlog.com"), "OTHER".parse().unwrap());
        assert_eq!(
            plain_table(&layers, &myco).last().unwrap(),
            "  グローバル・ローカルは全体の既定を使用"
        );
        // スペースの既定は、グローバルに自分の範囲の設定があれば注記に出ない
        let space_lines = plain_table(&layers, &space());
        assert_eq!(space_lines.last().unwrap(), "  ローカルは全体の既定を使用");
        let myco_space = plain_table(&layers, &PermissionTarget::Space(host("myco.backlog.com")));
        assert_eq!(
            myco_space.last().unwrap(),
            "  グローバル・ローカルは全体の既定を使用"
        );
        // 全体の既定には付けない
        let common_lines = plain_table(&layers, &common());
        assert!(common_lines.iter().all(|line| !line.contains("を使用")));
    }

    #[test]
    fn permission_table_has_api_rows_for_common_and_space_only() {
        let layers = PermissionLayers::default();
        for target in [common(), space()] {
            let lines = plain_table(&layers, &target);
            assert!(lines.iter().any(|line| line.contains("api:read")));
        }
        let lines = plain_table(&layers, &project("MYAPP"));
        assert!(lines.iter().all(|line| !line.contains("api:")));
    }

    #[test]
    fn permission_table_marks_builtin_global_and_unrestricted_local() {
        let layers = PermissionLayers::default();
        let target = project("MYAPP");
        let lines = plain_table(&layers, &target);

        // api は個別設定の表に出ない(見出し + 6 行 + 注記)
        assert_eq!(lines.len(), 1 + 6 + 1);
        assert!(lines.iter().all(|line| !line.contains("api:")));
        assert!(lines[1..7].iter().all(|line| line.contains('·')));
        assert_eq!(lines[7], "  グローバルは組み込みの初期値を使用");

        // ローカル層が制限する対象には · を付けない
        let restricted = permission_layers(&[], Some(&[(common(), &["issue:read"])]));
        let lines = plain_table(&restricted, &target);
        assert!(lines.iter().all(|line| !line.contains('·')));
    }

    #[test]
    fn permission_show_lists_common_first_then_each_space() {
        let layers = permission_layers(&[(project("CLIENT"), &["issue:read"])], None);
        let known = [host("myco.backlog.com")];

        let lines: Vec<String> = permission_show_lines(&layers, &layers.targets(&known))
            .iter()
            .map(|line| anstream::adapter::strip_str(line).to_string())
            .collect();

        let headings: Vec<&str> = lines
            .iter()
            .map(String::as_str)
            .filter(|line| !line.is_empty() && !line.starts_with(' '))
            .collect();
        assert_eq!(
            headings,
            vec![
                "グローバル設定: config.toml",
                "ローカル設定: なし",
                "全体の既定",
                "acme.backlog.jp: 既定",
                "acme.backlog.jp: CLIENT",
                "myco.backlog.com: 既定",
            ]
        );
    }

    #[test]
    fn permission_table_colors_only_effective_column() {
        let layers = permission_layers(&[(common(), &["issue:read"])], None);
        let target = common();
        let lines = permission_table_lines(&target, &layers.breakdown(&target));

        let green = "\u{1b}[32m✓\u{1b}[0m";
        let red = "\u{1b}[31m✗\u{1b}[0m";
        // issue:read: グローバルは ✓(色なし)、有効は ✓(緑)
        assert!(lines[1].contains(green));
        assert_eq!(lines[1].matches("✓").count(), 2);
        assert_eq!(lines[1].matches('\u{1b}').count(), 2 * 2);
        // issue:write: グローバル ✗(色なし)、有効 ✗(赤)
        assert!(lines[2].contains(red));
        // · は dim
        assert!(lines[1].contains("\u{1b}[2m·\u{1b}[0m"));
    }
}
