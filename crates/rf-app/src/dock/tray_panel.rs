//! The tray strip's overflow panel as a slot of `panel.rs`: the same machinery as the Start panel, the control centre, the calendar and the
//! notifications (same placement above the right island, closing rules, glass, one panel at a time). This file is a child module of
//! `panel.rs` (it is included from there with `#[path]`, as `panel_more.rs` is) so that it can use the machinery's private parts without
//! making them public. Its window is made when the panel is first opened (`panel_more::toggle_made` calls [`create`] through the hook in
//! `panel_more::create`); nothing is made at the dock's start.
//!
//! The panel is lined up with the island's right edge like its neighbours (the calendar, the bell's panel), not above the chevron.

use std::rc::Rc;

use gpui_kit::*;
use rf_win::dock::layout::Rect;

use super::{Hooks, PanelId, Side, Slot, host_global, open_hidden, panel};
use crate::dock::host::{self, Kind, MonId};
use crate::dock::tray_overflow::OverflowView;

/// The overflow panel.
pub const OVERFLOW: PanelId = PanelId("tray-overflow");

struct OverflowHooks {
    handle: WindowHandle<OverflowView>,
    view: Entity<OverflowView>,
}

impl Hooks for OverflowHooks {
    fn on_open(&self, dark: bool, cx: &mut App) {
        let _ = self.handle.update(cx, |v, window, cx| v.on_open(dark, window, cx));
    }
    fn on_reopen(&self, _dark: bool, cx: &mut App) {
        let _ = self.handle.update(cx, |v, window, cx| v.on_reopen(window, cx));
    }
    fn redraw(&self, cx: &mut App) {
        let _ = self.handle.update(cx, |_, window, _| window.refresh());
    }
    fn on_shown(&self, dark: bool, cx: &mut App) {
        let _ = self.handle.update(cx, |v, window, cx| v.on_shown(dark, window, cx));
    }
    fn on_close(&self, cx: &mut App) {
        let _ = self.handle.update(cx, |v, window, cx| v.on_close(window, cx));
    }
    fn on_hidden(&self, cx: &mut App) {
        let _ = self.handle.update(cx, |v, window, cx| v.on_hidden(window, cx));
    }
    fn size(&self, cx: &App) -> (f32, f32) {
        crate::dock::tray_strip::overflow_size_on(host::active(cx), cx)
    }
    fn remove(&self, cx: &mut App) {
        let _ = self.handle.update(cx, |v, window, cx| {
            v.on_hidden(window, cx);
            window.remove_window();
        });
    }
}

/// Makes the panel's window, hidden, and its slot. True when it exists afterwards (made now or before).
pub(super) fn create(mon: MonId, cx: &mut App) -> bool {
    if panel(cx).is_some_and(|p| p.slot(OVERFLOW).is_some()) {
        return true;
    }
    let Some((scale, _)) = host::monitor_work_on(mon, cx) else { return false };
    let Some(near) = host::visible_glass_rect_on(mon, Kind::Right, cx) else { return false };
    // (the tone of this panel is the right island's, as the calendar's and the bell's)
    let Some(island) = host::right_island_on(mon, cx).map(|right| right.read(cx).island_glass()) else { return false };
    let display = host::right_display_on(mon, cx);
    let isl = island.clone();
    // (the window starts at the size the panel has now: its icons' grid, or the empty panel's text; it is fitted again as they change)
    let size = crate::dock::tray_strip::overflow_size_on(mon, cx);
    let Some(handle) = open_hidden(size, display, near, scale, move |window, cx| OverflowView::new(mon, isl, window, cx), cx) else { return false };
    let Ok(view) = handle.entity(cx) else { return false };
    let hwnd = handle.update(cx, |_, window, _| crate::look::window::hwnd_of(window)).unwrap_or(0);
    if hwnd == 0 {
        return false;
    }
    let window = handle.window_id();
    host_global(cx).slots.push(Slot { id: OVERFLOW, kind: Kind::Right, side: Side::Right, hwnd, window, island, hooks: Rc::new(OverflowHooks { handle, view }) });
    true
}

pub fn toggle_overflow_on(mon: MonId, cx: &mut App) {
    super::more::toggle_made(OVERFLOW, mon, cx);
}

pub fn toggle_overflow_from_keyboard_on(mon: MonId, previous: isize, cx: &mut App) {
    // (only an opening needs it; a closing goes back to what the panel remembered)
    if panel(cx).and_then(|p| p.open) != Some(OVERFLOW) {
        host_global(cx).previous_hint = Some((previous, std::time::Instant::now()));
    }
    toggle_overflow_on(mon, cx);
}

pub fn overflow_monitor(cx: &App) -> Option<MonId> {
    let panel = panel(cx)?;
    (panel.open == Some(OVERFLOW)).then(|| host::active(cx))
}

/// Where the overflow panel's own content is on the screen (device px, the client area) while it is open; `None` while it is closed or
/// easing out. (When the panel has grown out of the island the window is the whole glass, with the island's row; the icons' cells are
/// counted from the content's rectangle.)
pub fn overflow_rect(cx: &App) -> Option<Rect> {
    let p = panel(cx)?;
    (p.open == Some(OVERFLOW)).then_some(p.content)
}
