//! The middle island's pins, app side. The model, the file and the seeding are `rf_win::dock::ownpins`; this is the path, the reading the
//! island does and the pin / unpin the app menu asks for.
//!
//! WHICH LIST THE ISLAND SHOWS. Until the user pins or unpins from the dock's own menu, the apps pinned to the Windows taskbar (read
//! only, as always). The first such change copies the taskbar's pins into `dock-pins.json` and applies the change; from then on that
//! changes are reconciled with later taskbar edits. The Dock writes only its own pin file and shortcut copies.

use std::path::PathBuf;

use gpui_kit::*;
use rf_win::dock::ownpins::{self, Changed};
use rf_win::dock::pinorder::Placed;
use rf_win::dock::{DockApp, PinnedApp};

use super::middle::MiddleIsland;

/// The pin file.
pub fn path() -> Option<PathBuf> {
    crate::settings::app_dir().map(|d| d.join(ownpins::FILE))
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct ScreenOrder {
    pub monitor: isize,
    pub primary: bool,
    pub apps: Vec<rf_win::apps::TaskbarApp>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct ButtonLayout {
    pub pins: Vec<PinnedApp>,
    pub explorer: Vec<ScreenOrder>,
    pub saved: Vec<String>,
    pub anchors: Vec<String>,
}

pub(super) fn effective_pins() -> ButtonLayout {
    static LAST: std::sync::Mutex<Option<ButtonLayout>> = std::sync::Mutex::new(None);
    let native = read_taskbar_for_seed();
    let explorer = screen_orders(rf_win::dock::explorer_order::read_monitors(), rf_win::apps::taskbar_apps);
    let local = path().map(|path| {
        ownpins::heal(&path);
        ownpins::effective_layout(&path, native.as_deref(), |file| file.exists())
    });
    let mut last = LAST.lock().unwrap_or_else(|error| error.into_inner());
    let mut layout = last.clone().unwrap_or_default();
    if !explorer.is_empty() {
        layout.explorer = explorer;
    }
    match local {
        Some((ownpins::Effective::Own(pins), saved, anchors)) => {
            layout.pins = pins;
            layout.saved = saved;
            layout.anchors = anchors;
        }
        Some((ownpins::Effective::Unreadable, _, _)) => {}
        _ => {
            if let Some(pins) = native {
                layout.pins = pins;
                layout.saved.clear();
                layout.anchors.clear();
            }
        }
    }
    *last = Some(layout.clone());
    layout
}

fn screen_orders(
    monitors_read: rf_win::dock::explorer_order::MonitorsRead,
    mut resolve_taskbar_apps: impl FnMut(Vec<String>) -> Vec<rf_win::apps::TaskbarApp>,
) -> Vec<ScreenOrder> {
    monitors_read.monitors.into_iter().map(|screen| {
        let mut apps = resolve_taskbar_apps(screen.ids);
        for (app, name) in apps.iter_mut().zip(screen.names) {
            app.name = name;
        }
        ScreenOrder { monitor: screen.monitor, primary: screen.primary, apps }
    }).collect()
}

/// The middle islands (one for each monitor's dock).
#[derive(Default)]
struct Islands(Vec<WeakEntity<MiddleIsland>>);

impl Global for Islands {}

/// A middle island tells where it is (called once, when it is made). Islands that are gone are forgotten.
pub fn register(island: WeakEntity<MiddleIsland>, cx: &mut App) {
    if !cx.has_global::<Islands>() {
        cx.set_global(Islands::default());
    }
    let list = &mut cx.global_mut::<Islands>().0;
    list.retain(|i| i.upgrade().is_some());
    list.push(island);
}

pub fn subscribe_order_changes(on_change: impl Fn() + Send + Sync + 'static) {
    rf_win::dock::explorer_order::subscribe(on_change);
}

pub fn layout_changed(_cx: &mut App) {
    if !rf_win::dock::explorer_order::refresh_after_system_event() {
        return;
    }
    rf_win::dock::explorer_order::schedule_system_layout_change();
}

/// Every middle island that is still there reads the pins again.
fn reload_islands(cx: &mut App) {
    let islands: Vec<WeakEntity<MiddleIsland>> = cx.try_global::<Islands>().map(|i| i.0.clone()).unwrap_or_default();
    for island in islands {
        let _ = island.update(cx, |me, cx| me.reload_pins(cx));
    }
}

/// Pins (`pin`) or unpins an app on the dock's own list, on a worker thread; the island reads the list again when it is written.
pub fn set_pinned(app: DockApp, pin: bool, cx: &mut App) {
    let mon = super::host::active(cx);
    let order = super::host::middle_island_on(mon, cx).map(|island| island.read(cx).visible_button_order());
    let complete = super::host::apps_rule(mon, cx).0 == rf_win::dock::monitors::AppsWhere::Everywhere;
    cx.spawn(async move |cx| {
        let done = cx.background_executor().spawn(async move {
            apply_with(|file| {
                let changed = if pin { file.pin(&app) } else { file.unpin_selected(&app) };
                if changed && let Some(order) = &order {
                    let id = super::button_order::key(&app);
                    file.button_anchors.retain(|anchor| anchor != &id);
                    if pin { file.button_anchors.push(id); }
                    file.button_order = if file.button_anchors.is_empty() { Vec::new() } else if complete { order.clone() } else { super::button_order::remember(&file.button_order, order) };
                }
                changed
            })
        }).await;
        match done {
            Ok(Changed::Written) => {
                log::info!("dock: {} {} the dock's own pin list", if pin { "pinned" } else { "took off" }, if pin { "to" } else { "from" });
                cx.update(reload_islands);
            }
            Ok(Changed::Same) => log::info!("dock: the pin list needed no change ({} for the app of the menu)", if pin { "it is already on it, or cannot be pinned" } else { "it is not on the dock's own list" }),
            Err(e) => log::warn!("dock: cannot change the pin list: {e:?}"),
        }
    })
    .detach();
}

/// Writes the order the island shows its pinned apps in after an icon was dragged to a new place (`placed`: the pinned apps left to
/// right, by their position among the pins the island showed - `before` are those pins' names, which the file checks its list against -
/// and a running app that was dropped among them: it is pinned there), on a worker thread. The island reads the list again when this
/// is over, whatever came of it: after a write to show what is on disk, after a failure to put the icons back as they are there (the
/// island had already shown the new order, so that the drop does not flicker).
pub fn set_order(placed: Vec<Placed>, before: Vec<String>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let done = cx.background_executor().spawn(async move { apply_with(|f| f.apply_order(&placed, &before, |p| p.exists())) }).await;
        match done {
            Ok(Changed::Written) => log::info!("dock: wrote the dragged order to the dock's own pin list"),
            Ok(Changed::Same) => log::info!("dock: the dragged order needed no change in the pin list"),
            Err(e) => log::warn!("dock: cannot write the dragged order to the pin list: {e:?}"),
        }
        cx.update(reload_islands);
    })
    .detach();
}

/// An app of the Start panel was dropped on the dock: it is added to the END of the dock's own list (a drop at a chosen place among the
/// icons is not built), unless it is on it already, which is not said. On a worker thread; the island reads the list when it is written.
pub fn pin_start_app(app: rf_win::apps::App, cx: &mut App) {
    cx.spawn(async move |cx| {
        let done = cx.background_executor().spawn(async move { apply_start_app(&app) }).await;
        match done {
            Ok(Changed::Written) => {
                log::info!("dock: an app of the Start panel was added to the dock's own pin list");
                cx.update(reload_islands);
            }
            Ok(Changed::Same) => log::info!("dock: the app dropped on the dock is on the pin list already, or cannot be started again"),
            Err(e) => log::warn!("dock: cannot add the dropped app to the pin list: {e:?}"),
        }
    })
    .detach();
}

fn apply_start_app(app: &rf_win::apps::App) -> Result<Changed, ownpins::ChangeError> {
    use rf_win::dock::startdrag;
    let Some(path) = path() else { return Err(ownpins::ChangeError::Disk("no config folder".into())) };
    // (the shortcut and the shell are asked for before the file is touched; an app that cannot be pinned changes nothing)
    let shortcut = startdrag::shortcut_of(app);
    let Some(pin) = startdrag::dock_pin_of(app, shortcut.as_deref()) else { return Ok(Changed::Same) };
    let folder = path.parent().map(|d| d.join(COPIES));
    let copy_links = {
        let folder = folder.clone();
        move |pins: Vec<PinnedApp>| match folder {
            Some(dir) => ownpins::localize_links(pins, |f| copy_shortcut(f, &dir)),
            None => pins,
        }
    };
    // (the app's own shortcut is copied into the dock's folder only once it is known to be added, and never over a file that is there)
    ownpins::change(&path, read_taskbar_for_seed, copy_links, |f| {
        startdrag::add_to_dock(f, &pin, |p| match &folder {
            Some(dir) => startdrag::localized(p, dir),
            None => p,
        })
    })
}

pub(super) fn save_button_order(order: Vec<String>, anchors: Vec<String>, complete: bool, cx: &mut App) {
    cx.spawn(async move |cx| {
        let result = cx.background_executor().spawn(async move {
            apply_with(|file| {
                let next = if complete { order } else { super::button_order::remember(&file.button_order, &order) };
                let mut anchored = if complete { Vec::new() } else { file.button_anchors.clone() };
                for id in anchors { if !anchored.contains(&id) { anchored.push(id); } }
                if file.button_order == next && file.button_anchors == anchored { return false }
                file.button_order = next;
                file.button_anchors = anchored;
                true
            })
        }).await;
        if let Err(error) = result { log::warn!("dock: could not save app order: {error:?}") }
        cx.update(reload_islands);
    }).detach();
}

fn apply_with(edit: impl FnOnce(&mut ownpins::PinFile) -> bool) -> Result<Changed, ownpins::ChangeError> {
    let Some(path) = path() else { return Err(ownpins::ChangeError::Disk("no config folder".into())) };
    // (the taskbar's pins are asked for only when the list has not been seeded yet; their shortcuts are copied into the dock's own
    // folder only after the change is known to be made, so that the list does not depend on Windows' pin folder any more and a change
    // that changes nothing leaves nothing behind)
    let folder = path.parent().map(|d| d.join(COPIES));
    let copy_links = move |pins: Vec<PinnedApp>| match folder {
        Some(dir) => ownpins::localize_links(pins, |f| copy_shortcut(f, &dir)),
        None => pins,
    };
    ownpins::change(&path, read_taskbar_for_seed, copy_links, edit)
}

/// The taskbar's pins for the seeding, `None` when the read cannot be believed: the shell did not answer, or it answered "no pins" while
/// the pin folder could not be listed or held shortcuts that could not be read (an empty answer like that would make an empty list the
/// dock's list for good).
fn read_taskbar_for_seed() -> Option<Vec<PinnedApp>> {
    use rf_win::dock::pins;
    rf_win::sta::call(std::time::Duration::from_secs(3), || pins::complete_pins(&pins::RealDisk)).flatten()
}

/// The folder next to the pin file that holds the copies of the shortcuts of the taskbar's pins.
const COPIES: &str = "dock-pins";

/// Copies one of Windows' pin shortcuts (read only) into the dock's own folder. `None` when it cannot be copied.
fn copy_shortcut(from: &std::path::Path, dir: &std::path::Path) -> Option<PathBuf> {
    let to = dir.join(from.file_name()?);
    std::fs::create_dir_all(dir).ok()?;
    std::fs::copy(from, &to).ok()?;
    Some(to)
}

#[cfg(test)]
mod tests {
    use super::{copy_shortcut, screen_orders};
    use rf_win::apps::TaskbarApp;
    use rf_win::dock::explorer_order::{MonitorButtons, MonitorsRead};

    #[test]
    fn screen_order_keeps_monitor_identity_and_per_monitor_buttons_on_a_partial_read() {
        let screens = screen_orders(
            MonitorsRead {
                monitors: vec![
                    MonitorButtons { monitor: 11, primary: true, ids: vec!["AppId:home".into()], names: vec!["home app".into()] },
                    MonitorButtons { monitor: 22, primary: false, ids: vec!["AppId:away".into()], names: vec!["away app".into()] },
                ],
                complete: false,
            },
            |ids| ids.into_iter().map(|id| TaskbarApp { id, target: None, name: String::new() }).collect(),
        );
        assert_eq!(screens.len(), 2);
        assert_eq!(screens[0].monitor, 11);
        assert!(screens[0].primary);
        assert_eq!(screens[0].apps[0].id, "AppId:home");
        assert_eq!(screens[0].apps[0].name, "home app");
        assert_eq!(screens[1].monitor, 22);
        assert!(!screens[1].primary);
        assert_eq!(screens[1].apps[0].id, "AppId:away");
        assert_eq!(screens[1].apps[0].name, "away app");
    }

    #[test]
    fn a_shortcut_is_copied_beside_the_pin_file_and_the_original_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("rf-dockpins-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("Original.lnk");
        std::fs::write(&original, b"link bytes").unwrap();
        let copies = dir.join("dock-pins");
        let copy = copy_shortcut(&original, &copies).unwrap();
        assert_eq!(copy, copies.join("Original.lnk"));
        assert_eq!(std::fs::read(&copy).unwrap(), b"link bytes");
        assert_eq!(std::fs::read(&original).unwrap(), b"link bytes", "the original is untouched");
        assert!(copy_shortcut(&dir.join("missing.lnk"), &copies).is_none(), "a shortcut that is not there gives no copy");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
