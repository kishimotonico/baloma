//! `permission edit` の対話部分。選択肢や変更内容の組み立ては `permission_edit` に分けてある。

use std::io::IsTerminal;
use std::path::Path;

use inquire::error::InquireError;
use inquire::list_option::ListOption;
use inquire::ui::{Color, RenderConfig, StyleSheet, Styled};
use inquire::validator::Validation;
use inquire::{Confirm, MultiSelect, Select};

use std::collections::{BTreeMap, BTreeSet};

use super::permission::EditArgs;
use crate::config::{self, ConfigLayer};
use crate::environment::Environment;
use crate::error::{BalomaError, ErrorKind};
use crate::models::Project;
use crate::output::Output;
use crate::output::text::permission_table_lines;
use crate::permission::{Permission, PermissionLayers, PermissionTarget};
use crate::permission_edit::{
    Edit, LayerChoice, LayerFile, ProjectEntry, ResolvedTarget, Row, Styler, TargetChoice,
    addable_projects, apply_edit, change_lines, denied_message, display_path, existing_entry,
    globally_denied, initial_permissions, layer_heading, layer_project_keys, layer_rows,
    local_file, no_space_error, permission_rows, project_names, project_rows, removable_projects,
    resolve_target, score, select_layer, sort_by_score, target_rows, target_score,
};
use crate::project_key::ProjectKey;
use crate::service::Service;
use crate::space::SpaceHost;

const HELP_SELECT: &str = "↑↓ 移動  Enter 選択  Esc 中止";
const HELP_FILTER: &str = "文字で絞り込み  ↑↓ 移動  Enter 選択  Esc 中止";
const HELP_MULTI: &str = "↑↓ 移動  Space 切替  Enter 確定  Esc 中止";
const PAGE_SIZE: usize = 10;

/// エージェントに設定ファイルの書き換えを誘わないよう、hint に設定ファイルのパスや書き換え方は出さない。
fn terminal_required() -> BalomaError {
    BalomaError::new(
        ErrorKind::TerminalRequired,
        "permission edit は端末から人間のユーザーが実行するコマンドです",
        Some("権限を変えたい場合は利用者に依頼してください".to_string()),
    )
}

pub(super) async fn run(
    args: EditArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(terminal_required());
    }

    let settings = config::load(&env.paths, &env.vars)?;
    let layers = &settings.permissions;
    let known_hosts: BTreeSet<SpaceHost> = layers
        .hosts()
        .into_iter()
        .chain(settings.credentials.hosts().cloned())
        .collect();
    let ui = Ui::new();
    let cwd = env
        .paths
        .cwd
        .as_deref()
        .ok_or_else(|| BalomaError::internal_error("カレントディレクトリを取得できません"))?;
    let paths = PathDisplay {
        cwd,
        home: env.paths.home.as_deref(),
    };

    let global_path = config::global_config_file(&env.paths)?;
    let file = choose_layer(&args, layers, global_path, &ui, &paths, output)?;
    let selected = match resolve_target(args.target.as_ref(), args.space.as_ref(), &known_hosts)? {
        ResolvedTarget::Target(target) => Selected::Target(target),
        ResolvedTarget::NeedSpace(key) => {
            let hosts: Vec<SpaceHost> = known_hosts.iter().cloned().collect();
            let host = choose_space("編集するスペース", &hosts, &ui)?;
            Selected::Target(PermissionTarget::Project(host, key))
        }
        ResolvedTarget::Ask => {
            let hosts: Vec<SpaceHost> = match &args.space {
                Some(host) => vec![host.clone()],
                None => known_hosts.iter().cloned().collect(),
            };
            let show_common = args.space.is_none();
            choose_target(&settings, env, file.layer, &hosts, show_common, &ui, output).await?
        }
    };

    let edit = match selected {
        Selected::Remove(host, key) => Edit::Remove(host, key),
        Selected::Target(target) => {
            let permissions = choose_permissions(layers, file.layer, &target, &ui)?;
            Edit::Set(target, permissions)
        }
    };
    let target = edit.target();

    let existing = existing_entry(layers, file.layer, &target);
    let Some(changes) = change_lines(existing, &edit, ui.styler) else {
        output.note_styled_lines(&[String::new(), "変更はありません".to_string()]);
        return Ok(());
    };

    let after = apply_edit(layers, &file, &edit);
    let shown_path = paths.show(&file.path);
    let mut lines = vec![String::new(), ui.styler.bold("変更内容")];
    lines.extend(changes);
    lines.push(String::new());
    lines.push(ui.styler.bold(&format!("保存後に {target} で有効な権限")));
    lines.extend(permission_table_lines(&target, &after.breakdown(&target)));
    if file.is_new {
        lines.push(ui.styler.dim(&format!("{shown_path} を作成します")));
    }
    lines.push(String::new());
    output.note_styled_lines(&lines);

    let save = Confirm::new("保存しますか")
        .with_default(true)
        .with_formatter(&|yes| if yes { "はい" } else { "いいえ" }.to_string())
        .with_render_config(ui.render_config)
        .prompt()
        .map_err(map_inquire)?;
    if !save {
        return Err(BalomaError::cancelled());
    }

    match &edit {
        Edit::Set(_, permissions) => {
            config::set_permissions_entry(file.layer, &file.path, &target, permissions)?;
        }
        Edit::Remove(..) => {
            config::remove_permissions_entry(file.layer, &file.path, &target)?;
        }
    }
    output.note(format!("保存しました: {shown_path}"));
    Ok(())
}

struct PathDisplay<'a> {
    cwd: &'a Path,
    home: Option<&'a Path>,
}

impl PathDisplay<'_> {
    fn show(&self, path: &Path) -> String {
        display_path(path, self.cwd, self.home)
    }
}

struct Ui {
    styler: Styler,
    render_config: RenderConfig<'static>,
}

impl Ui {
    fn new() -> Self {
        let color =
            anstream::AutoStream::choice(&std::io::stderr()) != anstream::ColorChoice::Never;
        Self {
            styler: Styler::new(color),
            render_config: render_config(color),
        }
    }
}

fn render_config(color: bool) -> RenderConfig<'static> {
    if !color {
        return RenderConfig::empty().with_answered_prompt_prefix(Styled::new("✓"));
    }
    let cyan = Color::DarkCyan;
    let green = Color::DarkGreen;
    RenderConfig::empty()
        .with_prompt_prefix(Styled::new("?").with_fg(green))
        .with_answered_prompt_prefix(Styled::new("✓").with_fg(green))
        .with_highlighted_option_prefix(Styled::new(">").with_fg(cyan))
        .with_selected_option(Some(StyleSheet::new().with_fg(cyan)))
        .with_help_message(StyleSheet::new().with_fg(Color::DarkGrey))
}

pub(super) fn map_inquire(error: InquireError) -> BalomaError {
    match error {
        InquireError::OperationCanceled => BalomaError::cancelled(),
        InquireError::OperationInterrupted => BalomaError::interrupted(),
        other => BalomaError::internal_error(format!("対話入力に失敗しました: {other}")),
    }
}

fn choose_layer(
    args: &EditArgs,
    layers: &PermissionLayers,
    global_path: &Path,
    ui: &Ui,
    paths: &PathDisplay<'_>,
    output: &Output,
) -> Result<LayerFile, BalomaError> {
    let global = LayerFile {
        layer: ConfigLayer::Global,
        is_new: !global_path.exists(),
        path: global_path.to_path_buf(),
    };
    let local = local_file(
        layers.local_config_path(),
        config::new_local_config_path(paths.cwd),
    );

    match select_layer(global, local, args.global, args.local)? {
        LayerChoice::Fixed(file) => {
            let heading = layer_heading(&file, &paths.show(&file.path), ui.styler);
            output.note_styled_lines(&[heading]);
            Ok(file)
        }
        LayerChoice::Ask { global, local } => {
            let rows = layer_rows(
                &[global.clone(), local.clone()],
                paths.cwd,
                paths.home,
                ui.styler,
            );
            let row = Select::new("編集する設定", rows)
                .without_filtering()
                .with_help_message(HELP_SELECT)
                .with_formatter(&|option| option.value.answer.clone())
                .with_render_config(ui.render_config)
                .prompt()
                .map_err(map_inquire)?;
            Ok(match row.value {
                ConfigLayer::Global => global,
                ConfigLayer::Local => local,
            })
        }
    }
}

type ProjectLists = BTreeMap<SpaceHost, Result<Vec<Project>, BalomaError>>;

/// `hosts` のプロジェクト一覧。取得できなかったスペースはエラーのまま持ち、追加を選んだときに返す。
async fn fetch_projects(
    settings: &config::Settings,
    env: &Environment,
    output: &Output,
    hosts: &[SpaceHost],
) -> ProjectLists {
    let service = Service::open(
        settings,
        env.paths.cache_dir.as_deref(),
        output.rate_limit_notice(),
    );
    let service = &service;
    futures::future::join_all(hosts.iter().map(|host| async move {
        let result = if !settings.credentials.hosts().any(|known| known == host) {
            Err(BalomaError::new(
                ErrorKind::ConfigMissing,
                format!("{host} の認証情報がありません"),
                Some("baloma auth login でスペースを登録してください".to_string()),
            ))
        } else {
            match service {
                Ok(service) => match service.for_api(Some(host)) {
                    Ok(space) => space.list_projects().await,
                    Err(error) => Err(error),
                },
                Err(error) => Err(error.clone()),
            }
        };
        (host.clone(), result)
    }))
    .await
    .into_iter()
    .collect()
}

/// スペースを決める。複数あれば選ばせる。
fn choose_space(message: &str, hosts: &[SpaceHost], ui: &Ui) -> Result<SpaceHost, BalomaError> {
    match hosts {
        [] => Err(no_space_error()),
        [only] => Ok(only.clone()),
        _ => Select::new(message, hosts.to_vec())
            .without_filtering()
            .with_page_size(PAGE_SIZE)
            .with_help_message(HELP_SELECT)
            .with_render_config(ui.render_config)
            .prompt()
            .map_err(map_inquire),
    }
}

enum Selected {
    Target(PermissionTarget),
    Remove(SpaceHost, ProjectKey),
}

/// プロジェクト一覧を取得できなくても対象の質問は出し、取得できなかったエラーは
/// 「個別設定を追加」を選んだときに返す。`hosts` は一覧に出すスペース。
async fn choose_target(
    settings: &config::Settings,
    env: &Environment,
    layer: ConfigLayer,
    hosts: &[SpaceHost],
    show_common: bool,
    ui: &Ui,
    output: &Output,
) -> Result<Selected, BalomaError> {
    let layers = &settings.permissions;
    let mut lists = fetch_projects(settings, env, output, hosts).await;
    let names: BTreeMap<SpaceHost, BTreeMap<String, String>> = lists
        .iter()
        .filter_map(|(host, list)| Some((host.clone(), project_names(list.as_ref().ok()?))))
        .collect();
    let rows = target_rows(hosts, show_common, layers, layer, &names, ui.styler);
    let show_host = hosts.len() > 1;
    let row = Select::new("編集する対象", rows)
        .with_page_size(PAGE_SIZE)
        .with_help_message(HELP_FILTER)
        .with_scorer(&|input, row: &Row<TargetChoice>, _, _| {
            target_score(input, row, show_host, &names)
        })
        .with_sorter(&sort_by_score)
        .with_formatter(&|option| option.value.answer.clone())
        .with_render_config(ui.render_config)
        .prompt()
        .map_err(map_inquire)?;

    match row.value {
        TargetChoice::Target(target) => Ok(Selected::Target(target)),
        TargetChoice::Add => {
            let host = choose_space("個別設定を追加するスペース", hosts, ui)?;
            let projects = lists.remove(&host).expect("一覧に出したスペース")?;
            let existing = layer_project_keys(layers, layer, &host);
            let entries = addable_projects(&host, &projects, &existing);
            if entries.is_empty() {
                return Err(BalomaError::invalid_request(
                    "追加できるプロジェクトがありません",
                    None,
                ));
            }
            let entry = choose_project("追加する個別設定", entries, false, ui)?;
            Ok(Selected::Target(entry.target()))
        }
        TargetChoice::Remove => {
            let entries = removable_projects(hosts, layers, layer, &names);
            let entry = choose_project("削除する個別設定", entries, hosts.len() > 1, ui)?;
            Ok(Selected::Remove(entry.host, entry.key))
        }
    }
}

fn choose_project(
    message: &str,
    entries: Vec<ProjectEntry>,
    show_host: bool,
    ui: &Ui,
) -> Result<ProjectEntry, BalomaError> {
    let row = Select::new(message, project_rows(entries, show_host, ui.styler))
        .with_page_size(PAGE_SIZE)
        .with_help_message(HELP_FILTER)
        .with_scorer(&|input, row: &Row<ProjectEntry>, _, _| {
            score(
                input,
                &row.value.label(show_host),
                row.value.name.as_deref(),
            )
        })
        .with_sorter(&sort_by_score)
        .with_formatter(&|option| option.value.answer.clone())
        .with_render_config(ui.render_config)
        .prompt()
        .map_err(map_inquire)?;
    Ok(row.value)
}

fn choose_permissions(
    layers: &PermissionLayers,
    layer: ConfigLayer,
    target: &PermissionTarget,
    ui: &Ui,
) -> Result<std::collections::BTreeSet<Permission>, BalomaError> {
    let initial = initial_permissions(layers, layer, target);
    let denied = globally_denied(layers, layer, target);
    let rows = permission_rows(target, &denied, ui.styler);
    let checked: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| initial.contains(&row.value))
        .map(|(index, _)| index)
        .collect();
    let page_size = rows.len();
    let message = format!("{target} の権限");

    let selected = MultiSelect::new(&message, rows)
        .with_default(&checked)
        .without_filtering()
        .with_page_size(page_size)
        .with_help_message(HELP_MULTI)
        .with_formatter(&|options| {
            if options.is_empty() {
                "なし".to_string()
            } else {
                options
                    .iter()
                    .map(|option| option.value.answer.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        })
        .with_validator(move |options: &[ListOption<&Row<Permission>>]| {
            let rejected: Vec<Permission> = options
                .iter()
                .map(|option| option.value.value)
                .filter(|permission| denied.contains(permission))
                .collect();
            if rejected.is_empty() {
                Ok(Validation::Valid)
            } else {
                Ok(Validation::Invalid(denied_message(&rejected).into()))
            }
        })
        .with_render_config(ui.render_config)
        .prompt()
        .map_err(map_inquire)?;
    Ok(selected.into_iter().map(|row| row.value).collect())
}
