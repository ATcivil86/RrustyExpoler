//! What the dock keeps of the notification list while the bell's panel is CLOSED: a count, nothing else (for the bell's dot).
//!
//! It is read once when the dock starts, again when the panel closes (the panel tells what it last saw) and, when the notification
//! folder of Windows changes, once per burst of changes (`rf_win::toasts::hint`: a plain directory-change wait, no polling). So the
//! dot is as fresh as the last signal; if the folder cannot be watched it is as fresh as the last time the panel was open. The
//! texts of the notifications are never kept here: they are read for the count and dropped.
//!
//! While the panel is open the folder's changes are not read at all ([`panel_open`]): the panel polls the list itself.
//!
//! Everything starts only with the setting "RenanDock bildirim panelini kullan" (`dock_own_notifications`, on by default); switched
//! off, the worker and the folder watch end and the bell shows no dot (it opens Windows' own centre as before).

use std::sync::atomic::{AtomicU8, Ordering};

use futures::StreamExt;
use gpui_kit::*;
use rf_win::toasts::hint::{Dot, DotCount, FullRead};
use rf_win::toasts::{self, Access};

use super::right::RightIsland;

/// What the dock last saw of the permission (for the settings page, which has no `cx` to ask the state): 0 not known yet.
static LAST_ACCESS: AtomicU8 = AtomicU8::new(0);

fn access_code(a: Access) -> u8 {
    match a {
        Access::Granted => 1,
        Access::Denied => 2,
        Access::NotAsked => 3,
        Access::Unavailable => 4,
    }
}

/// The permission as the dock last saw it; `None` before the first reading (or while the dock's own bell is off).
pub fn last_access() -> Option<Access> {
    match LAST_ACCESS.load(Ordering::Relaxed) {
        1 => Some(Access::Granted),
        2 => Some(Access::Denied),
        3 => Some(Access::NotAsked),
        4 => Some(Access::Unavailable),
        _ => None,
    }
}

pub struct NotifState {
    pub access: Access,
    pub count: usize,
    dot: Option<Dot>,
    /// The bell's panel is open (it reads the list itself, so the worker's hint reads are paused).
    panel_open: bool,
    right: Entity<RightIsland>,
    /// The channel the worker's thread tells through (kept so that a worker started later uses the same task).
    tx: futures::channel::mpsc::UnboundedSender<DotCount>,
    /// The same for the fast path's reads (`notif_popups`).
    full_tx: futures::channel::mpsc::UnboundedSender<FullRead>,
    /// The fast path (full reads for the dock's pop-ups) is on in the worker.
    popups: bool,
}

impl Global for NotifState {}

/// Sets the state up (nothing runs yet): called once, when the right island exists.
pub fn init(right: Entity<RightIsland>, cx: &mut App) {
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<DotCount>();
    let (full_tx, mut full_rx) = futures::channel::mpsc::unbounded::<FullRead>();
    cx.set_global(NotifState { access: Access::NotAsked, count: 0, dot: None, panel_open: false, right, tx, full_tx, popups: false });
    cx.spawn(async move |cx| {
        while let Some(r) = full_rx.next().await {
            cx.update(|cx| {
                // (a read that arrives after the fast path went off is dropped, texts and all)
                if cx.try_global::<NotifState>().is_some_and(|s| s.popups) {
                    super::notif_popups::handle(r, cx);
                }
            });
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Some(c) = rx.next().await {
            cx.update(|cx| apply(c, cx));
        }
    })
    .detach();
    sync(cx);
}

/// The count the fast path worked out (the list minus the ignored programs): the same effect as a count from the dot's worker.
pub(super) fn counted_by_popups(access: Access, count: usize, cx: &mut App) {
    apply(DotCount { access, count }, cx);
}

fn apply(c: DotCount, cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    LAST_ACCESS.store(access_code(c.access), Ordering::Relaxed);
    let right = {
        let s = cx.global_mut::<NotifState>();
        // (a count that arrives after the setting went off is not shown)
        if s.dot.is_none() || (s.access == c.access && s.count == c.count) {
            return;
        }
        s.access = c.access;
        s.count = c.count;
        s.right.clone()
    };
    redraw_bells(right, cx);
    // (the pop-ups of Windows follow the permission)
    super::banner_life::sync(cx);
}

/// Every dock's bell draws again (the dot is read from here by the right island of each monitor's dock, not only by the home one's).
fn redraw_bells(home: Entity<RightIsland>, cx: &mut App) {
    let id = home.entity_id();
    home.update(cx, |_, cx| cx.notify());
    for other in super::host::right_islands(cx) {
        if other.entity_id() != id {
            other.update(cx, |_, cx| cx.notify());
        }
    }
}

/// Starts or stops the worker to match the setting.
pub fn sync(cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    let on = cx.try_global::<crate::settings::Settings>().is_none_or(|s| s.dock_own_notifications);
    let running = cx.global::<NotifState>().dot.is_some();
    // (the fast path: the dock's pop-ups are wanted too; they only exist with the dock's own bell)
    // (also wanted while any program is ignored: the count of the dot needs each notification's program, whether the pop-ups are on or not)
    let popups = on && cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.dock_own_popups || super::notif_popups::any_ignored(&s.notif_rules));
    if popups != cx.global::<NotifState>().popups {
        cx.global_mut::<NotifState>().popups = popups;
        if let Some(dot) = cx.global::<NotifState>().dot.as_ref() {
            dot.full(popups);
        }
        if popups {
            super::notif_popups::init(cx);
        } else {
            super::notif_popups::clear(cx);
        }
    }
    if on == running {
        return;
    }
    if on {
        let (tx, full_tx) = {
            let s = cx.global::<NotifState>();
            (s.tx.clone(), s.full_tx.clone())
        };
        let dot = toasts::hint::start(
            move |c| {
                let _ = tx.unbounded_send(c);
            },
            move |r| {
                let _ = full_tx.unbounded_send(r);
            },
        );
        // (started with the fast path wanted: the first read is then a full one)
        dot.full(popups);
        log::debug!("notifications: the dot is followed (the folder is watched: {})", dot.hinted());
        let s = cx.global_mut::<NotifState>();
        // (switched on while the panel is open: the worker starts paused)
        dot.pause(s.panel_open);
        s.dot = Some(dot);
    } else {
        let right = {
            let s = cx.global_mut::<NotifState>();
            s.dot = None;
            s.popups = false;
            s.count = 0;
            LAST_ACCESS.store(0, Ordering::Relaxed);
            s.right.clone()
        };
        redraw_bells(right, cx);
    }
}

/// The bell's panel opened or went away. While it is open the worker reads nothing for the folder's changes (the panel polls the list
/// every 2 s); when it goes away the worker makes one read for what changed meanwhile.
pub fn panel_open(open: bool, cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    let s = cx.global_mut::<NotifState>();
    s.panel_open = open;
    if let Some(dot) = s.dot.as_ref() {
        dot.pause(open);
    }
}

/// The bell wears its dot: access is there and the list is not empty.
pub fn dot_visible(cx: &App) -> bool {
    cx.try_global::<NotifState>().is_some_and(|s| s.dot.is_some() && toasts::dot_visible(s.access, s.count))
}

/// The open panel found this: the dot follows at once, and the worker takes it as the count.
pub fn told_by_panel(access: Access, count: usize, cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    let c = DotCount { access, count };
    if let Some(dot) = cx.global::<NotifState>().dot.as_ref() {
        dot.set(c);
    }
    apply(c, cx);
}

/// The last count (for the panel's first guess at its height before the list has been read).
pub fn last_count(cx: &App) -> usize {
    cx.try_global::<NotifState>().map_or(0, |s| s.count)
}
