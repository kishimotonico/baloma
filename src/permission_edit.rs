//! `permission edit` の純粋なロジック。層・対象・権限の選択肢、初期状態、変更内容、
//! 保存後の状態を組み立てる。端末とのやり取りは `cli::permission_edit` が受け持つ。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use anstyle::{AnsiColor, Color, Style};
use unicode_width::UnicodeWidthStr;

use crate::config::ConfigLayer;
use crate::error::{BalomaError, Reason};
use crate::models::Project;
use crate::permission::{
    Action, Layer, Permission, PermissionLayers, PermissionTarget, Resource, all_permissions,
};
use crate::project_key::ProjectKey;

const COLUMN_GAP: &str = "  ";
const LINE_INDENT: &str = "  ";

/// 装飾の有無を持つ。無効なら文字列をそのまま返す。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Styler {
    color: bool,
}

impl Styler {
    pub(crate) fn new(color: bool) -> Self {
        Self { color }
    }

    fn paint(self, style: Style, text: &str) -> String {
        if self.color {
            format!("{style}{text}{style:#}")
        } else {
            text.to_string()
        }
    }

    pub(crate) fn dim(self, text: &str) -> String {
        self.paint(Style::new().dimmed(), text)
    }

    pub(crate) fn bold(self, text: &str) -> String {
        self.paint(Style::new().bold(), text)
    }

    fn green(self, text: &str) -> String {
        self.paint(
            Style::new().fg_color(Some(Color::Ansi(AnsiColor::Green))),
            text,
        )
    }

    fn red(self, text: &str) -> String {
        self.paint(
            Style::new().fg_color(Some(Color::Ansi(AnsiColor::Red))),
            text,
        )
    }
}

/// 選択肢の1行。`display` が選択中の一覧に出る文字列、`answer` が確定後の行に出る文字列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row<T> {
    pub value: T,
    pub display: String,
    pub answer: String,
}

impl<T> fmt::Display for Row<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display)
    }
}

fn pad_to(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(text.width())))
}

/// `name` を `width` に揃え、`hint` があれば dim で続ける。
fn name_with_hint(name: &str, width: usize, hint: Option<&str>, styler: Styler) -> String {
    match hint {
        Some(hint) => format!("{}{COLUMN_GAP}{}", pad_to(name, width), styler.dim(hint)),
        None => name.to_string(),
    }
}

pub(crate) fn layer_label(layer: ConfigLayer) -> &'static str {
    match layer {
        ConfigLayer::Global => "グローバル",
        ConfigLayer::Local => "ローカル",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LayerFile {
    pub layer: ConfigLayer,
    pub path: PathBuf,
    pub is_new: bool,
}

/// 見つかったローカル設定、なければ新しく作る場所(git 管理下のとき)をローカルの候補にする。
pub(crate) fn local_file(existing: Option<&Path>, new_path: Option<PathBuf>) -> Option<LayerFile> {
    match (existing, new_path) {
        (Some(path), _) => Some(LayerFile {
            layer: ConfigLayer::Local,
            path: path.to_path_buf(),
            is_new: false,
        }),
        (None, Some(path)) => Some(LayerFile {
            layer: ConfigLayer::Local,
            path,
            is_new: true,
        }),
        (None, None) => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LayerChoice {
    Fixed(LayerFile),
    Ask { global: LayerFile, local: LayerFile },
}

/// 編集する層のファイルを決める。固定できなければ質問の候補を返す。
/// `only_global` と `only_local` は排他(clap が弾く)。
pub(crate) fn select_layer(
    global: LayerFile,
    local: Option<LayerFile>,
    only_global: bool,
    only_local: bool,
) -> Result<LayerChoice, BalomaError> {
    match (local, only_global, only_local) {
        (_, true, _) | (None, false, false) => Ok(LayerChoice::Fixed(global)),
        (None, false, true) => Err(BalomaError::invalid_request(
            "git 管理外のため、ローカル設定を作れません",
            Some("git リポジトリの中で実行するか、グローバル設定を編集してください".to_string()),
        )
        .with_reason(Reason::LocalLayerUnavailable)),
        (Some(local), false, true) => Ok(LayerChoice::Fixed(local)),
        (Some(local), false, false) => Ok(LayerChoice::Ask { global, local }),
    }
}

/// カレント配下なら `./` 相対、ホーム配下なら `~` で短縮する。
pub(crate) fn display_path(path: &Path, cwd: &Path, home: Option<&Path>) -> String {
    let relative = |base: &Path, prefix: &str| {
        path.strip_prefix(base).ok().map(|rest| {
            if rest.as_os_str().is_empty() {
                prefix.to_string()
            } else {
                Path::new(prefix).join(rest).display().to_string()
            }
        })
    };
    relative(cwd, ".")
        .or_else(|| home.and_then(|home| relative(home, "~")))
        .unwrap_or_else(|| path.display().to_string())
}

/// 層の質問の選択肢。ラベルとパスを列で揃える。
pub(crate) fn layer_rows(
    files: &[LayerFile],
    cwd: &Path,
    home: Option<&Path>,
    styler: Styler,
) -> Vec<Row<ConfigLayer>> {
    let width = files
        .iter()
        .map(|file| layer_label(file.layer).width())
        .max()
        .unwrap_or(0);
    files
        .iter()
        .map(|file| {
            let label = layer_label(file.layer);
            let path = display_path(&file.path, cwd, home);
            let mut display = format!("{}{COLUMN_GAP}{path}", pad_to(label, width));
            if file.is_new {
                display.push(' ');
                display.push_str(&styler.dim("(新規作成)"));
            }
            Row {
                value: file.layer,
                display,
                answer: format!("{label} ({path})"),
            }
        })
        .collect()
}

/// 層を質問で選ばなかったときに出す見出し。
pub(crate) fn layer_heading(file: &LayerFile, display_path: &str, styler: Styler) -> String {
    let label = match file.layer {
        ConfigLayer::Global => "グローバル設定",
        ConfigLayer::Local => "ローカル設定",
    };
    styler.bold(&format!("{label} ({display_path})"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TargetChoice {
    Target(PermissionTarget),
    Add,
    Remove,
}

/// 対象の質問の選択肢。`keys` はその層の個別設定のキー(キー順)。
pub(crate) fn target_rows(
    keys: &[ProjectKey],
    names: &BTreeMap<String, String>,
    styler: Styler,
) -> Vec<Row<TargetChoice>> {
    let entries: Vec<(String, Option<&str>, PermissionTarget)> = std::iter::once((
        "default".to_string(),
        Some("個別設定のないプロジェクトすべて"),
        PermissionTarget::Default,
    ))
    .chain(keys.iter().map(|key| {
        (
            key.to_string(),
            names.get(key.as_str()).map(String::as_str),
            PermissionTarget::Project(key.clone()),
        )
    }))
    .collect();
    let width = entries
        .iter()
        .map(|(key, _, _)| key.width())
        .max()
        .unwrap_or(0);

    let mut rows: Vec<Row<TargetChoice>> = entries
        .into_iter()
        .map(|(key, hint, target)| Row {
            display: name_with_hint(&key, width, hint, styler),
            answer: key,
            value: TargetChoice::Target(target),
        })
        .collect();
    rows.push(Row {
        value: TargetChoice::Add,
        display: "+ 個別設定を追加…".to_string(),
        answer: "+ 個別設定を追加…".to_string(),
    });
    if !keys.is_empty() {
        rows.push(Row {
            value: TargetChoice::Remove,
            display: "- 個別設定を削除…".to_string(),
            answer: "- 個別設定を削除…".to_string(),
        });
    }
    rows
}

/// 追加・削除の質問で選ぶプロジェクト。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectEntry {
    pub key: ProjectKey,
    pub name: Option<String>,
}

pub(crate) fn project_names(projects: &[Project]) -> BTreeMap<String, String> {
    projects
        .iter()
        .map(|project| (project.project_key.clone(), project.name.clone()))
        .collect()
}

/// プロジェクト一覧から、その層に個別設定がないものを選択肢にする。
pub(crate) fn addable_projects(projects: &[Project], existing: &[ProjectKey]) -> Vec<ProjectEntry> {
    let mut entries: Vec<ProjectEntry> = projects
        .iter()
        .filter_map(|project| {
            let key = ProjectKey::parse_strict(&project.project_key).ok()?;
            (!existing.contains(&key)).then(|| ProjectEntry {
                key,
                name: Some(project.name.clone()),
            })
        })
        .collect();
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    entries
}

pub(crate) fn project_rows(entries: Vec<ProjectEntry>, styler: Styler) -> Vec<Row<ProjectEntry>> {
    let width = entries
        .iter()
        .map(|entry| entry.key.as_str().width())
        .max()
        .unwrap_or(0);
    entries
        .into_iter()
        .map(|entry| Row {
            display: name_with_hint(entry.key.as_str(), width, entry.name.as_deref(), styler),
            answer: entry.key.to_string(),
            value: entry,
        })
        .collect()
}

/// 絞り込みの得点。キーの前方一致、キーの部分一致、名前の部分一致の順に高く、
/// 大文字小文字は区別しない。一致しなければ `None`。
pub(crate) fn score(query: &str, key: &str, name: Option<&str>) -> Option<i64> {
    let query = query.to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let key = key.to_lowercase();
    if key.starts_with(&query) {
        Some(3)
    } else if key.contains(&query) {
        Some(2)
    } else if name.is_some_and(|name| name.to_lowercase().contains(&query)) {
        Some(1)
    } else {
        None
    }
}

/// 得点の降順、同点は元の並びのまま並べる(inquire の既定は同点の順が不定)。
pub(crate) fn sort_by_score(options: &mut [(usize, i64)]) {
    options.sort_by_key(|&(index, score)| (std::cmp::Reverse(score), index));
}

pub(crate) fn permission_description(permission: Permission) -> &'static str {
    match (permission.resource(), permission.action()) {
        (Resource::Issue, Action::Read) => "課題の一覧・表示",
        (Resource::Issue, Action::Write) => "課題の作成・更新",
        (Resource::Comment, Action::Read) => "コメントの一覧",
        (Resource::Comment, Action::Write) => "コメントの追加",
        (Resource::Attachment, Action::Read) => "添付の一覧・ダウンロード",
        (Resource::Attachment, Action::Write) => "添付の追加",
        (Resource::Api, Action::Read) => "api コマンド(GET)・スペース全体",
        (Resource::Api, Action::Write) => "api コマンド(GET 以外)・スペース全体",
    }
}

/// 対象で選べる権限。`api:*` は `default` だけ。定義順。
pub(crate) fn selectable_permissions(target: &PermissionTarget) -> Vec<Permission> {
    all_permissions()
        .into_iter()
        .filter(|permission| {
            matches!(target, PermissionTarget::Default) || permission.resource() != Resource::Api
        })
        .collect()
}

fn layer_permissions(
    layers: &PermissionLayers,
    layer: ConfigLayer,
) -> Option<&crate::permission::PermissionConfig> {
    match layer {
        ConfigLayer::Global => layers.global_config(),
        ConfigLayer::Local => layers.local_config(),
    }
}

/// その層の個別設定のキー(キー順)。
pub(crate) fn layer_project_keys(layers: &PermissionLayers, layer: ConfigLayer) -> Vec<ProjectKey> {
    layer_permissions(layers, layer)
        .map(|config| config.project_keys().cloned().collect())
        .unwrap_or_default()
}

/// その層に `target` の記述があればその権限。
pub(crate) fn existing_entry<'a>(
    layers: &'a PermissionLayers,
    layer: ConfigLayer,
    target: &PermissionTarget,
) -> Option<&'a BTreeSet<Permission>> {
    layer_permissions(layers, layer).and_then(|config| config.entry(target))
}

/// ローカルの編集で `target` に選べる上限。プロジェクトはグローバルでの解決結果、
/// `default` はグローバルの `default` と各個別設定の和集合。
fn global_allowed(layers: &PermissionLayers, target: &PermissionTarget) -> BTreeSet<Permission> {
    let mut allowed = layers.breakdown(target).global.permissions;
    if matches!(target, PermissionTarget::Default) {
        for key in layer_project_keys(layers, ConfigLayer::Global) {
            allowed.extend(
                layers
                    .breakdown(&PermissionTarget::Project(key))
                    .global
                    .permissions,
            );
        }
    }
    allowed
}

/// 権限の質問の初期チェック。記述があればその値。なければ新規作成として、その層での解決結果にする。
/// ローカルでは、解決できなければ制限なしとして、グローバルで許可された範囲に絞る。
pub(crate) fn initial_permissions(
    layers: &PermissionLayers,
    layer: ConfigLayer,
    target: &PermissionTarget,
) -> BTreeSet<Permission> {
    if let Some(existing) = existing_entry(layers, layer, target) {
        return existing.clone();
    }
    let breakdown = layers.breakdown(target);
    match layer {
        ConfigLayer::Global => breakdown.global.permissions,
        ConfigLayer::Local => {
            let local = breakdown
                .local
                .map_or_else(all_permissions, |l| l.permissions);
            let allowed = global_allowed(layers, target);
            local.intersection(&allowed).copied().collect()
        }
    }
}

/// ローカルの編集で、グローバルで許可されていない権限。グローバルの編集では空。
pub(crate) fn globally_denied(
    layers: &PermissionLayers,
    layer: ConfigLayer,
    target: &PermissionTarget,
) -> BTreeSet<Permission> {
    if layer == ConfigLayer::Global {
        return BTreeSet::new();
    }
    let allowed = global_allowed(layers, target);
    selectable_permissions(target)
        .into_iter()
        .filter(|permission| !allowed.contains(permission))
        .collect()
}

/// 確定時に弾くときのメッセージ。
pub(crate) fn denied_message(denied: &[Permission]) -> String {
    let names: Vec<String> = denied.iter().map(Permission::to_string).collect();
    format!(
        "{} はグローバルで許可されていないため選べません",
        names.join(", ")
    )
}

/// 権限の質問の選択肢。権限名の列幅を揃え、グローバルで不許可のものに注記を付ける。
pub(crate) fn permission_rows(
    target: &PermissionTarget,
    denied: &BTreeSet<Permission>,
    styler: Styler,
) -> Vec<Row<Permission>> {
    let permissions = selectable_permissions(target);
    let width = permissions
        .iter()
        .map(|permission| permission.to_string().width())
        .max()
        .unwrap_or(0);
    permissions
        .into_iter()
        .map(|permission| {
            let name = permission.to_string();
            let mut display = name_with_hint(
                &name,
                width,
                Some(permission_description(permission)),
                styler,
            );
            if denied.contains(&permission) {
                display.push(' ');
                display.push_str(&styler.dim("(グローバルで不許可)"));
            }
            Row {
                value: permission,
                display,
                answer: name,
            }
        })
        .collect()
}

/// 保存する変更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    Set(PermissionTarget, BTreeSet<Permission>),
    Remove(ProjectKey),
}

impl Edit {
    pub(crate) fn target(&self) -> PermissionTarget {
        match self {
            Self::Set(target, _) => target.clone(),
            Self::Remove(key) => PermissionTarget::Project(key.clone()),
        }
    }
}

/// `edit` を `file` に保存した後の層ごとの設定。
pub(crate) fn apply_edit(
    layers: &PermissionLayers,
    file: &LayerFile,
    edit: &Edit,
) -> PermissionLayers {
    let mut config = layer_permissions(layers, file.layer)
        .cloned()
        .unwrap_or_default();
    match edit {
        Edit::Set(target, permissions) => config.set_entry(target, permissions.clone()),
        Edit::Remove(key) => config.remove_project(key),
    }
    let mut after = layers.clone();
    let slot = match file.layer {
        ConfigLayer::Global => &mut after.global,
        ConfigLayer::Local => &mut after.local,
    };
    *slot = Some(Layer {
        path: file.path.clone(),
        permissions: Some(config),
    });
    after
}

/// 「変更内容」の見出しの下に出す行。変更がなければ `None`。
pub(crate) fn change_lines(
    existing: Option<&BTreeSet<Permission>>,
    edit: &Edit,
    styler: Styler,
) -> Option<Vec<String>> {
    let (target, new) = match edit {
        Edit::Remove(key) => {
            return Some(vec![format!(
                "{LINE_INDENT}{}",
                styler.red(&format!("- {key} の個別設定を削除"))
            )]);
        }
        Edit::Set(target, new) => (target, new),
    };

    let mut lines = Vec::new();
    let changes: Vec<(bool, Permission)> = match existing {
        None => {
            let heading = match target {
                PermissionTarget::Default => "default の設定を新規作成".to_string(),
                PermissionTarget::Project(_) => "個別設定を新規作成".to_string(),
            };
            lines.push(format!("{LINE_INDENT}{}", styler.dim(&heading)));
            new.iter().map(|permission| (true, *permission)).collect()
        }
        Some(old) => {
            let mut changes: Vec<(bool, Permission)> = new
                .difference(old)
                .map(|permission| (true, *permission))
                .chain(old.difference(new).map(|permission| (false, *permission)))
                .collect();
            if changes.is_empty() {
                return None;
            }
            changes.sort_by_key(|(_, permission)| *permission);
            changes
        }
    };

    let width = changes
        .iter()
        .map(|(_, permission)| permission.to_string().width())
        .max()
        .unwrap_or(0);
    for (added, permission) in changes {
        let name = permission.to_string();
        let marked = if added {
            styler.green(&format!("+ {name}"))
        } else {
            styler.red(&format!("- {name}"))
        };
        lines.push(format!(
            "{LINE_INDENT}{marked}{}{COLUMN_GAP}{}",
            " ".repeat(width - name.width()),
            styler.dim(permission_description(permission))
        ));
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::PermissionConfig;

    const PLAIN: Styler = Styler { color: false };

    fn perm(s: &str) -> Permission {
        s.parse().unwrap()
    }

    fn perms(list: &[&str]) -> BTreeSet<Permission> {
        list.iter().map(|s| perm(s)).collect()
    }

    fn key(s: &str) -> ProjectKey {
        ProjectKey::parse_strict(s).unwrap()
    }

    fn project(s: &str) -> PermissionTarget {
        PermissionTarget::Project(key(s))
    }

    fn config(entries: &[(&str, &[&str])]) -> PermissionConfig {
        let raw = entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.iter().map(|s| s.to_string()).collect()))
            .collect();
        PermissionConfig::parse(&raw).unwrap()
    }

    fn layers(
        global: Option<&[(&str, &[&str])]>,
        local: Option<&[(&str, &[&str])]>,
    ) -> PermissionLayers {
        let layer = |entries| Layer {
            path: "config.toml".into(),
            permissions: Some(config(entries)),
        };
        PermissionLayers {
            global: global.map(layer),
            local: local.map(layer),
        }
    }

    fn layer_file(layer: ConfigLayer) -> LayerFile {
        LayerFile {
            layer,
            path: "config.toml".into(),
            is_new: false,
        }
    }

    #[test]
    fn select_layer_follows_flags_and_candidates() {
        use LayerChoice::{Ask, Fixed};
        let file = |layer, path: &str| LayerFile {
            layer,
            path: path.into(),
            is_new: false,
        };
        let global = file(ConfigLayer::Global, "/g.toml");
        let local = file(ConfigLayer::Local, "/l.toml");
        let sel = |has_local: bool, g, l| {
            select_layer(global.clone(), has_local.then(|| local.clone()), g, l)
        };
        assert_eq!(
            sel(true, false, false).unwrap(),
            Ask {
                global: global.clone(),
                local: local.clone()
            }
        );
        assert_eq!(sel(false, false, false).unwrap(), Fixed(global.clone()));
        assert_eq!(sel(true, true, false).unwrap(), Fixed(global.clone()));
        assert_eq!(sel(true, false, true).unwrap(), Fixed(local.clone()));
        let err = sel(false, false, true).unwrap_err();
        assert_eq!(err.code(), "invalid_request");
        assert!(err.message.contains("git 管理外"));
    }

    #[test]
    fn local_file_prefers_existing_then_new_location() {
        let existing = local_file(
            Some(Path::new("/r/sub/.baloma.toml")),
            Some("/r/.baloma.toml".into()),
        );
        assert_eq!(existing.unwrap().path, Path::new("/r/sub/.baloma.toml"));
        let new = local_file(None, Some("/r/.baloma.toml".into())).unwrap();
        assert!(new.is_new);
        assert!(local_file(None, None).is_none());
    }

    #[test]
    fn display_path_shortens_cwd_then_home() {
        let cwd = Path::new("/home/u/proj");
        let home = Some(Path::new("/home/u"));
        assert_eq!(
            display_path(Path::new("/home/u/proj/.baloma.toml"), cwd, home),
            Path::new(".").join(".baloma.toml").display().to_string()
        );
        assert_eq!(
            display_path(Path::new("/home/u/.config/baloma/config.toml"), cwd, home),
            Path::new("~")
                .join(".config/baloma/config.toml")
                .display()
                .to_string()
        );
        assert_eq!(display_path(Path::new("/home/u"), cwd, home), "~");
        assert_eq!(
            display_path(Path::new("/etc/baloma.toml"), cwd, home),
            "/etc/baloma.toml"
        );
    }

    #[test]
    fn sort_by_score_is_descending_and_stable() {
        let mut options = vec![(0, 0), (1, 2), (2, 0), (3, 3), (4, 2), (5, 0)];
        sort_by_score(&mut options);
        assert_eq!(options, [(3, 3), (1, 2), (4, 2), (0, 0), (2, 0), (5, 0)]);
    }

    #[test]
    fn layer_rows_align_labels_by_display_width() {
        let files = [
            LayerFile {
                layer: ConfigLayer::Global,
                path: "/home/u/.config/baloma/config.toml".into(),
                is_new: false,
            },
            LayerFile {
                layer: ConfigLayer::Local,
                path: "/home/u/proj/.baloma.toml".into(),
                is_new: true,
            },
        ];
        let rows = layer_rows(
            &files,
            Path::new("/home/u/proj"),
            Some(Path::new("/home/u")),
            PLAIN,
        );
        assert_eq!(rows[0].display, "グローバル  ~/.config/baloma/config.toml");
        assert_eq!(rows[1].display, "ローカル    ./.baloma.toml (新規作成)");
        assert_eq!(rows[1].answer, "ローカル (./.baloma.toml)");
    }

    #[test]
    fn target_rows_align_keys_and_attach_names() {
        let names = BTreeMap::from([("MYAPP".to_string(), "マイアプリ".to_string())]);
        let rows = target_rows(&[key("MYAPP"), key("OTHER")], &names, PLAIN);
        let displays: Vec<&str> = rows.iter().map(|row| row.display.as_str()).collect();
        assert_eq!(
            displays,
            [
                "default  個別設定のないプロジェクトすべて",
                "MYAPP    マイアプリ",
                "OTHER",
                "+ 個別設定を追加…",
                "- 個別設定を削除…",
            ]
        );
        assert_eq!(rows[1].answer, "MYAPP");

        let empty = target_rows(&[], &BTreeMap::new(), PLAIN);
        assert_eq!(empty.len(), 2);
        assert_eq!(empty[1].value, TargetChoice::Add);
    }

    #[test]
    fn project_rows_pad_keys_by_width_and_dim_names() {
        let entries = vec![
            ProjectEntry {
                key: key("A"),
                name: Some("日本語名".into()),
            },
            ProjectEntry {
                key: key("LONGKEY"),
                name: Some("x".into()),
            },
        ];
        let rows = project_rows(entries.clone(), PLAIN);
        assert_eq!(rows[0].display, "A        日本語名");
        assert_eq!(rows[1].display, "LONGKEY  x");
        let colored = project_rows(entries, Styler::new(true));
        assert!(colored[0].display.contains("\u{1b}[2m日本語名\u{1b}[0m"));
    }

    #[test]
    fn addable_projects_excludes_configured_and_sorts() {
        let projects = vec![
            Project {
                id: 1,
                project_key: "ZED".into(),
                name: "ゼット".into(),
                text_formatting_rule: crate::models::TextFormattingRule::Markdown,
            },
            Project {
                id: 2,
                project_key: "MYAPP".into(),
                name: "マイ".into(),
                text_formatting_rule: crate::models::TextFormattingRule::Markdown,
            },
            Project {
                id: 3,
                project_key: "ABC".into(),
                name: "abc".into(),
                text_formatting_rule: crate::models::TextFormattingRule::Markdown,
            },
        ];
        let entries = addable_projects(&projects, &[key("MYAPP")]);
        let keys: Vec<&str> = entries.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, ["ABC", "ZED"]);
    }

    #[test]
    fn score_matches_key_prefix_key_substring_and_name_case_insensitively() {
        assert_eq!(score("", "MYAPP", None), Some(0));
        assert_eq!(score("my", "MYAPP", Some("x")), Some(3));
        assert_eq!(score("app", "MYAPP", Some("x")), Some(2));
        assert_eq!(score("マイ", "MYAPP", Some("マイアプリ")), Some(1));
        assert_eq!(score("アプリ", "MYAPP", Some("マイアプリ")), Some(1));
        assert_eq!(score("WEB", "MYAPP", Some("Web サイト")), Some(1));
        assert_eq!(score("zzz", "MYAPP", Some("マイアプリ")), None);
        assert_eq!(score("マイ", "MYAPP", None), None);
    }

    #[test]
    fn permission_rows_show_api_only_for_default_and_align_names() {
        let rows = permission_rows(&PermissionTarget::Default, &BTreeSet::new(), PLAIN);
        assert_eq!(rows.len(), 8);
        assert_eq!(rows[0].display, "issue:read        課題の一覧・表示");
        assert_eq!(
            rows[7].display,
            "api:write         api コマンド(GET 以外)・スペース全体"
        );
        let rows = permission_rows(&project("MYAPP"), &BTreeSet::new(), PLAIN);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].display, "issue:read        課題の一覧・表示");
    }

    #[test]
    fn permission_rows_mark_globally_denied() {
        let denied = perms(&["issue:write"]);
        let rows = permission_rows(&project("MYAPP"), &denied, PLAIN);
        assert!(
            rows[1]
                .display
                .ends_with("課題の作成・更新 (グローバルで不許可)")
        );
        assert!(!rows[0].display.contains("不許可"));
    }

    #[test]
    fn denied_message_lists_all_permissions() {
        assert_eq!(
            denied_message(&[perm("issue:write")]),
            "issue:write はグローバルで許可されていないため選べません"
        );
        assert_eq!(
            denied_message(&[perm("issue:write"), perm("comment:write")]),
            "issue:write, comment:write はグローバルで許可されていないため選べません"
        );
    }

    #[test]
    fn initial_permissions_use_existing_entry() {
        let l = layers(Some(&[("MYAPP", &["issue:read"])]), None);
        assert_eq!(
            initial_permissions(&l, ConfigLayer::Global, &project("MYAPP")),
            perms(&["issue:read"])
        );
    }

    #[test]
    fn initial_permissions_for_new_global_entry_resolve_default_then_builtin() {
        let l = layers(Some(&[("default", &["issue:read", "api:read"])]), None);
        assert_eq!(
            initial_permissions(&l, ConfigLayer::Global, &project("NEW")),
            perms(&["issue:read"])
        );
        assert_eq!(
            initial_permissions(&l, ConfigLayer::Global, &PermissionTarget::Default),
            perms(&["issue:read", "api:read"])
        );
        let builtin = PermissionLayers::default();
        assert_eq!(
            initial_permissions(&builtin, ConfigLayer::Global, &project("NEW")),
            perms(&[
                "issue:read",
                "issue:write",
                "comment:read",
                "comment:write",
                "attachment:read",
                "attachment:write"
            ])
        );
    }

    #[test]
    fn initial_permissions_for_new_local_entry_use_local_default_or_global_minus_denied() {
        let l = layers(
            Some(&[("default", &["issue:read", "comment:read"])]),
            Some(&[("default", &["issue:read", "issue:write"])]),
        );
        // ローカルの default から。グローバルで不許可の issue:write は外す
        assert_eq!(
            initial_permissions(&l, ConfigLayer::Local, &project("NEW")),
            perms(&["issue:read"])
        );
        // ローカルに default がなければグローバルの値
        let l = layers(Some(&[("default", &["issue:read", "comment:read"])]), None);
        assert_eq!(
            initial_permissions(&l, ConfigLayer::Local, &project("NEW")),
            perms(&["issue:read", "comment:read"])
        );
    }

    #[test]
    fn globally_denied_only_applies_to_local_layer() {
        let l = layers(Some(&[("MYAPP", &["issue:read", "comment:read"])]), None);
        assert!(globally_denied(&l, ConfigLayer::Global, &project("MYAPP")).is_empty());
        let denied = globally_denied(&l, ConfigLayer::Local, &project("MYAPP"));
        assert_eq!(
            denied,
            perms(&[
                "issue:write",
                "comment:write",
                "attachment:read",
                "attachment:write"
            ])
        );
    }

    fn local_default_layers() -> PermissionLayers {
        layers(
            Some(&[
                ("default", &["issue:read"]),
                ("MYAPP", &["issue:read", "issue:write"]),
            ]),
            None,
        )
    }

    #[test]
    fn globally_denied_for_local_default_includes_global_project_entries() {
        let denied = globally_denied(
            &local_default_layers(),
            ConfigLayer::Local,
            &PermissionTarget::Default,
        );
        assert!(!denied.contains(&perm("issue:write")));
        assert!(denied.contains(&perm("comment:write")));
        assert!(denied.contains(&perm("api:write")));
    }

    #[test]
    fn initial_permissions_for_new_local_default_include_global_project_entries() {
        let initial = initial_permissions(
            &local_default_layers(),
            ConfigLayer::Local,
            &PermissionTarget::Default,
        );
        assert!(initial.contains(&perm("issue:write")));
        assert!(!initial.contains(&perm("comment:write")));
    }

    #[test]
    fn saving_initial_local_default_keeps_effective_permissions() {
        let l = local_default_layers();
        let initial = initial_permissions(&l, ConfigLayer::Local, &PermissionTarget::Default);
        let applied = apply_edit(
            &l,
            &layer_file(ConfigLayer::Local),
            &Edit::Set(PermissionTarget::Default, initial),
        );
        let myapp = key("MYAPP");
        assert_eq!(
            applied.effective_project_permissions(&myapp),
            l.effective_project_permissions(&myapp)
        );
    }

    #[test]
    fn apply_edit_builds_post_save_layers() {
        let l = layers(
            Some(&[("default", &["issue:read"]), ("MYAPP", &["issue:read"])]),
            None,
        );
        let target = project("MYAPP");

        let set = apply_edit(
            &l,
            &layer_file(ConfigLayer::Global),
            &Edit::Set(target.clone(), perms(&["issue:read", "issue:write"])),
        );
        assert_eq!(
            set.breakdown(&target).effective,
            perms(&["issue:read", "issue:write"])
        );

        let removed = apply_edit(
            &l,
            &layer_file(ConfigLayer::Global),
            &Edit::Remove(key("MYAPP")),
        );
        let breakdown = removed.breakdown(&target);
        assert_eq!(breakdown.effective, perms(&["issue:read"]));
        assert_eq!(
            breakdown.global.source,
            crate::permission::LayerSource::Default
        );

        // 存在しなかったローカル層を新規に作る
        let local = apply_edit(
            &l,
            &layer_file(ConfigLayer::Local),
            &Edit::Set(target, perms(&["issue:read"])),
        );
        assert!(local.local_config().is_some());
        assert!(l.local_config().is_none());
    }

    #[test]
    fn change_lines_for_new_entry_lists_everything_as_added() {
        let lines = change_lines(
            None,
            &Edit::Set(project("MYAPP"), perms(&["issue:read", "comment:write"])),
            PLAIN,
        )
        .unwrap();
        assert_eq!(
            lines,
            [
                "  個別設定を新規作成",
                "  + issue:read     課題の一覧・表示",
                "  + comment:write  コメントの追加",
            ]
        );
        let lines = change_lines(
            None,
            &Edit::Set(PermissionTarget::Default, BTreeSet::new()),
            PLAIN,
        )
        .unwrap();
        assert_eq!(lines, ["  default の設定を新規作成"]);
    }

    #[test]
    fn change_lines_show_added_and_removed_in_definition_order() {
        let old = perms(&["issue:read", "comment:write"]);
        let new = perms(&["issue:read", "issue:write"]);
        let lines = change_lines(Some(&old), &Edit::Set(project("MYAPP"), new), PLAIN).unwrap();
        assert_eq!(
            lines,
            [
                "  + issue:write    課題の作成・更新",
                "  - comment:write  コメントの追加",
            ]
        );
    }

    #[test]
    fn change_lines_color_signs_and_names_only() {
        let old = perms(&[]);
        let new = perms(&["issue:read"]);
        let lines = change_lines(
            Some(&old),
            &Edit::Set(project("MYAPP"), new),
            Styler::new(true),
        )
        .unwrap();
        assert_eq!(
            lines[0],
            "  \u{1b}[32m+ issue:read\u{1b}[0m  \u{1b}[2m課題の一覧・表示\u{1b}[0m"
        );
    }

    #[test]
    fn change_lines_none_when_unchanged_and_single_line_for_remove() {
        let same = perms(&["issue:read"]);
        assert!(
            change_lines(
                Some(&same),
                &Edit::Set(project("MYAPP"), same.clone()),
                PLAIN
            )
            .is_none()
        );
        let lines = change_lines(Some(&same), &Edit::Remove(key("MYAPP")), PLAIN).unwrap();
        assert_eq!(lines, ["  - MYAPP の個別設定を削除"]);
    }
}
