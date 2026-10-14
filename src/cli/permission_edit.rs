//! `permission edit` の対話部分。選択肢や変更内容の組み立ては `permission_edit` に分けてある。

use std::io::IsTerminal;
use std::path::Path;

use inquire::error::InquireError;
use inquire::list_option::ListOption;
use inquire::ui::{Color, RenderConfig, StyleSheet, Styled};
use inquire::validator::Validation;
use inquire::{Confirm, MultiSelect, Select};

use std::collections::BTreeSet;

use super::permission::{EditArgs, TargetArg};
use crate::config::{self, ConfigLayer};
use crate::environment::Environment;
use crate::error::{BalomaError, ErrorKind};
use crate::models::Project;
use crate::output::Output;
use crate::output::text::permission_table_lines;
use crate::permission::{Permission, PermissionLayers, PermissionTarget};
use crate::permission_edit::{
    Edit, LayerChoice, LayerFile, ProjectEntry, Row, Styler, TargetChoice, addable_projects,
    apply_edit, change_lines, denied_message, display_path, existing_entry, globally_denied,
    initial_permissions, layer_heading, layer_project_keys, layer_rows, local_file,
    permission_rows, project_names, project_rows, score, select_layer, sort_by_score, target_rows,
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
    let selected = match args.target {
        Some(TargetArg::Default) => Selected::Target(PermissionTarget::Common),
        Some(TargetArg::Project(key)) => {
            let host = choose_space(&known_hosts, &ui)?;
            Selected::Target(PermissionTarget::Project(host, key))
        }
        None => {
            let space = if known_hosts.is_empty() {
                None
            } else {
                Some(choose_space(&known_hosts, &ui)?)
            };
            choose_target(&settings, env, file.layer, space.as_ref(), &ui, output).await?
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

async fn fetch_projects(
    settings: &config::Settings,
    env: &Environment,
    output: &Output,
    host: &SpaceHost,
) -> Result<Vec<Project>, BalomaError> {
    let services = Service::open(
        settings,
        env.paths.cache_dir.as_deref(),
        output.rate_limit_notice(),
    )?;
    services.for_api(Some(host))?.list_projects().await
}

/// 編集するスペースを決める。複数あれば選ばせる。
fn choose_space(known_hosts: &BTreeSet<SpaceHost>, ui: &Ui) -> Result<SpaceHost, BalomaError> {
    let hosts: Vec<SpaceHost> = known_hosts.iter().cloned().collect();
    match hosts.as_slice() {
        [] => Err(BalomaError::invalid_request(
            "権限を編集するスペースがありません",
            Some("baloma auth login でスペースを登録してください".to_string()),
        )),
        [only] => Ok(only.clone()),
        _ => Select::new("編集するスペース", hosts)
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
/// 「個別設定を追加」を選んだときに返す。`space` は個別設定を扱うスペース(なければ全体の既定だけ選べる)。
async fn choose_target(
    settings: &config::Settings,
    env: &Environment,
    layer: ConfigLayer,
    space: Option<&SpaceHost>,
    ui: &Ui,
    output: &Output,
) -> Result<Selected, BalomaError> {
    let layers = &settings.permissions;
    let projects = match space {
        Some(host) => fetch_projects(settings, env, output, host).await,
        None => Ok(Vec::new()),
    };
    let keys = space
        .map(|host| layer_project_keys(layers, layer, host))
        .unwrap_or_default();
    let names = projects
        .as_ref()
        .map(|p| project_names(p))
        .unwrap_or_default();
    let rows = target_rows(space, &keys, &names, ui.styler);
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
            let host = space.expect("スペースがあるときだけ選べる");
            let entries = addable_projects(&projects?, &keys);
            if entries.is_empty() {
                return Err(BalomaError::invalid_request(
                    "追加できるプロジェクトがありません",
                    None,
                ));
            }
            let entry = choose_project("追加する個別設定", entries, ui)?;
            Ok(Selected::Target(PermissionTarget::Project(
                host.clone(),
                entry.key,
            )))
        }
        TargetChoice::Remove => {
            let host = space.expect("スペースがあるときだけ選べる");
            let entries = keys
                .into_iter()
                .map(|key| ProjectEntry {
                    name: names.get(key.as_str()).cloned(),
                    key,
                })
                .collect();
            let entry = choose_project("削除する個別設定", entries, ui)?;
            Ok(Selected::Remove(host.clone(), entry.key))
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
