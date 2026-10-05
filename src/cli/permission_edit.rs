//! `permission edit` の対話部分。選択肢や変更内容の組み立ては `permission_edit` に分けてある。

use std::io::IsTerminal;
use std::path::Path;

use inquire::error::InquireError;
use inquire::list_option::ListOption;
use inquire::ui::{Color, RenderConfig, StyleSheet, Styled};
use inquire::validator::Validation;
use inquire::{Confirm, MultiSelect, Select};
use serde::Serialize;

use super::permission::EditArgs;
use crate::config::{self, ConfigLayer};
use crate::error::BalomaError;
use crate::models::Project;
use crate::output::{Output, OutputFormat, format_permission_table_lines};
use crate::permission::{Permission, PermissionLayers, PermissionTarget};
use crate::permission_edit::{
    Edit, LayerFile, LayerSelection, ProjectEntry, Row, Styler, TargetChoice, addable_projects,
    apply_edit, change_lines, denied_message, display_path, existing_entry, globally_denied,
    initial_permissions, layer_heading, layer_id, layer_project_keys, layer_rows, local_file,
    permission_rows, project_names, project_rows, score, select_layer, target_rows,
};
use crate::project_key::ProjectKey;
use crate::service::Service;

const HELP_SELECT: &str = "↑↓ 移動  Enter 選択  Esc 中止";
const HELP_FILTER: &str = "文字で絞り込み  ↑↓ 移動  Enter 選択  Esc 中止";
const HELP_MULTI: &str = "↑↓ 移動  Space 切替  Enter 確定  Esc 中止";
const PAGE_SIZE: usize = 10;

pub(super) async fn run(args: EditArgs, output: &Output) -> Result<i32, BalomaError> {
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(BalomaError::terminal_required());
    }

    let loaded = config::load()?;
    let layers = loaded.permission_layers();
    let ui = Ui::new();
    let cwd = std::env::current_dir().ok();
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    let paths = PathDisplay {
        cwd: cwd.as_deref(),
        home: home.as_deref(),
    };

    let file = choose_layer(&args, &layers, &ui, &paths, output)?;
    let projects = match args.target {
        Some(_) => None,
        None => Some(fetch_projects(&loaded).await),
    };
    let selected = match args.target {
        Some(target) => Selected::Target(target),
        None => choose_target(
            &layers,
            file.layer,
            projects.as_ref().expect("対象を選ぶときは取得している"),
            &ui,
        )?,
    };

    let (target, edit) = match selected {
        Selected::Remove(key) => (PermissionTarget::Project(key), Edit::Remove),
        Selected::Target(target) => {
            let permissions = choose_permissions(&layers, file.layer, &target, &ui)?;
            (target, Edit::Set(permissions))
        }
    };

    let existing = existing_entry(&layers, file.layer, &target);
    let Some(changes) = change_lines(&target, existing, &edit, ui.styler) else {
        output.note_styled_lines(&[String::new(), "変更はありません".to_string()]);
        return Ok(0);
    };

    let after = apply_edit(&layers, file.layer, &target, &edit);
    let shown_path = paths.show(&file.path);
    let mut lines = vec![String::new(), ui.styler.bold("変更内容")];
    lines.extend(changes);
    lines.push(String::new());
    lines.push(ui.styler.bold(&format!("保存後に {target} で有効な権限")));
    lines.extend(format_permission_table_lines(
        &target,
        &after.breakdown(&target),
    ));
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
        Edit::Set(permissions) => {
            config::set_permissions_entry(file.layer, &file.path, &target, permissions)?;
        }
        Edit::Remove => {
            config::remove_permissions_entry(file.layer, &file.path, &target)?;
        }
    }
    output.note(format!("保存しました: {shown_path}"));

    if output.format() == OutputFormat::Json {
        output.write_json_data(&SaveJson {
            layer: layer_id(file.layer),
            path: file.path.display().to_string(),
            target: target.to_string(),
            permissions: match &edit {
                Edit::Set(permissions) => {
                    Some(permissions.iter().map(Permission::to_string).collect())
                }
                Edit::Remove => None,
            },
        })?;
    }
    Ok(0)
}

#[derive(Serialize)]
struct SaveJson {
    layer: &'static str,
    path: String,
    target: String,
    permissions: Option<Vec<String>>,
}

struct PathDisplay<'a> {
    cwd: Option<&'a Path>,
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

fn map_inquire(error: InquireError) -> BalomaError {
    match error {
        InquireError::OperationCanceled => BalomaError::cancelled(),
        InquireError::OperationInterrupted => BalomaError::interrupted(),
        InquireError::NotTTY => BalomaError::terminal_required(),
        other => BalomaError::internal_error(format!("対話入力に失敗しました: {other}")),
    }
}

fn choose_layer(
    args: &EditArgs,
    layers: &PermissionLayers,
    ui: &Ui,
    paths: &PathDisplay<'_>,
    output: &Output,
) -> Result<LayerFile, BalomaError> {
    let global = LayerFile {
        layer: ConfigLayer::Global,
        path: layers
            .global_config_path()
            .map(Path::to_path_buf)
            .or_else(config::config_file_path)
            .ok_or_else(|| BalomaError::internal_error("設定ディレクトリを解決できません"))?,
        is_new: false,
    };
    let local = local_file(
        layers.local_config_path(),
        paths.cwd.and_then(config::new_local_config_path),
    );

    match select_layer(args.global, args.local, local.is_some())? {
        LayerSelection::Fixed(layer) => {
            let file = match (layer, local) {
                (ConfigLayer::Local, Some(local)) => local,
                _ => global,
            };
            let heading = layer_heading(&file, &paths.show(&file.path), ui.styler);
            output.note_styled_lines(&[heading]);
            Ok(file)
        }
        LayerSelection::Ask => {
            let files = [global, local.expect("質問するときはローカルの候補がある")];
            let rows = layer_rows(&files, paths.cwd, paths.home, ui.styler);
            let row = Select::new("編集する設定", rows)
                .without_filtering()
                .with_help_message(HELP_SELECT)
                .with_formatter(&|option| option.value.answer.clone())
                .with_render_config(ui.render_config)
                .prompt()
                .map_err(map_inquire)?;
            Ok(files
                .into_iter()
                .find(|file| file.layer == row.value)
                .expect("選択肢はファイルの候補から作っている"))
        }
    }
}

async fn fetch_projects(loaded: &config::LoadedConfig) -> Result<Vec<Project>, BalomaError> {
    Service::from_loaded(loaded)?.list_projects().await
}

enum Selected {
    Target(PermissionTarget),
    Remove(ProjectKey),
}

fn choose_target(
    layers: &PermissionLayers,
    layer: ConfigLayer,
    projects: &Result<Vec<Project>, BalomaError>,
    ui: &Ui,
) -> Result<Selected, BalomaError> {
    let keys = layer_project_keys(layers, layer);
    let names = projects
        .as_ref()
        .map(|p| project_names(p))
        .unwrap_or_default();
    let rows = target_rows(&keys, &names, ui.styler);
    let row = Select::new("編集する対象", rows)
        .without_filtering()
        .with_page_size(PAGE_SIZE)
        .with_help_message(HELP_SELECT)
        .with_formatter(&|option| option.value.answer.clone())
        .with_render_config(ui.render_config)
        .prompt()
        .map_err(map_inquire)?;

    match row.value {
        TargetChoice::Target(target) => Ok(Selected::Target(target)),
        TargetChoice::Add => {
            let projects = projects.as_ref().map_err(Clone::clone)?;
            let entries = addable_projects(projects, &keys);
            if entries.is_empty() {
                return Err(BalomaError::invalid_request(
                    "追加できるプロジェクトがありません",
                    None,
                ));
            }
            let entry = choose_project("追加する個別設定", entries, ui)?;
            Ok(Selected::Target(PermissionTarget::Project(entry.key)))
        }
        TargetChoice::Remove => {
            let entries = keys
                .into_iter()
                .map(|key| ProjectEntry {
                    name: names.get(key.as_str()).cloned(),
                    key,
                })
                .collect();
            let entry = choose_project("削除する個別設定", entries, ui)?;
            Ok(Selected::Remove(entry.key))
        }
    }
}

fn choose_project(
    message: &str,
    entries: Vec<ProjectEntry>,
    ui: &Ui,
) -> Result<ProjectEntry, BalomaError> {
    let row = Select::new(message, project_rows(entries, ui.styler))
        .with_page_size(PAGE_SIZE)
        .with_help_message(HELP_FILTER)
        .with_scorer(&|input, row: &Row<ProjectEntry>, _, _| {
            score(input, row.value.key.as_str(), row.value.name.as_deref())
        })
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
