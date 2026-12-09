//! Named snapshots of the folder layout and its Details columns.

use std::path::{Path, PathBuf};

use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::folder_view::FolderView;
use crate::layouts::FolderLayout;
use crate::settings::ColumnPrefs;
use crate::t;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedView {
    pub name: String,
    pub layout: FolderLayout,
    pub columns: ColumnPrefs,
}

#[derive(Default)]
struct Views {
    entries: Vec<NamedView>,
    ready: bool,
    error: Option<String>,
    generation: u64,
    writing: bool,
}
impl Global for Views {}

fn file() -> Result<PathBuf, String> {
    crate::settings::app_dir().map(|d| d.join("named-views.json")).ok_or_else(|| "No configuration directory".to_string())
}

fn read() -> Result<Vec<NamedView>, String> {
    read_from(&file()?)
}

fn read_from(path: &Path) -> Result<Vec<NamedView>, String> {
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn write(entries: &[NamedView]) -> Result<(), String> {
    write_to(&file()?, entries)
}

fn write_to(path: &Path, entries: &[NamedView]) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(entries).map_err(|e| e.to_string())?;
    let dir = path.parent().ok_or_else(|| format!("No parent for {}", path.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn init(cx: &mut App) {
    if cx.has_global::<Views>() {
        return;
    }
    cx.set_global(Views::default());
    cx.spawn(async move |cx| {
        let result = cx.background_spawn(async move { read() }).await;
        let _ = cx.update(|cx| {
            let views = cx.global_mut::<Views>();
            match result {
                Ok(entries) => views.entries = entries,
                Err(error) => {
                    log::error!("named views: {error}");
                    views.error = Some(error);
                }
            }
            views.ready = true;
            cx.refresh_windows();
        });
    }).detach();
}

fn entries(cx: &App) -> Result<Option<Vec<NamedView>>, String> {
    let store = cx.global::<Views>();
    if let Some(error) = &store.error {
        return Err(error.clone());
    }
    Ok(store.ready.then(|| store.entries.clone()))
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn remember(entries: &mut Vec<NamedView>, saved: NamedView) {
    entries.retain(|v| !same_name(&v.name, &saved.name));
    entries.push(saved);
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
}

#[derive(Debug, PartialEq, Eq)]
enum RenameError {
    Missing,
    Duplicate,
}

fn rename(entries: &mut [NamedView], old: &str, new: &str) -> Result<(), RenameError> {
    let index = entries.iter().position(|v| same_name(&v.name, old)).ok_or(RenameError::Missing)?;
    if entries.iter().enumerate().any(|(i, v)| i != index && same_name(&v.name, new)) {
        return Err(RenameError::Duplicate);
    }
    entries[index].name = new.to_string();
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(())
}

fn update(cx: &mut App, owner: AnyWindowHandle, change: impl FnOnce(&mut Vec<NamedView>)) {
    let store = cx.global_mut::<Views>();
    if !store.ready || store.error.is_some() {
        log::error!("named views: cannot update an unavailable store");
        return;
    }
    change(&mut store.entries);
    store.generation += 1;
    flush(cx, owner);
    cx.refresh_windows();
}

fn flush(cx: &mut App, owner: AnyWindowHandle) {
    let store = cx.global_mut::<Views>();
    if store.writing {
        return;
    }
    store.writing = true;
    let entries = store.entries.clone();
    let generation = store.generation;
    cx.spawn(async move |cx| {
        let result = cx.background_spawn(async move { write(&entries) }).await;
        let _ = cx.update(|cx| {
            let store = cx.global_mut::<Views>();
            store.writing = false;
            let again = store.generation != generation;
            if let Err(error) = result {
                log::error!("named views: could not save: {error}");
                let _ = owner.update(cx, |_, window, cx| {
                    crate::prompt::notice(t!("Could not save named views"), error, window, cx);
                });
            }
            if again {
                flush(cx, owner);
            }
        });
    }).detach();
}

pub fn menu(view: WeakEntity<FolderView>, available: bool, cx: &mut App) -> Vec<crate::fluent_menu::Item> {
    use crate::fluent_menu::{Item, MenuIcon};
    use gpui_kit::assets::IconName as L;
    init(cx);
    let entries = match entries(cx) {
        Ok(Some(entries)) => entries,
        Ok(None) => return vec![Item::action(t!("Loading saved views…"), MenuIcon::None, |_, _| {}).enabled(false)],
        Err(error) => {
            return vec![Item::action(t!("Could not load saved views"), MenuIcon::None, move |window, cx| {
                crate::prompt::notice(t!("Could not load saved views"), error.clone(), window, cx);
            })];
        }
    };
    let save_view = view.clone();
    let mut items = vec![Item::action(t!("Save current view…"), MenuIcon::Lucide(L::Save), move |window, cx| {
        save_dialog(save_view.clone(), String::new(), window, cx);
    }).enabled(available)];
    if !entries.is_empty() {
        items.push(Item::Separator);
    }
    for saved in entries {
        let apply = saved.clone();
        let apply_view = view.clone();
        let name = saved.name.clone();
        let delete_name = name.clone();
        let rename_name = name.clone();
        let save_name = name.clone();
        let save_view = view.clone();
        let context = vec![
            Item::action(name.clone(), MenuIcon::None, |_, _| {}).enabled(false),
            Item::Separator,
            Item::action(t!("Kaydet"), MenuIcon::Lucide(L::Save), move |window, cx| {
                save_dialog(save_view.clone(), save_name.clone(), window, cx);
            }).enabled(available),
            Item::action(t!("Yeniden adlandır"), MenuIcon::Lucide(L::PencilLine), move |window, cx| {
                rename_dialog(rename_name.clone(), window, cx);
            }),
            Item::action(t!("Sil"), MenuIcon::Lucide(L::Trash), move |window, cx| {
                delete_dialog(delete_name.clone(), window, cx);
            }),
        ];
        items.push(Item::action(name, MenuIcon::None, move |window, cx| {
            apply_dialog(apply_view.clone(), apply.clone(), window, cx);
        }).enabled(available).context(context));
    }
    items
}

fn save_dialog(view: WeakEntity<FolderView>, name: String, window: &mut Window, cx: &mut App) {
    let Some(view) = view.upgrade() else { return };
    let snapshot = {
        let view = view.read(cx);
        if !matches!(view.location(), rf_core::Location::Path(_)) {
            crate::prompt::notice(t!("Could not save named views"), t!("Open a folder and try again.").to_string(), window, cx);
            return;
        }
        NamedView { name: String::new(), layout: view.layout_now(), columns: view.col_prefs(cx).clone() }
    };
    let asked = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
    crate::prompt::show_fitting_input(
        t!("Save current view"),
        (name, t!("View name").to_string()),
        vec![
            crate::prompt::Button::new(t!("Kaydet"), crate::prompt::Kind::Primary, move |text, window, cx| {
                let name = text.unwrap_or_default().trim().to_string();
                if name.is_empty() {
                    return Err(t!("Bir ad yazın.").to_string());
                }
                let existing = entries(cx).map_err(|e| e.to_string())?.ok_or_else(|| t!("Loading saved views…").to_string())?;
                if existing.iter().any(|v| same_name(&v.name, &name)) && asked.borrow().as_deref() != Some(name.as_str()) {
                    *asked.borrow_mut() = Some(name);
                    return Err(t!("A view with this name exists. Press Save again to replace it.").to_string());
                }
                let mut saved = snapshot.clone();
                saved.name = name;
                update(cx, window.window_handle(), |entries| remember(entries, saved));
                Ok(())
            }),
            crate::prompt::Button::cancel(),
        ],
        window,
        cx,
    );
}

fn rename_dialog(name: String, window: &mut Window, cx: &mut App) {
    crate::prompt::show_fitting_input(
        t!("Kayıtlı görünümü yeniden adlandır"),
        (name.clone(), t!("View name").to_string()),
        vec![
            crate::prompt::Button::new(t!("Yeniden adlandır"), crate::prompt::Kind::Primary, move |text, window, cx| {
                let new = text.unwrap_or_default().trim().to_string();
                if new.is_empty() {
                    return Err(t!("Bir ad yazın.").to_string());
                }
                let mut existing = entries(cx)?.ok_or_else(|| t!("Loading saved views…").to_string())?;
                rename(&mut existing, &name, &new).map_err(|error| match error {
                    RenameError::Missing => t!("Kayıtlı görünüm artık yok.").to_string(),
                    RenameError::Duplicate => t!("Bu adda bir görünüm zaten var. Başka bir ad deneyin.").to_string(),
                })?;
                update(cx, window.window_handle(), |entries| *entries = existing);
                Ok(())
            }),
            crate::prompt::Button::cancel(),
        ],
        window,
        cx,
    );
}

fn delete_dialog(name: String, window: &mut Window, cx: &mut App) {
    let message = format!("{}: {name}", t!("Delete saved view"));
    crate::prompt::show(
        t!("Delete saved view"),
        Some(message),
        None,
        vec![
            crate::prompt::Button::new(t!("Sil"), crate::prompt::Kind::Danger, move |_, window, cx| {
                update(cx, window.window_handle(), |entries| entries.retain(|v| !same_name(&v.name, &name)));
                Ok(())
            }),
            crate::prompt::Button::cancel(),
        ],
        window,
        cx,
    );
}

fn apply_dialog(view: WeakEntity<FolderView>, saved: NamedView, window: &mut Window, cx: &mut App) {
    let Some(dir) = view.upgrade().and_then(|v| match v.read(cx).location() {
        rf_core::Location::Path(dir) => Some(dir.clone()),
        _ => None,
    }) else {
        crate::prompt::notice(t!("Could not apply saved view"), t!("Open a folder and try again.").to_string(), window, cx);
        return;
    };
    let sync = cx.global::<crate::settings::Settings>().sync_layout;
    let message = sync.then(|| t!("Using a saved view turns off the shared layout setting.").to_string());
    let folder_view = view.clone();
    let folder_saved = saved.clone();
    let folder_dir = dir.clone();
    crate::prompt::show(
        t!("Apply saved view"),
        message,
        None,
        vec![
            crate::prompt::Button::new(t!("This folder"), crate::prompt::Kind::Primary, move |_, window, cx| {
                apply(folder_view.clone(), folder_dir.clone(), folder_saved.clone(), false, sync, window, cx);
                Ok(())
            }),
            crate::prompt::Button::new(t!("This folder and subfolders"), crate::prompt::Kind::Normal, move |_, window, cx| {
                apply(view.clone(), dir.clone(), saved.clone(), true, sync, window, cx);
                Ok(())
            }),
            crate::prompt::Button::cancel(),
        ],
        window,
        cx,
    );
}

fn apply(view: WeakEntity<FolderView>, dir: PathBuf, saved: NamedView, recursive: bool, agreed_to_disable_sync: bool, window: &mut Window, cx: &mut App) {
    let owner = window.window_handle();
    cx.spawn(async move |cx| {
        let property_sort = saved.layout.sort_property.is_some() || saved.layout.group_property.is_some();
        let paths = cx.background_spawn(async move {
            if property_sort && !crate::folder_view::prop_cols::plain_local_path(&dir) {
                return Err(t!("Property sorting and grouping are available only in local folders.").to_string());
            }
            if recursive { descendants(&dir) } else { Ok(vec![dir]) }
        }).await;
        let _ = cx.update(|cx| match paths {
            Ok(paths) => {
                if cx.global::<crate::settings::Settings>().sync_layout {
                    if !agreed_to_disable_sync {
                        let _ = owner.update(cx, |_, window, cx| {
                            crate::prompt::notice(t!("Could not apply saved view"), t!("Shared layouts were enabled. Please try again.").to_string(), window, cx);
                        });
                        return;
                    }
                    crate::settings::update(cx, |s| s.sync_layout = false);
                }
                crate::layouts::set_many(&paths, &saved.layout, cx);
                crate::layouts::set_columns_many(&paths, &saved.columns, cx);
                let _ = view.update(cx, |v, cx| {
                    if matches!(v.location(), rf_core::Location::Path(p) if paths.first() == Some(p)) {
                        v.apply_named_layout(saved.layout, saved.columns, cx);
                    }
                });
            }
            Err(error) => {
                log::error!("named views: cannot enumerate subfolders: {error}");
                let _ = owner.update(cx, |_, window, cx| {
                    crate::prompt::notice(t!("Could not apply saved view"), error, window, cx);
                });
            }
        });
    }).detach();
}

fn descendants(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = vec![root.to_path_buf()];
    let mut index = 0;
    while index < paths.len() {
        let dir = &paths[index];
        let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut children = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let ty = entry.file_type().map_err(|e| format!("{}: {e}", entry.path().display()))?;
            if ty.is_dir() && !ty.is_symlink() {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    let metadata = std::fs::symlink_metadata(entry.path()).map_err(|e| format!("{}: {e}", entry.path().display()))?;
                    if metadata.file_attributes() & 0x400 != 0 {
                        continue;
                    }
                }
                children.push(entry.path());
            }
        }
        paths.extend(children);
        index += 1;
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::{NamedView, RenameError, descendants, read_from, remember, rename, same_name, write_to};
    use crate::layouts::FolderLayout;
    use crate::settings::ColumnPrefs;

    fn temp_path(label: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("rustyfiles-{label}-{}-{stamp}", std::process::id()))
    }

    #[test]
    fn named_view_round_trip_preserves_layout_and_columns() {
        let view = NamedView {
            name: "Pictures".into(),
            layout: FolderLayout {
                view: 3, sort: rf_core::SortKey::Modified, desc: true, dirs_first: false, files_first: true,
                row_size: 2, grid_size: 4, group: 3,
                then: rf_core::SortThen::from_list(rf_core::SortKey::Modified, &[(rf_core::SortKey::Name, rf_core::SortDir::Asc)]),
                sort_property: Some("System.Photo.DateTaken".into()), group_property: None,
            },
            columns: ColumnPrefs { created: true, ..Default::default() },
        };
        let text = serde_json::to_string(&view).unwrap();
        assert_eq!(serde_json::from_str::<NamedView>(&text).unwrap(), view);
    }

    #[test]
    fn replacing_a_name_keeps_one_case_insensitive_entry() {
        let view = NamedView {
            name: "Älbum".into(),
            layout: FolderLayout {
                view: 0, sort: rf_core::SortKey::Name, desc: false, dirs_first: true, files_first: false,
                row_size: 1, grid_size: 2, group: 0, then: rf_core::SortThen::NONE, sort_property: None, group_property: None,
            },
            columns: ColumnPrefs::default(),
        };
        let mut entries = vec![view.clone()];
        let mut replacement = view;
        replacement.name = "älbum".into();
        replacement.layout.view = 1;
        assert!(same_name(&entries[0].name, &replacement.name));
        remember(&mut entries, replacement.clone());
        assert_eq!(entries, vec![replacement]);
    }

    #[test]
    fn renaming_preserves_settings_and_rejects_duplicate_or_missing_names() {
        let layout = FolderLayout {
            view: 3, sort: rf_core::SortKey::Modified, desc: true, dirs_first: false, files_first: true,
            row_size: 2, grid_size: 4, group: 3, then: rf_core::SortThen::NONE, sort_property: None, group_property: None,
        };
        let first = NamedView { name: "First".into(), layout, columns: ColumnPrefs { created: true, ..Default::default() } };
        let second = NamedView { name: "Other".into(), ..first.clone() };
        let mut entries = vec![first.clone(), second.clone()];
        assert_eq!(rename(&mut entries, "First", "OTHER"), Err(RenameError::Duplicate));
        assert_eq!(rename(&mut entries, "Missing", "New"), Err(RenameError::Missing));
        assert_eq!(entries, vec![first.clone(), second.clone()]);
        rename(&mut entries, "first", "first").unwrap();
        assert_eq!(entries[0].name, "first");
        rename(&mut entries, "first", "Zebra").unwrap();
        assert_eq!(entries, vec![second, NamedView { name: "Zebra".into(), ..first }]);
    }

    #[test]
    fn missing_descendant_root_reports_the_error() {
        let path = temp_path("missing-view");
        assert!(descendants(&path).is_err());
    }

    #[test]
    fn file_can_be_overwritten_and_removed_without_touching_folder_layouts() {
        let dir = temp_path("named-views");
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("named-views.json");
        let layouts = dir.join("layouts.json");
        std::fs::write(&layouts, b"existing folder layouts").unwrap();
        assert!(read_from(&file).unwrap().is_empty());
        std::fs::write(&file, b"{invalid").unwrap();
        assert!(read_from(&file).is_err());
        let view = NamedView {
            name: "One".into(),
            layout: FolderLayout {
                view: 0, sort: rf_core::SortKey::Name, desc: false, dirs_first: true, files_first: false,
                row_size: 1, grid_size: 2, group: 0, then: rf_core::SortThen::NONE, sort_property: None, group_property: None,
            },
            columns: ColumnPrefs::default(),
        };
        write_to(&file, &[view.clone()]).unwrap();
        assert_eq!(read_from(&file).unwrap(), vec![view]);
        write_to(&file, &[]).unwrap();
        assert!(read_from(&file).unwrap().is_empty());
        std::fs::remove_file(&file).unwrap();
        assert!(read_from(&file).unwrap().is_empty());
        assert_eq!(std::fs::read(&layouts).unwrap(), b"existing folder layouts");
        std::fs::remove_file(&layouts).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn enumerates_existing_nested_folders_not_files() {
        let dir = temp_path("named-tree");
        let nested = dir.join("one").join("two");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(dir.join("file.txt"), b"x").unwrap();
        let paths = descendants(&dir).unwrap();
        assert_eq!(paths.len(), 3);
        assert_eq!(paths[0], dir);
        assert!(paths.contains(&nested));
        std::fs::remove_file(dir.join("file.txt")).unwrap();
        std::fs::remove_dir(&nested).unwrap();
        std::fs::remove_dir(dir.join("one")).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
