//! 設定ファイルの書き込み。対象のキーだけを書き換え、ほかの記述やコメントは残す。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

use super::{credentials_format_error, read_optional_config};
use crate::atomic_write;
use crate::error::BalomaError;
use crate::permission::{Permission, PermissionTarget};
use crate::secrets::ApiKey;
use crate::space::SpaceHost;

/// `auth login` の保存。`[spaces."<ホスト>"]` の `api_key` を書く(登録済みなら上書き)。`here` があれば
/// `usable_in` にその場所を加える(重複させない)。
/// ほかのスペースやコメントはそのまま残す。ファイルは 0600、親ディレクトリは作るときだけ 0700 にする。
pub(crate) fn save_credential(
    path: &Path,
    host: &SpaceHost,
    api_key: &ApiKey,
    here: Option<&Path>,
) -> Result<(), BalomaError> {
    let mut doc = read_document(path, "認証情報ファイル", true)?.unwrap_or_default();
    let spaces = child_table(doc.as_table_mut(), "spaces", Some(implicit_table))?
        .expect("作成するときは必ず返す");
    let space =
        child_table(spaces, host.as_str(), Some(Table::new))?.expect("作成するときは必ず返す");
    let mut new_value = Value::from(api_key.expose());
    if let Some(old) = space.get("api_key").and_then(Item::as_value) {
        *new_value.decor_mut() = old.decor().clone();
    }
    space.insert("api_key", Item::Value(new_value));
    if let Some(place) = here {
        add_usable_in(space, place)?;
    }
    write_private(&doc, path)
}

fn add_usable_in(space: &mut dyn TableLike, place: &Path) -> Result<(), BalomaError> {
    let place = place.to_str().ok_or_else(|| {
        BalomaError::config_invalid(format!(
            "UTF-8 でないパスは usable_in に保存できません: {}",
            place.display()
        ))
    })?;
    if space.get("usable_in").is_none() {
        space.insert(
            "usable_in",
            Item::Value(Value::from(toml_edit::Array::from_iter([place]))),
        );
        return Ok(());
    }
    let array = space
        .get_mut("usable_in")
        .and_then(Item::as_array_mut)
        .ok_or_else(|| BalomaError::config_invalid("usable_in が配列ではありません"))?;
    if !array.iter().any(|item| item.as_str() == Some(place)) {
        array.push(place);
    }
    Ok(())
}

/// `auth logout` の保存。`[spaces."<ホスト>"]` の項目ごと消す。消したかどうかを返す。
pub(crate) fn remove_credential(path: &Path, host: &SpaceHost) -> Result<bool, BalomaError> {
    let Some(mut doc) = read_document(path, "認証情報ファイル", true)? else {
        return Ok(false);
    };
    let Some(spaces) = child_table(doc.as_table_mut(), "spaces", None)? else {
        return Ok(false);
    };
    if spaces.remove(host.as_str()).is_none() {
        return Ok(false);
    }
    write_private(&doc, path)?;
    Ok(true)
}

/// 権限を書き換える層。ファイルの作り方(パーミッション)が異なる。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigLayer {
    Global,
    Local,
}

impl ConfigLayer {
    /// 既存ファイルのパーミッションを引き継ぐ。新規作成のときは、グローバルは 0600 のファイルと
    /// 0700 の親ディレクトリ、ローカルは一時ファイルの既定(unix は 0600)で、親ディレクトリには触れない。
    fn write(self, doc: &DocumentMut, path: &Path) -> Result<(), BalomaError> {
        let permissions = fs::metadata(path)
            .ok()
            .map(|metadata| metadata.permissions());
        match (self, permissions) {
            (Self::Global, None) => write_private(doc, path),
            (_, permissions) => {
                atomic_write::replace(path, doc.to_string().as_bytes(), permissions)
                    .map_err(|e| write_error(path, e))
            }
        }
    }
}

/// `path` の `target` の `permissions` を置き換える(なければ追加、ファイルがなければ新規作成)。
/// 配列は権限の定義順で書く。プロジェクトの個別設定を新しく作るときは `projects.<キー>.permissions` の
/// ドット付きキーで書く。
pub(crate) fn set_permissions_entry(
    layer: ConfigLayer,
    path: &Path,
    target: &PermissionTarget,
    permissions: &BTreeSet<Permission>,
) -> Result<(), BalomaError> {
    let mut doc = read_document(path, "設定ファイル", false)?.unwrap_or_default();
    let table = target_table(&mut doc, target, true)?.expect("作成するときは必ず返す");

    let mut array = toml_edit::Array::new();
    for permission in permissions {
        array.push(permission.to_string());
    }
    let mut new_value = Value::from(array);
    if let Some(old) = table.get(PERMISSIONS_KEY).and_then(Item::as_value) {
        *new_value.decor_mut() = old.decor().clone();
    }
    table.insert(PERMISSIONS_KEY, Item::Value(new_value));
    layer.write(&doc, path)
}

/// `path` から `target` の `permissions` を削除する。ファイル・テーブル・キーのいずれかが
/// なければ何もしない(ファイルに触れない)。個別設定が空になったテーブルは取り除く。
pub(crate) fn remove_permissions_entry(
    layer: ConfigLayer,
    path: &Path,
    target: &PermissionTarget,
) -> Result<(), BalomaError> {
    let Some(mut doc) = read_document(path, "設定ファイル", false)? else {
        return Ok(());
    };
    let Some(table) = target_table(&mut doc, target, false)? else {
        return Ok(());
    };
    if table.remove(PERMISSIONS_KEY).is_none() {
        return Ok(());
    }
    let emptied = table.is_empty();
    if emptied && let PermissionTarget::Project(host, key) = target {
        prune_project(&mut doc, host, key.as_str())?;
    }
    layer.write(&doc, path)
}

const PERMISSIONS_KEY: &str = "permissions";

/// `target` の `permissions` を持つテーブル。`create` が偽なら `None` を返しうる。
fn target_table<'a>(
    doc: &'a mut DocumentMut,
    target: &PermissionTarget,
    create: bool,
) -> Result<Option<&'a mut dyn TableLike>, BalomaError> {
    let root: &mut dyn TableLike = doc.as_table_mut();
    let (host, project) = match target {
        PermissionTarget::Common => return Ok(Some(root)),
        PermissionTarget::Space(host) => (host, None),
        PermissionTarget::Project(host, key) => (host, Some(key.as_str())),
    };
    let make = |make: MakeTable| create.then_some(make);
    let Some(spaces) = child_table(root, "spaces", make(implicit_table))? else {
        return Ok(None);
    };
    let Some(space) = child_table(spaces, host.as_str(), make(Table::new))? else {
        return Ok(None);
    };
    let Some(project) = project else {
        return Ok(Some(space));
    };
    let Some(projects) = child_table(space, "projects", make(dotted_table))? else {
        return Ok(None);
    };
    child_table(projects, project, make(dotted_table))
}

/// 個別設定の `permissions` を消した後に空になったプロジェクトのテーブルと、空になった `projects` を取り除く。
fn prune_project(doc: &mut DocumentMut, host: &SpaceHost, key: &str) -> Result<(), BalomaError> {
    let Some(spaces) = child_table(doc.as_table_mut(), "spaces", None)? else {
        return Ok(());
    };
    let Some(space) = child_table(spaces, host.as_str(), None)? else {
        return Ok(());
    };
    let Some(projects) = child_table(space, "projects", None)? else {
        return Ok(());
    };
    projects.remove(key);
    let emptied = projects.is_empty();
    if emptied {
        space.remove("projects");
    }
    Ok(())
}

fn implicit_table() -> Table {
    let mut table = Table::new();
    table.set_implicit(true);
    table
}

fn dotted_table() -> Table {
    let mut table = Table::new();
    table.set_dotted(true);
    table
}

type MakeTable = fn() -> Table;

/// `parent` の `key` のテーブル。なければ `create` で作る(`None` なら `Ok(None)`)。
/// テーブルでないものがあれば設定エラー。
fn child_table<'a>(
    parent: &'a mut dyn TableLike,
    key: &str,
    create: Option<MakeTable>,
) -> Result<Option<&'a mut dyn TableLike>, BalomaError> {
    if parent.get(key).is_none() {
        match create {
            Some(make) => {
                parent.insert(key, Item::Table(make()));
            }
            None => return Ok(None),
        }
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_like_mut)
        .map(Some)
        .ok_or_else(|| BalomaError::config_invalid(format!("{key} がテーブルではありません")))
}

/// 既存ファイルを `DocumentMut` として読み込む。ファイルがなければ `None`。
/// `secret` のときは、エラーに TOML のメッセージを含めない。
fn read_document(
    path: &Path,
    label: &str,
    secret: bool,
) -> Result<Option<DocumentMut>, BalomaError> {
    read_optional_config(path, label)?
        .map(|content| {
            content.parse::<DocumentMut>().map_err(|e| {
                if secret {
                    return credentials_format_error(path, &content, e.span());
                }
                BalomaError::config_invalid(format!(
                    "{label}の形式が不正です ({}): {e}",
                    path.display()
                ))
            })
        })
        .transpose()
}

/// `doc` を `path` へ 0600 で書き込む。親ディレクトリは作るときだけ 0700 にする。
fn write_private(doc: &DocumentMut, path: &Path) -> Result<(), BalomaError> {
    atomic_write::write_private(path, doc.to_string().as_bytes()).map_err(|e| write_error(path, e))
}

fn write_error(path: &Path, error: std::io::Error) -> BalomaError {
    BalomaError::internal_error(format!(
        "設定ファイルを保存できません ({}): {error}",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_key::ProjectKey;

    fn host(value: &str) -> SpaceHost {
        SpaceHost::parse_config(value).unwrap()
    }

    fn acme() -> SpaceHost {
        host("acme.backlog.jp")
    }

    fn project(key: &str) -> PermissionTarget {
        PermissionTarget::Project(acme(), ProjectKey::parse_strict(key).unwrap())
    }

    fn space() -> PermissionTarget {
        PermissionTarget::Space(acme())
    }

    fn permission_set(items: &[&str]) -> BTreeSet<Permission> {
        items.iter().map(|s| s.parse().unwrap()).collect()
    }

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    const FIXTURE_CONFIG: &str = r#"# baloma のグローバル設定
default_project = "CLIENT" # 既定プロジェクト
done_statuses = ["処理済み", "完了"] # 完了扱いの状態

# 全体の既定
permissions = ["issue:read"] # 全体

[spaces."acme.backlog.jp"]
permissions = ["issue:read", "comment:read"] # acme の既定
projects.CLIENT.permissions = ["issue:read"] # 個別
projects.INFRA.permissions = ["issue:read", "issue:write"]

[spaces."myco.backlog.com"]
done_statuses = ["完了"]
"#;

    /// 書き換えた結果が設定として読めること
    fn assert_loadable(content: &str) {
        let dir = tempdir();
        let path = dir.path().join("config.toml");
        super::super::parse_config_file(content, &path, "設定ファイル").unwrap();
    }

    #[test]
    fn save_credential_creates_file_and_overwrites_existing_host() {
        let dir = tempdir();
        let path = dir.path().join("baloma").join("credentials.toml");

        save_credential(&path, &acme(), &ApiKey::new("first"), None).unwrap();
        save_credential(
            &path,
            &host("myco.backlog.com"),
            &ApiKey::new("other"),
            None,
        )
        .unwrap();
        save_credential(&path, &acme(), &ApiKey::new("second"), None).unwrap();

        let credentials = super::super::read_credentials_file(&path).unwrap();
        assert_eq!(credentials.len(), 2);
        assert_eq!(credentials[&acme()].api_key.expose(), "second");
        assert_eq!(
            credentials[&host("myco.backlog.com")].api_key.expose(),
            "other"
        );
        let content = fs::read_to_string(&path).unwrap();
        assert!(
            content.contains("[spaces.\"acme.backlog.jp\"]"),
            "{content}"
        );
        assert!(!content.contains("[spaces]"), "{content}");
    }

    #[test]
    fn save_credential_keeps_comments_and_other_spaces() {
        let dir = tempdir();
        let path = dir.path().join("credentials.toml");
        fs::write(
            &path,
            "# メモ\n[spaces.\"myco.backlog.com\"]\napi_key = \"xxxx\" # 会社\n",
        )
        .unwrap();

        save_credential(&path, &acme(), &ApiKey::new("yyyy"), None).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.starts_with("# メモ\n"));
        assert!(content.contains("api_key = \"xxxx\" # 会社"));
        assert!(content.contains("api_key = \"yyyy\""));
    }

    #[test]
    fn save_credential_here_adds_the_place_without_duplicates() {
        let dir = tempdir();
        let path = dir.path().join("credentials.toml");
        let usable = || {
            super::super::read_credentials_file(&path).unwrap()[&acme()]
                .usable_in
                .clone()
        };
        let key = ApiKey::new("k");

        let project = dir.path().join("work").join("案件");
        let other = dir.path().join("work").join("other");

        save_credential(&path, &acme(), &key, None).unwrap();
        assert_eq!(usable(), None);

        save_credential(&path, &acme(), &key, Some(&project)).unwrap();
        assert_eq!(usable(), Some(vec![project.clone()]));

        save_credential(&path, &acme(), &key, Some(&other)).unwrap();
        save_credential(&path, &acme(), &key, Some(&other)).unwrap();
        assert_eq!(usable(), Some(vec![project, other]));

        save_credential(&path, &acme(), &ApiKey::new("new"), None).unwrap();
        assert_eq!(usable().unwrap().len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn save_credential_rejects_non_utf8_place_before_writing() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempdir();
        let path = dir.path().join("credentials.toml");
        let place = Path::new(std::ffi::OsStr::from_bytes(b"/work/\xff"));

        let error = save_credential(&path, &acme(), &ApiKey::new("k"), Some(place)).unwrap_err();

        assert_eq!(error.code(), "config_invalid");
        assert!(!path.exists());
    }

    #[test]
    fn save_credential_keeps_comments_around_usable_in() {
        let dir = tempdir();
        let path = dir.path().join("credentials.toml");
        fs::write(
            &path,
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"a\"\nusable_in = [\"/x\"] # 場所\n\n[spaces.\"myco.backlog.com\"]\napi_key = \"m\" # 会社\n",
        )
        .unwrap();

        save_credential(&path, &acme(), &ApiKey::new("b"), Some(Path::new("/y"))).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(
            content.contains("usable_in = [\"/x\", \"/y\"] # 場所"),
            "{content}"
        );
        assert!(content.contains("api_key = \"m\" # 会社"), "{content}");
    }

    #[test]
    fn save_credential_keeps_comment_of_overwritten_key() {
        let dir = tempdir();
        let path = dir.path().join("credentials.toml");
        fs::write(
            &path,
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"xxxx\" # 本番\n",
        )
        .unwrap();

        save_credential(&path, &acme(), &ApiKey::new("yyyy"), None).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("api_key = \"yyyy\" # 本番"), "{content}");
    }

    #[test]
    fn credentials_syntax_error_does_not_quote_the_source() {
        for content in [
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"SECRET\" oops\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"SECRET\n",
            "[spaces.\"acme.backlog.jp\"]\napi_key = \"SECRET\"\napi_key = \"SECRET\"\n",
        ] {
            let dir = tempdir();
            let path = dir.path().join("credentials.toml");
            fs::write(&path, content).unwrap();

            let error = save_credential(&path, &acme(), &ApiKey::new("new"), None).unwrap_err();

            assert_eq!(error.code(), "config_invalid");
            assert!(!error.message.contains("SECRET"), "{}", error.message);
            assert!(error.message.contains("行目"), "{}", error.message);
            let hint = error.hint.unwrap();
            assert!(!hint.contains("SECRET"), "{hint}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn credentials_are_written_with_private_modes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir();
        let path = dir.path().join("baloma").join("credentials.toml");

        save_credential(&path, &acme(), &ApiKey::new("key"), None).unwrap();
        save_credential(&path, &acme(), &ApiKey::new("key2"), None).unwrap();

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }

    #[test]
    fn remove_credential_removes_only_the_host_entry() {
        let dir = tempdir();
        let path = dir.path().join("credentials.toml");
        save_credential(&path, &acme(), &ApiKey::new("a"), None).unwrap();
        save_credential(&path, &host("myco.backlog.com"), &ApiKey::new("m"), None).unwrap();

        assert!(remove_credential(&path, &acme()).unwrap());

        let credentials = super::super::read_credentials_file(&path).unwrap();
        assert_eq!(credentials.len(), 1);
        assert!(credentials.contains_key(&host("myco.backlog.com")));
        assert!(!fs::read_to_string(&path).unwrap().contains("acme"));
    }

    #[test]
    fn remove_credential_is_noop_without_file_or_entry() {
        let dir = tempdir();
        let path = dir.path().join("credentials.toml");

        assert!(!remove_credential(&path, &acme()).unwrap());
        assert!(!path.exists());

        let content = "[spaces.\"myco.backlog.com\"]\napi_key = \"m\"\n";
        fs::write(&path, content).unwrap();
        assert!(!remove_credential(&path, &acme()).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }

    #[test]
    fn remove_last_credential_leaves_loadable_file() {
        let dir = tempdir();
        let path = dir.path().join("credentials.toml");
        save_credential(&path, &acme(), &ApiKey::new("a"), None).unwrap();

        assert!(remove_credential(&path, &acme()).unwrap());

        assert!(
            super::super::read_credentials_file(&path)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn save_credential_failure_keeps_existing_path() {
        let dir = tempdir();
        let path = dir.path().join("credentials.toml");
        let marker = path.join("existing");
        fs::create_dir(&path).unwrap();
        fs::write(&marker, "keep me").unwrap();

        // ディレクトリを認証情報ファイルとして読もうとして失敗する(既存の内容は保持される)
        let error = save_credential(&path, &acme(), &ApiKey::new("key"), None).unwrap_err();

        assert_eq!(error.code(), "config_invalid");
        assert_eq!(fs::read_to_string(marker).unwrap(), "keep me");
        assert!(path.is_dir());
    }

    #[test]
    fn set_permissions_entry_replaces_only_the_target_key() {
        let dir = tempdir();
        let path = dir.path().join("config.toml");
        fs::write(&path, FIXTURE_CONFIG).unwrap();

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &space(),
            &permission_set(&["comment:read", "issue:write", "issue:read"]),
        )
        .unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains(
            r#"permissions = ["issue:read", "issue:write", "comment:read"] # acme の既定"#
        ));
        assert!(content.contains(r#"permissions = ["issue:read"] # 全体"#));
        assert!(content.contains(r#"projects.CLIENT.permissions = ["issue:read"] # 個別"#));
        assert!(content.contains(r#"projects.INFRA.permissions = ["issue:read", "issue:write"]"#));
        assert!(content.contains("# baloma のグローバル設定"));
        assert!(content.contains("# 全体の既定"));
        assert!(content.contains(r#"done_statuses = ["処理済み", "完了"] # 完了扱いの状態"#));
        assert_loadable(&content);
    }

    #[test]
    fn set_permissions_entry_replaces_common_and_project_keys() {
        let dir = tempdir();
        let path = dir.path().join("config.toml");
        fs::write(&path, FIXTURE_CONFIG).unwrap();

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &PermissionTarget::Common,
            &permission_set(&["issue:write"]),
        )
        .unwrap();
        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &project("INFRA"),
            &permission_set(&["comment:read"]),
        )
        .unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains(r#"permissions = ["issue:write"] # 全体"#));
        assert!(content.contains(r#"projects.INFRA.permissions = ["comment:read"]"#));
        assert!(content.contains(r#"permissions = ["issue:read", "comment:read"] # acme の既定"#));
        assert_loadable(&content);
    }

    #[test]
    fn set_permissions_entry_writes_new_project_setting_as_dotted_keys() {
        let dir = tempdir();
        let path = dir.path().join("config.toml");
        fs::write(&path, "# 設定\ndone_statuses = [\"完了\"]\n").unwrap();

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &project("NEWAPP"),
            &permission_set(&["attachment:read", "issue:read"]),
        )
        .unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(
            content,
            "# 設定\ndone_statuses = [\"完了\"]\n\n[spaces.\"acme.backlog.jp\"]\nprojects.NEWAPP.permissions = [\"issue:read\", \"attachment:read\"]\n"
        );
        assert_loadable(&content);

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &project("OTHER"),
            &BTreeSet::new(),
        )
        .unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("projects.OTHER.permissions = []"));
        assert!(content.contains("projects.NEWAPP.permissions = "));
        assert_loadable(&content);
    }

    #[test]
    fn set_permissions_entry_adds_to_existing_space_without_touching_others() {
        let dir = tempdir();
        let path = dir.path().join("config.toml");
        fs::write(&path, FIXTURE_CONFIG).unwrap();

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &PermissionTarget::Space(host("myco.backlog.com")),
            &permission_set(&["issue:read"]),
        )
        .unwrap();
        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &project("NEW"),
            &permission_set(&["issue:read"]),
        )
        .unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("done_statuses = [\"完了\"]\npermissions = [\"issue:read\"]"));
        assert!(content.contains("projects.NEW.permissions = [\"issue:read\"]"));
        assert_loadable(&content);
    }

    #[test]
    fn set_permissions_entry_updates_table_style_project_setting_in_place() {
        let dir = tempdir();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "[spaces.\"acme.backlog.jp\".projects.CLIENT]\npermissions = [\"issue:read\"]\n",
        )
        .unwrap();

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &project("CLIENT"),
            &permission_set(&["comment:read"]),
        )
        .unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "[spaces.\"acme.backlog.jp\".projects.CLIENT]\npermissions = [\"comment:read\"]\n"
        );
    }

    #[test]
    fn set_permissions_entry_creates_missing_file() {
        let dir = tempdir();
        let path = dir.path().join(".baloma.toml");

        set_permissions_entry(
            ConfigLayer::Local,
            &path,
            &PermissionTarget::Common,
            &permission_set(&["issue:read"]),
        )
        .unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "permissions = [\"issue:read\"]\n"
        );
    }

    #[test]
    fn set_permissions_entry_rejects_non_table_spaces() {
        let dir = tempdir();
        let path = dir.path().join("config.toml");
        fs::write(&path, "spaces = 1\n").unwrap();

        let error = set_permissions_entry(ConfigLayer::Global, &path, &space(), &BTreeSet::new())
            .unwrap_err();
        assert_eq!(error.code(), "config_invalid");
    }

    #[test]
    fn remove_permissions_entry_removes_only_the_target_key() {
        let dir = tempdir();
        let path = dir.path().join("config.toml");
        fs::write(&path, FIXTURE_CONFIG).unwrap();

        remove_permissions_entry(ConfigLayer::Global, &path, &project("CLIENT")).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(!content.contains("CLIENT.permissions"));
        assert!(content.contains(r#"projects.INFRA.permissions = ["issue:read", "issue:write"]"#));
        assert!(content.contains(r#"permissions = ["issue:read", "comment:read"] # acme の既定"#));
        assert!(content.contains("# 全体の既定"));
        assert!(content.contains(r#"default_project = "CLIENT" # 既定プロジェクト"#));
        assert_loadable(&content);
    }

    #[test]
    fn removing_the_last_project_setting_leaves_loadable_file() {
        let dir = tempdir();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "[spaces.\"acme.backlog.jp\"]\npermissions = [\"issue:read\"]\nprojects.CLIENT.permissions = [\"issue:read\"]\n",
        )
        .unwrap();

        remove_permissions_entry(ConfigLayer::Local, &path, &project("CLIENT")).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(
            content,
            "[spaces.\"acme.backlog.jp\"]\npermissions = [\"issue:read\"]\n"
        );
        assert_loadable(&content);
    }

    #[test]
    fn remove_permissions_entry_is_noop_without_key_table_or_file() {
        let dir = tempdir();
        let path = dir.path().join("config.toml");

        remove_permissions_entry(ConfigLayer::Global, &path, &project("CLIENT")).unwrap();
        assert!(!path.exists());

        fs::write(&path, "done_statuses = [\"完了\"]\n").unwrap();
        remove_permissions_entry(ConfigLayer::Global, &path, &project("CLIENT")).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "done_statuses = [\"完了\"]\n"
        );

        fs::write(&path, FIXTURE_CONFIG).unwrap();
        remove_permissions_entry(ConfigLayer::Global, &path, &project("ABSENT")).unwrap();
        remove_permissions_entry(
            ConfigLayer::Global,
            &path,
            &PermissionTarget::Space(host("none.backlog.jp")),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), FIXTURE_CONFIG);
    }

    #[cfg(unix)]
    #[test]
    fn global_permissions_write_creates_private_modes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir();
        let path = dir.path().join("baloma").join("config.toml");

        set_permissions_entry(
            ConfigLayer::Global,
            &path,
            &PermissionTarget::Common,
            &permission_set(&["issue:read"]),
        )
        .unwrap();

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn permissions_write_keeps_existing_modes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        fs::set_permissions(&repo, fs::Permissions::from_mode(0o755)).unwrap();
        for (layer, file) in [
            (ConfigLayer::Local, ".baloma.toml"),
            (ConfigLayer::Global, "config.toml"),
        ] {
            let path = repo.join(file);
            fs::write(&path, "permissions = [\"issue:read\"]\n").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

            set_permissions_entry(
                layer,
                &path,
                &project("MYAPP"),
                &permission_set(&["issue:read"]),
            )
            .unwrap();
            remove_permissions_entry(layer, &path, &project("MYAPP")).unwrap();

            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o640, "{file}");
            assert_eq!(mode(&repo), 0o755);
        }
    }

    #[cfg(unix)]
    #[test]
    fn local_permissions_write_creates_file_with_private_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir();
        let path = dir.path().join(".baloma.toml");
        set_permissions_entry(
            ConfigLayer::Local,
            &path,
            &PermissionTarget::Common,
            &permission_set(&["issue:read"]),
        )
        .unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn write_failure_keeps_existing_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let path = repo.join(".baloma.toml");
        let original = "permissions = [\"issue:read\"]\n";
        fs::write(&path, original).unwrap();
        fs::set_permissions(&repo, fs::Permissions::from_mode(0o500)).unwrap();

        let result = set_permissions_entry(
            ConfigLayer::Local,
            &path,
            &PermissionTarget::Common,
            &BTreeSet::new(),
        );
        fs::set_permissions(&repo, fs::Permissions::from_mode(0o700)).unwrap();

        let error = result.unwrap_err();
        assert_eq!(error.code(), "internal_error");
        assert!(error.message.contains(".baloma.toml"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(fs::read_dir(&repo).unwrap().count(), 1);
    }
}
