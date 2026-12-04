//! The dock's own notification pop-ups (the cards above the dock). The logic that decides WHAT is shown is `notif_popups.rs`
//! ([`PopupQueue`]); this file is the window and the cards.
//!
//! THE PANEL: one glass panel 360 px wide (the dock's own glass, as the hover preview has: `PopupGlass::start_dock_panel_thin_rim`),
//! centred on the dock's middle island and sitting just above it, or in a corner (`Settings::dock_popup_place`). It holds at most
//! [`MAX_SHOWN`] notifications as rows split by a thin line, the newest nearest the dock (on top in the top corner). The engine draws
//! one glass per window, so the stack is one panel and not separate cards. Each row shows the app's picture (a letter box until it
//! arrives), "App · now" with an x, the title, the body (two lines at most) and a 2 px bar at the bottom with the time
//! that is left of [`LIFETIME`]. A card goes by itself when its time is up; the pointer on the window pauses the time of ALL cards
//! ([`remaining`]) and shows, on the card under it, the two rule buttons ("Bell only", "Ignore app").
//!
//! WHAT A CLICK DOES: the card starts the app by its AUMID (as the bell's panel does) and leaves; the x only leaves; "Bell only" and
//! "Ignore app" save the program's rule in `notif_rules` (`settings::update`, which writes `settings.toml`) and drop every card of
//! that program. A card that leaves is still in the bell (the pop-up never removes the notification from Windows' list).
//!
//! THE WINDOW is made when the first card is due ([`popup_win::open_hidden`]) and kept hidden afterwards; it is sized to the cards it
//! holds (a transparent window bigger than its cards would take the clicks of what is under it), shown and moved with
//! `geo::show_at` (never activated: `island::make_popup`, `SWP_NOACTIVATE`, `focus: false`) and hidden when the last card has left.
//! It is placed from `popup_win::anchor_basis`, i.e. against the dock of the ACTIVE monitor, and replaced when the cards' number
//! changes. On a vertical dock the cards stand to the side of it.
//!
//! ESCAPE: the window never takes the keyboard (the program in front keeps it, as with the hover preview), so Escape does not reach
//! it while the user types elsewhere. The handler is there for the moments the window does have the focus; the x and the timeout are
//! the ways out otherwise.
//!
//! MOTION: a card comes in with [`ENTER_MS`] of fade and an 8 px rise and leaves with [`LEAVE_MS`] of fade and an 8 px drop; with
//! animations off (`settings::animations`) it just appears and disappears. The pointer is also read in the 16 ms tick, because
//! Windows sends a window no last move when the pointer leaves it (the same reason the hover preview reads it).
//!
//! WITH A FULL-SCREEN PROGRAM in front the queue is emptied instead of drawn (the notifications are in the bell).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_win::apps::App as AppEntry;
use rf_win::dock::IconSource;
use rf_win::dock::island;
use rf_win::dock::layout::Rect;
use rf_win::dock::panel as geo;
use rf_win::dock::preview;
use rf_win::dock::startapps;
use rf_win::toasts::Toast;

use super::cc_model::Words;
use super::icons::{self, IconCache};
use super::look::{Env, Palette, Tint};
use super::notif_popups::{self, PopupQueue};
use super::popup_win;
use crate::glass_watch::{self, PopupGlass};
use crate::settings::{self, NotifRule, Settings};

/// How long a card stays when nothing pauses it.
pub const LIFETIME: Duration = Duration::from_secs(5);
/// The most cards on the screen.
pub const MAX_SHOWN: usize = 3;
/// A card's width and height, logical px.
const CARD_W: f32 = 360.0;
const CARD_H: f32 = 92.0;
/// The line between two rows.
const RULE: f32 = 1.0;
/// How far a row's content moves while it comes in or goes (inside its own row: the panel clips it).
const SHIFT: f32 = 8.0;
const ENTER_MS: u64 = 160;
const LEAVE_MS: u64 = 120;
const APP_ICON: f32 = 28.0;
const TICK: Duration = Duration::from_millis(16);
/// How wide the glass's bent rim band may be, CSS px: the thin edge of the hover preview (`hover_preview.rs`), the same glass.
const RIM_CAP: f32 = 8.0;

// ---------------------------------------------------------------- the pure parts

/// The time a card has left: `shown_at` is when it appeared, `paused_total` the time it spent paused before, `paused_since` when the
/// current pause began (`None` when not paused), `now` the moment asked. A pause counts from `paused_since` to `now` without being
/// added up yet, so the answer does not move while paused.
pub fn remaining(shown_at: Instant, paused_total: Duration, paused_since: Option<Instant>, now: Instant) -> Duration {
    let until = paused_since.unwrap_or(now);
    let running = until.saturating_duration_since(shown_at).saturating_sub(paused_total);
    LIFETIME.saturating_sub(running)
}

/// How far an animation of `total_ms` has got after `elapsed_ms`, eased out (0.0 to 1.0). With animations off it is done at once.
pub fn progress(elapsed_ms: u64, total_ms: u64, animate: bool) -> f32 {
    if !animate || total_ms == 0 || elapsed_ms >= total_ms {
        return 1.0;
    }
    let t = elapsed_ms as f32 / total_ms as f32;
    1.0 - (1.0 - t) * (1.0 - t)
}

/// `rules` with `aumid` set to `rule`, replacing an entry of the same program written with other letter case (AUMIDs compare
/// without regard to case, see `settings::rule_for`).
pub fn with_rule(rules: &mut BTreeMap<String, NotifRule>, aumid: &str, rule: NotifRule) {
    rules.retain(|k, _| !k.eq_ignore_ascii_case(aumid));
    rules.insert(aumid.to_string(), rule);
}

/// The ids of the queued pop-ups of one program.
pub fn ids_of_app(items: &[Toast], aumid: &str) -> Vec<u32> {
    items.iter().filter(|t| t.app_id.eq_ignore_ascii_case(aumid)).map(|t| t.id).collect()
}

/// The distance of a corner pop-up from the screen's edges, logical px.
const EDGE: f32 = 12.0;

/// Where the cards show (`Settings::dock_popup_place`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopupPlace {
    /// Above the dock's middle island (beside a vertical dock): the newest card nearest the dock.
    #[default]
    Dock,
    /// The bottom right corner of the dock's monitor, kept off the dock.
    BottomRight,
    /// The top right corner: the newest card on top, the older ones under it.
    TopRight,
}

impl PopupPlace {
    /// The setting's number; one this version does not know is the default.
    pub fn from_setting(v: u8) -> Self {
        match v {
            1 => PopupPlace::BottomRight,
            2 => PopupPlace::TopRight,
            _ => PopupPlace::Dock,
        }
    }

    /// The newest card is the top one and a card comes in from above (else it is the bottom one and comes in from below).
    fn newest_on_top(self) -> bool {
        self == PopupPlace::TopRight
    }
}

/// The top of the row in slot `i` of `n` (oldest first), logical px inside the panel: the newest row is the bottom one, or the top one
/// in the top corner.
fn card_top(place: PopupPlace, i: usize, n: usize) -> f32 {
    let row = if place.newest_on_top() { n - 1 - i } else { i };
    row as f32 * (CARD_H + RULE)
}

/// How far a row's content is from its place while it comes in or goes (`shift` from 0 to [`SHIFT`]): from below at the dock, from
/// above in the top corner.
fn content_shift(place: PopupPlace, shift: f32) -> f32 {
    if place.newest_on_top() { -shift } else { shift }
}

/// The rectangle (device px) of a pop-up of `size` logical px in a right corner (`top`, else the bottom one) of the monitor's `work`
/// area, [`EDGE`] from its edges and off the dock's `glass`: a bottom dock's top edge is the lowest it goes, a right (vertical) dock's
/// left edge the furthest right. Too big for the room, it is narrowed and shortened to it.
pub fn corner_rect(top: bool, size: (f32, f32), scale: f32, work: Rect, glass: Rect, vertical: bool, dock: f32) -> Rect {
    use rf_win::dock::layout::px as dpx;
    let gap = dpx(preview::icon_gap(dock), scale);
    let edge = dpx(EDGE, scale);
    let right = if vertical { (glass.left - gap).min(work.right - edge) } else { work.right - edge };
    let bottom = if vertical { work.bottom - edge } else { (glass.top - gap).min(work.bottom - edge) };
    let w = dpx(size.0, scale).clamp(1, (right - work.left).max(1));
    let h = dpx(size.1, scale).clamp(1, (bottom - work.top - edge).max(1));
    let y = if top { work.top + edge } else { bottom - h };
    Rect::from_xywh(right - w, y, w, h)
}

/// The size of the window for `n` cards, logical px.
pub fn window_size(n: usize) -> (f32, f32) {
    let n = n.max(1) as f32;
    (CARD_W, n * CARD_H + (n - 1.0) * RULE)
}

// ---------------------------------------------------------------- the host side

struct Made {
    handle: WindowHandle<PopupView>,
    hwnd: isize,
}

#[derive(Default)]
struct PopupHost {
    made: Option<Made>,
    shown: bool,
    /// Keeps the queue's observer alive.
    observer: Option<Subscription>,
}

impl Global for PopupHost {}

fn host_g(cx: &mut App) -> &mut PopupHost {
    if !cx.has_global::<PopupHost>() {
        cx.set_global(PopupHost::default());
    }
    cx.global_mut::<PopupHost>()
}

/// Starts following the queue (the dock's start, with the other notification parts). Nothing is made until a pop-up arrives.
pub fn start(cx: &mut App) {
    notif_popups::init(cx);
    if host_g(cx).observer.is_some() {
        return;
    }
    let sub = cx.observe_global::<PopupQueue>(sync);
    host_g(cx).observer = Some(sub);
}

/// The dock ends: the window goes with it.
pub fn shutdown(cx: &mut App) {
    if !cx.has_global::<PopupHost>() {
        return;
    }
    let host = cx.remove_global::<PopupHost>();
    if let Some(m) = host.made {
        let _ = m.handle.update(cx, |_, window, _| window.remove_window());
    }
}

/// The toolkit's id of the window, when it has been made.
pub fn window_ids(cx: &App) -> Vec<WindowId> {
    cx.try_global::<PopupHost>().and_then(|h| h.made.as_ref().map(|m| m.handle.window_id())).into_iter().collect()
}

/// The queue changed. The work is done from the message loop (a window is made and shown from there, not from the effect that asked).
fn sync(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.update(sync_now);
    })
    .detach();
}

fn on_window_close(cx: &mut App) {
    notif_popups::clear(cx);
}

fn sync_now(cx: &mut App) {
    if !cx.has_global::<PopupQueue>() {
        return;
    }
    if super::host::is_fullscreen(cx) {
        notif_popups::clear(cx);
    }
    let items: Vec<Toast> = cx.global::<PopupQueue>().items().to_vec();
    // only the newest are drawn; an older one that is pushed out is not drawn later either (it is in the bell)
    if items.len() > MAX_SHOWN {
        for t in &items[..items.len() - MAX_SHOWN] {
            notif_popups::dismiss(t.id, cx);
        }
        // (the dismissal changes the queue again, which brings this function back with the trimmed list)
        return;
    }
    let existing = cx.try_global::<PopupHost>().and_then(|h| h.made.as_ref().map(|m| m.handle));
    let handle = match existing {
        Some(h) => h,
        None if items.is_empty() => return,
        None => match ensure_window(cx) {
            Some(h) => h,
            None => return,
        },
    };
    let _ = handle.update(cx, |v, _, cx| v.set_items(&items, cx));
    place(cx);
}

/// The window, made now if it was not. `None` when it cannot be made.
fn ensure_window(cx: &mut App) -> Option<WindowHandle<PopupView>> {
    let (scale, _, glass) = popup_win::anchor_basis(cx)?;
    let display = cx.primary_display().map(|d| d.id());
    let handle = popup_win::open_hidden(window_size(1), display, glass, scale, on_window_close, |_, cx| PopupView::new(cx), cx)?;
    let hwnd = handle.update(cx, |_, window, _| crate::look::window::hwnd_of(window)).ok().filter(|h| *h != 0)?;
    // never activated, no frame: what is drawn is all there is (the same styling as the hover preview)
    if let Err(e) = island::make_popup(hwnd) {
        log::warn!("dock: the notification pop-up window could not be styled: {e:#}");
    }
    let _ = handle.update(cx, |v, _, _| v.hwnd = hwnd);
    host_g(cx).made = Some(Made { handle, hwnd });
    Some(handle)
}

/// Puts the window where the cards are: sized to them, above the dock's middle island (or beside a vertical dock) on the dock's own
/// monitor, shown without activating it; hidden when no card is left.
fn place(cx: &mut App) {
    let Some((handle, hwnd)) = cx.try_global::<PopupHost>().and_then(|h| h.made.as_ref()).map(|m| (m.handle, m.hwnd)) else { return };
    let count = handle.update(cx, |v, _, _| v.slots.len()).unwrap_or(0);
    if count == 0 {
        if std::mem::replace(&mut host_g(cx).shown, false) {
            let _ = handle.update(cx, |v, _, _| v.glass_off());
            // (hiding makes Windows send the window messages at once: outside any update, as the hover preview does)
            cx.spawn(async move |_| geo::hide(hwnd)).detach();
        }
        return;
    }
    let Some((scale, work, glass)) = popup_win::anchor_basis(cx) else { return };
    let dock = super::host::size_on(super::host::active(cx), cx);
    let size = window_size(count);
    let at = cx.try_global::<Settings>().map(|s| PopupPlace::from_setting(s.dock_popup_place)).unwrap_or_default();
    let vertical = super::host::vertical(cx);
    let rect = match at {
        PopupPlace::Dock if vertical => preview::beside_icon((glass.top + glass.bottom) / 2, glass.left, size, scale, dock, work),
        PopupPlace::Dock => preview::above_icon((glass.left + glass.right) / 2, glass.top, size, scale, dock, work),
        corner => corner_rect(corner == PopupPlace::TopRight, size, scale, work, glass, vertical, dock),
    };
    let _ = handle.update(cx, |v, _, _| {
        v.rect = rect;
        v.place = at;
    });
    host_g(cx).shown = true;
    cx.spawn(async move |cx| {
        geo::show_at(hwnd, rect);
        // the glass goes on once the window is on the screen (as the hover preview's)
        cx.update(|cx| {
            let _ = handle.update(cx, |v, _, cx| v.glass_on(cx));
        });
    })
    .detach();
}

/// A rule was chosen on a card: saved with the other settings, and every card of that program goes.
fn choose_rule(aumid: String, rule: NotifRule, cx: &mut App) {
    if !aumid.is_empty() && cx.has_global::<Settings>() {
        let key = aumid.clone();
        settings::update(cx, move |s| with_rule(&mut s.notif_rules, &key, rule));
    }
    if cx.has_global::<PopupQueue>() {
        let ids = ids_of_app(cx.global::<PopupQueue>().items(), &aumid);
        for id in ids {
            notif_popups::dismiss(id, cx);
        }
    }
}

// ---------------------------------------------------------------- the view

struct Slot {
    toast: Toast,
    /// When it was put on the screen (its time starts here).
    shown_at: Instant,
    paused_total: Duration,
    paused_since: Option<Instant>,
    /// Set when the queue no longer has it: it fades out and is then let go.
    leaving: Option<Instant>,
}

impl Slot {
    fn left(&self, now: Instant) -> Duration {
        remaining(self.shown_at, self.paused_total, self.paused_since, now)
    }

    fn resume(&mut self, now: Instant) {
        if let Some(since) = self.paused_since.take() {
            self.paused_total += now.saturating_duration_since(since.max(self.shown_at));
        }
    }
}

pub struct PopupView {
    slots: Vec<Slot>,
    /// The window's place on the screen, device px (to read the pointer against).
    rect: Rect,
    /// Where the window is, which decides the order of the cards in it.
    place: PopupPlace,
    /// The pointer is on the window: every card's time is paused.
    paused: bool,
    /// The card whose rule buttons show (the one under the pointer).
    hover: Option<u32>,
    icons: IconCache,
    focus: FocusHandle,
    ticker: Option<Task<()>>,
    hwnd: isize,
    /// The panel's glass while the window is on the screen; `None` (or its fallback) paints the panel's own fill.
    glass: Option<PopupGlass>,
    _watch: Option<Task<()>>,
}

impl PopupView {
    fn new(cx: &mut Context<Self>) -> Self {
        PopupView { slots: Vec::new(), rect: Rect::default(), place: PopupPlace::default(), paused: false, hover: None, icons: IconCache::default(), focus: cx.focus_handle(), ticker: None, hwnd: 0, glass: None, _watch: None }
    }

    /// The window is on the screen: the dock's glass goes behind the panel (once; it stays until the window is hidden).
    fn glass_on(&mut self, cx: &mut Context<Self>) {
        if self.glass.is_some() || self.hwnd == 0 {
            return;
        }
        let dark = cx.try_global::<Env>().is_none_or(|e| e.dark);
        self.glass = Some(PopupGlass::start_dock_panel_thin_rim(self.hwnd, dark, RIM_CAP));
        self._watch = Some(glass_watch::watch(cx, |this: &mut Self| this.glass.as_mut()));
        cx.notify();
    }

    /// The window is hidden: the glass comes off (a new one goes on when it shows again).
    fn glass_off(&mut self) {
        self.glass = None;
        self._watch = None;
    }

    /// The queue's newest items (at most [`MAX_SHOWN`]) are the cards: new ones come in, ones that are gone fade out.
    fn set_items(&mut self, items: &[Toast], cx: &mut Context<Self>) {
        let now = Instant::now();
        let animate = settings::animations();
        for s in self.slots.iter_mut().filter(|s| s.leaving.is_none()) {
            if !items.iter().any(|t| t.id == s.toast.id) {
                s.leaving = Some(now);
            }
        }
        if !animate {
            self.slots.retain(|s| s.leaving.is_none());
        }
        for t in items {
            if !self.slots.iter().any(|s| s.toast.id == t.id) {
                self.slots.push(Slot { toast: t.clone(), shown_at: now, paused_total: Duration::ZERO, paused_since: self.paused.then_some(now), leaving: None });
            }
        }
        self.start_ticking(cx);
        cx.notify();
    }

    fn start_ticking(&mut self, cx: &mut Context<Self>) {
        if self.ticker.is_some() || self.slots.is_empty() {
            return;
        }
        self.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let more = this.update(cx, |v, cx| v.tick(cx));
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// One step of the clock: the pointer is read, cards whose time is up are dismissed, cards that finished leaving are let go.
    /// Returns whether the ticking goes on.
    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        if self.paused && !self.pointer_inside() {
            self.set_paused(false, now);
            self.hover = None;
        }
        let before = self.slots.len();
        self.slots.retain(|s| s.leaving.is_none_or(|at| now.saturating_duration_since(at).as_millis() < u128::from(LEAVE_MS)));
        let due: Vec<u32> = self.slots.iter().filter(|s| s.leaving.is_none() && s.left(now).is_zero()).map(|s| s.toast.id).collect();
        let changed = self.slots.len() != before;
        let empty = self.slots.is_empty();
        if empty {
            self.ticker = None;
            self.hover = None;
            self.paused = false;
        }
        cx.notify();
        if !due.is_empty() {
            cx.defer(move |cx| {
                for id in due {
                    notif_popups::dismiss(id, cx);
                }
            });
        }
        if changed {
            // (fewer cards: the window gets smaller, or goes when none is left)
            cx.defer(place);
        }
        !empty
    }

    fn pointer_inside(&self) -> bool {
        geo::cursor().is_some_and(|(x, y)| self.rect.contains(x, y))
    }

    fn set_paused(&mut self, on: bool, now: Instant) {
        if on == self.paused {
            return;
        }
        self.paused = on;
        for s in &mut self.slots {
            if on {
                s.paused_since.get_or_insert(now);
            } else {
                s.resume(now);
            }
        }
    }

    fn hover_window(&mut self, on: bool, cx: &mut Context<Self>) {
        self.set_paused(on, Instant::now());
        if !on {
            self.hover = None;
        }
        cx.notify();
    }

    fn hover_card(&mut self, id: u32, on: bool, cx: &mut Context<Self>) {
        if on {
            if self.hover != Some(id) {
                self.hover = Some(id);
                cx.notify();
            }
        } else if self.hover == Some(id) {
            self.hover = None;
            cx.notify();
        }
    }

    fn toast_of(&self, id: u32) -> Option<&Toast> {
        self.slots.iter().find(|s| s.toast.id == id && s.leaving.is_none()).map(|s| &s.toast)
    }

    /// The card was clicked: its app is started (by its AUMID, as the bell does) and the card leaves.
    fn open(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(t) = self.toast_of(id) else { return };
        if !t.app_id.trim().is_empty() {
            let app = AppEntry { name: t.app.clone(), id: t.app_id.clone() };
            cx.background_executor()
                .spawn(async move {
                    if let Err(e) = startapps::launch(&app) {
                        log::debug!("notification pop-up: a program could not be started: {e:#}");
                    }
                })
                .detach();
        }
        notif_popups::dismiss(id, cx);
    }

    fn rule(&mut self, id: u32, rule: NotifRule, cx: &mut Context<Self>) {
        let Some(aumid) = self.toast_of(id).map(|t| t.app_id.clone()) else { return };
        // (written from the message loop, outside this view's update: saving the settings refreshes the windows)
        cx.defer(move |cx| choose_rule(aumid, rule, cx));
    }

    /// A program's picture at [`APP_ICON`] px, a first-letter box until it has arrived.
    fn picture(&mut self, app_id: &str, name: &str, placeholder: Hsla, scale: f32, cx: &mut Context<Self>) -> AnyElement {
        let px_size = (APP_ICON * scale.max(1.0)).ceil() as u32;
        let key = format!("p:{app_id}@{px_size}");
        if !app_id.is_empty() {
            if let Some(img) = self.icons.get(&key) {
                return gpui_kit::img(img).size(px(APP_ICON)).into_any_element();
            }
            if self.icons.start_loading(&key, Instant::now()) {
                let (k, src) = (key.clone(), IconSource::Packaged(app_id.to_string()));
                cx.spawn(async move |this, cx| {
                    let srcs = vec![src];
                    let bgra = cx.background_executor().spawn(async move { icons::load_bgra(&srcs, px_size) }).await;
                    let retry = this.update(cx, |me, cx| {
                        let retry = me.icons.finish(&k, bgra.and_then(icons::to_image), Instant::now());
                        cx.notify();
                        retry
                    });
                    if matches!(retry, Ok(true)) {
                        cx.background_executor().timer(icons::RETRY_AFTER).await;
                        let _ = this.update(cx, |_, cx| cx.notify());
                    }
                })
                .detach();
            }
        }
        div()
            .size(px(APP_ICON))
            .flex_shrink_0()
            .rounded(px(APP_ICON * 0.24))
            .bg(placeholder)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(APP_ICON * 0.5))
            .child(super::plan::initial(name))
            .into_any_element()
    }
}

impl Render for PopupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .id("notif-popups")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_hover(cx.listener(|this, on: &bool, _, cx| this.hover_window(*on, cx)))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape"
                    && let Some(id) = this.slots.iter().rev().find(|s| s.leaving.is_none()).map(|s| s.toast.id)
                {
                    cx.stop_propagation();
                    notif_popups::dismiss(id, cx);
                }
            }));
        if self.slots.is_empty() {
            return root.into_any_element();
        }
        let (dark, accent, scale) = cx.try_global::<Env>().map_or((true, 0x0A84FF, 1.0), |e| (e.dark, e.accent, e.scale));
        let pal = Palette { mix: if dark { 0.0 } else { 1.0 } };
        // ONE BACKGROUND, the window's glass (the panel's own fill only while the glass is not there): the rows have none of their own,
        // only the one under the pointer is marked, as in the hover preview
        let fill = glass_watch::dock_panel_fill(dark, self.glass.as_ref().is_none_or(|g| g.fallback()));
        root = root.bg(fill).overflow_hidden();
        let (text, secondary) = (pal.text().hsla(), pal.text_secondary().hsla());
        let (row_hot, rule) = (pal.hover_fill().hsla(), pal.separator().hsla());
        let placeholder = pal.placeholder_fill().hsla();
        let (button_fill, button_hot) = (pal.field_fill().hsla(), pal.pressed_fill().hsla());
        let bar = Tint::new(accent & 0xFF_FFFF, 0.9).hsla();
        let words = Words::current();
        let animate = settings::animations();
        let now = Instant::now();
        for i in 0..self.slots.len() {
            let (toast, born, left, leaving) = {
                let s = &self.slots[i];
                (s.toast.clone(), s.shown_at, s.left(now), s.leaving)
            };
            let id = toast.id;
            let (opacity, shift) = match leaving {
                Some(at) => {
                    let p = progress(now.saturating_duration_since(at).as_millis() as u64, LEAVE_MS, animate);
                    (1.0 - p, p * SHIFT)
                }
                None => {
                    let p = progress(now.saturating_duration_since(born).as_millis() as u64, ENTER_MS, animate);
                    (p, (1.0 - p) * SHIFT)
                }
            };
            let hot = self.hover == Some(id) && leaving.is_none();
            let top = card_top(self.place, i, self.slots.len());
            let shift = content_shift(self.place, shift);
            let fraction = (left.as_secs_f32() / LIFETIME.as_secs_f32()).clamp(0.0, 1.0);
            let picture = self.picture(&toast.app_id, &toast.app, placeholder, scale, cx);
            let heading: SharedString = format!("{} · {}", toast.app, (words.tr)("şimdi")).into();
            let buttons = |key: &'static str, rule: NotifRule, n: usize| {
                div()
                    .id(("np-rule", id as usize * 4 + n))
                    .px(px(8.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .bg(button_fill)
                    .text_size(px(11.))
                    .text_color(text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(button_hot))
                    .child((words.tr)(key))
                    // the press is the button's: the card under it would take it as its own click and open the app
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.rule(id, rule, cx);
                    }))
            };
            let card = div()
                .id(("np-card", id as usize))
                .absolute()
                .left_0()
                .top(px(top))
                .w(px(CARD_W))
                .h(px(CARD_H))
                .overflow_hidden()
                .when(hot, |d| d.bg(row_hot))
                .opacity(opacity)
                .text_color(text)
                .cursor_pointer()
                .on_hover(cx.listener(move |this, on: &bool, _, cx| this.hover_card(id, *on, cx)))
                .on_click(cx.listener(move |this, _, _, cx| this.open(id, cx)))
                .child(
                    div()
                        .size_full()
                        .relative()
                        .top(px(shift))
                        .px(px(12.))
                        .py(px(10.))
                        .flex()
                        .gap(px(10.))
                        .child(picture)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .h(px(16.))
                                        .child(div().flex_1().min_w_0().truncate().text_size(px(11.)).text_color(secondary).child(heading))
                                        .child(
                                            div()
                                                .id(("np-x", id as usize))
                                                .size(px(16.))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded_full()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(button_hot))
                                                .child(Icon::new(L::X).size(px(11.)).text_color(secondary))
                                                .on_mouse_down(MouseButton::Left, cx.listener(move |_, _, _, cx| {
                                                    cx.stop_propagation();
                                                    notif_popups::dismiss(id, cx);
                                                })),
                                        ),
                                )
                                .child(div().h(px(18.)).truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(toast.title.clone()))
                                // two lines, or one while the rule buttons take the second
                                .child(div().text_size(px(12.)).line_height(px(15.)).text_color(secondary).overflow_hidden().when(hot, |d| d.max_h(px(15.))).when(!hot, |d| d.max_h(px(30.))).child(toast.body.clone())),
                        ),
                )
                .when(hot, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(12. + APP_ICON + 10.))
                            .bottom(px(8.))
                            .flex()
                            .gap(px(6.))
                            .child(buttons("Yalnızca zil", NotifRule::Bell, 0))
                            .child(buttons("Uygulamayı yoksay", NotifRule::Ignore, 1)),
                    )
                })
                // the time that is left
                .child(div().absolute().left_0().bottom_0().h(px(2.)).w(px(CARD_W * fraction)).bg(bar));
            root = root.child(card);
        }
        // the lines between the rows
        for k in 1..self.slots.len() {
            root = root.child(div().absolute().left(px(12.)).right(px(12.)).top(px(k as f32 * (CARD_H + RULE) - RULE)).h(px(RULE)).bg(rule));
        }
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Named, so it wins over the glob: `gpui_kit::*` (through `super::*`) brings GPUI's own `test` attribute, which would take the
    // place of the built-in one (see the note in `cal_view.rs`).
    use std::prelude::v1::test;

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn the_time_runs_down_from_five_seconds() {
        let t0 = Instant::now();
        assert_eq!(remaining(t0, Duration::ZERO, None, t0), LIFETIME);
        assert_eq!(remaining(t0, Duration::ZERO, None, at(t0, 3_000)), Duration::from_secs(2));
        assert_eq!(remaining(t0, Duration::ZERO, None, at(t0, 5_000)), Duration::ZERO);
        assert_eq!(remaining(t0, Duration::ZERO, None, at(t0, 9_000)), Duration::ZERO, "never below zero");
    }

    #[test]
    fn a_pause_stops_the_clock_and_its_end_gives_the_time_back() {
        let t0 = Instant::now();
        // paused at 3 s: still 2 s left however long the pointer stays
        assert_eq!(remaining(t0, Duration::ZERO, Some(at(t0, 3_000)), at(t0, 3_000)), Duration::from_secs(2));
        assert_eq!(remaining(t0, Duration::ZERO, Some(at(t0, 3_000)), at(t0, 60_000)), Duration::from_secs(2));
        // resumed at 10 s (7 s paused): at 12 s it has run 12 - 7 = 5 s
        assert_eq!(remaining(t0, Duration::from_secs(7), None, at(t0, 10_000)), Duration::from_secs(2));
        assert_eq!(remaining(t0, Duration::from_secs(7), None, at(t0, 12_000)), Duration::ZERO);
        // two pauses add up
        assert_eq!(remaining(t0, Duration::from_millis(1_500), Some(at(t0, 4_000)), at(t0, 8_000)), Duration::from_millis(2_500));
    }

    #[test]
    fn a_pause_that_began_before_the_card_counts_from_the_card() {
        let t0 = Instant::now();
        let mut s = Slot { toast: toast(1, "a"), shown_at: at(t0, 1_000), paused_total: Duration::ZERO, paused_since: Some(at(t0, 500)), leaving: None };
        s.resume(at(t0, 2_000));
        assert_eq!(s.paused_total, Duration::from_millis(1_000), "from 1 s (its own start), not 0.5 s");
        assert!(s.paused_since.is_none());
        s.resume(at(t0, 3_000));
        assert_eq!(s.paused_total, Duration::from_millis(1_000), "resuming twice changes nothing");
    }

    #[test]
    fn the_motion_eases_out_and_is_skipped_with_animations_off() {
        assert_eq!(progress(0, 160, true), 0.0);
        assert_eq!(progress(160, 160, true), 1.0);
        assert_eq!(progress(500, 160, true), 1.0);
        let half = progress(80, 160, true);
        assert!(half > 0.5 && half < 1.0, "eased out: more than half done at half the time ({half})");
        assert_eq!(progress(0, 160, false), 1.0, "no motion: done at once");
    }

    fn toast(id: u32, app_id: &str) -> Toast {
        Toast { id, app_id: app_id.into(), app: "App".into(), title: String::new(), body: String::new(), created: 0 }
    }

    #[test]
    fn a_rule_replaces_the_same_program_whatever_its_letter_case() {
        let mut rules = BTreeMap::new();
        rules.insert("Contoso.App!App".to_string(), NotifRule::Windows);
        rules.insert("Other!X".to_string(), NotifRule::Ignore);
        with_rule(&mut rules, "contoso.app!app", NotifRule::Bell);
        assert_eq!(rules.len(), 2);
        assert_eq!(settings::rule_for(&rules, "Contoso.App!App"), NotifRule::Bell);
        assert_eq!(settings::rule_for(&rules, "Other!X"), NotifRule::Ignore);
    }

    #[test]
    fn the_cards_of_one_program_are_found_whatever_the_letter_case() {
        let items = vec![toast(1, "A!A"), toast(2, "B!B"), toast(3, "a!a")];
        assert_eq!(ids_of_app(&items, "A!A"), [1, 3]);
        assert!(ids_of_app(&items, "C!C").is_empty());
    }

    #[test]
    fn the_window_is_as_tall_as_its_cards_and_the_room_to_move() {
        assert_eq!(window_size(1), (CARD_W, CARD_H));
        // (the newest card, the last slot: nearest the dock at the bottom, or on top in the top corner; both fill the window exactly)
        let (n, h) = (3, window_size(3).1);
        assert_eq!(card_top(PopupPlace::Dock, n - 1, n) + CARD_H, h);
        assert_eq!(card_top(PopupPlace::Dock, 0, n), 0.0);
        assert_eq!(card_top(PopupPlace::TopRight, n - 1, n), 0.0);
        assert_eq!(card_top(PopupPlace::TopRight, 0, n) + CARD_H, h);
        // (a row coming in starts SHIFT away from the side it comes from: below at the dock, above in the top corner)
        assert_eq!(content_shift(PopupPlace::Dock, SHIFT), SHIFT);
        assert_eq!(content_shift(PopupPlace::TopRight, SHIFT), -SHIFT);
        assert_eq!(window_size(3).1, 3.0 * CARD_H + 2.0 * RULE);
        assert_eq!(window_size(0), window_size(1));
    }

    #[test]
    fn the_corners_keep_off_the_dock_and_the_edges() {
        let work = Rect::from_xywh(0, 0, 1920, 1040);
        let size = window_size(1);
        let gap = rf_win::dock::layout::px(preview::icon_gap(1.0), 1.0);
        // a bottom dock: the bottom corner sits above its glass, the top one at the top edge, both EDGE from the right
        let glass = Rect::from_xywh(700, 980, 520, 56);
        let b = corner_rect(false, size, 1.0, work, glass, false, 1.0);
        assert_eq!((b.right, b.bottom), (1920 - 12, 980 - gap));
        assert_eq!(b.width(), CARD_W as i32);
        let t = corner_rect(true, size, 1.0, work, glass, false, 1.0);
        assert_eq!((t.right, t.top), (1920 - 12, 12));
        assert_eq!(t.height(), b.height());
        // a dock that reserves its room (its glass under the work area): the work area's own edge is the limit
        let under = Rect::from_xywh(700, 1046, 520, 30);
        assert_eq!(corner_rect(false, size, 1.0, work, under, false, 1.0).bottom, 1040 - 12);
        // a right (vertical) dock: the corners keep to its left
        let side = Rect::from_xywh(1850, 300, 60, 440);
        let r = corner_rect(false, size, 1.0, work, side, true, 1.0);
        assert_eq!((r.right, r.bottom), (1850 - gap, 1040 - 12));
        // at 150 %: device px
        assert_eq!(corner_rect(true, size, 1.5, work, glass, false, 1.0).width(), (CARD_W * 1.5).round() as i32);
        // an unknown number is the default place
        assert_eq!(PopupPlace::from_setting(9), PopupPlace::Dock);
    }
}
