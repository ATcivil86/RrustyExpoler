//! The dock's own notification pop-ups (the cards above the dock). The logic that decides WHAT is shown is `notif_popups.rs`
//! ([`PopupQueue`]); this file is the window and the cards.
//!
//! THE CARDS: separate glass cards 360 px wide, each in its own window with the islands' own glass ([`IslandGlass`]: the dock's
//! radius, its shadow, the tone that follows what is behind it, no wash over it), [`GAP`] apart, centred on the dock's middle island
//! and sitting just above it, or in a corner (`Settings::dock_popup_place`). At most [`MAX_SHOWN`], the newest nearest the dock (on
//! top in the top corner). Each card shows the app's picture (a letter box until it arrives), the title with "now" and a round x, the
//! app's name, the body (two lines at most) and a thin line with the time that is left of [`LIFETIME`]. A card goes by itself when its time is up; the pointer on any card pauses the time of ALL cards
//! ([`remaining`]) and shows, on the card under it, a small "more" button next to the x. The two rule buttons ("Bell only", "Ignore
//! app") show only after that button was pressed, in place of the body, and go again when the pointer leaves the card
//! ([`menu_after`]): shown on hover alone, they lay right where a click to open the app lands, and were pressed by mistake.
//!
//! WHAT THE USER CHOSE (Settings → Notifications, [`PopupLook`]): how long a card stays (or until it is closed), how many show at
//! once, the cards' size and their colours (the glass, or a solid light or dark card).
//!
//! WHAT A CLICK DOES: the card starts the app by its AUMID (as the bell's panel does) and leaves; the x only leaves; "Bell only" and
//! "Ignore app" save the program's rule in `notif_rules` (`settings::update`, which writes `settings.toml`) and drop every card of
//! that program. A card that leaves is still in the bell (the pop-up never removes the notification from Windows' list).
//!
//! THE WINDOWS: one per card, made when a card needs one ([`popup_win::open_hidden`]) and kept hidden while free; each is exactly as
//! big as its card (a transparent window bigger than its card would take the clicks of what is under it), shown and moved with
//! `geo::show_at` (never activated: `island::make_popup`, `SWP_NOACTIVATE`, `focus: false`) and hidden when its card has left. The
//! stack is placed from `popup_win::anchor_basis`, i.e. against the dock of the ACTIVE monitor, and laid out again when the cards'
//! number changes. On a vertical dock the cards stand to the side of it.
//!
//! ESCAPE: the window never takes the keyboard (the program in front keeps it, as with the hover preview), so Escape does not reach
//! it while the user types elsewhere. The handler is there for the moments the window does have the focus; the x and the timeout are
//! the ways out otherwise.
//!
//! MOTION: a card's content comes in with [`ENTER_MS`] of fade and an 8 px rise and leaves with [`LEAVE_MS`] of fade and an 8 px drop
//! (the glass cannot fade: a card that goes gives it up for the islands' own fill, which fades with it); with
//! animations off (`settings::animations`) it just appears and disappears.
//!
//! THE POINTER is read in the 16 ms tick against the cards' places ([`pointer_on`]), not taken from the windows' own hover: Windows
//! sends a window no last move when the pointer leaves it, so a window went on thinking the pointer was still on it, and coming back
//! to that card from another one was never seen (the buttons stayed on the other card). The gaps between the cards count as the
//! stack, so going from one card to the next neither restarts the clock nor makes the buttons blink.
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

use rf_win::dock::layout::px as dpx;

use super::backdrop::{self, IslandGlass};
use super::cc_model::Words;
use super::icons::{self, IconCache};
use super::look::{Env, Palette, Tint};
use super::notif_popups::{self, PopupQueue};
use super::popup_win;
use crate::settings::{self, NotifRule, Settings};

/// How long a card stays when nothing pauses it.
pub const LIFETIME: Duration = Duration::from_secs(5);
/// The most cards on the screen.
pub const MAX_SHOWN: usize = 3;
/// A card's width and height, logical px.
const CARD_W: f32 = 360.0;
const CARD_H: f32 = 92.0;
/// The space between two cards.
const GAP: f32 = 10.0;
/// The card's inner margin, left and right.
const PAD: f32 = 14.0;
/// How far a card's content moves while it comes in or goes (inside its own window, which clips it).
const SHIFT: f32 = 8.0;
const ENTER_MS: u64 = 160;
const LEAVE_MS: u64 = 120;
const APP_ICON: f32 = 34.0;
const TICK: Duration = Duration::from_millis(16);
/// How often a card's glass is looked at (the engine's state, the brightness behind it).
const GLASS_TICK: Duration = Duration::from_millis(100);

/// The cards' colours (`Settings::dock_popup_theme`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopupTheme {
    /// The islands' glass, whose tone follows what is behind it.
    #[default]
    Glass,
    /// A solid light card, whatever is behind it.
    Light,
    /// A solid dark card, whatever is behind it.
    Dark,
}

/// What the user chose for the pop-ups on Settings → Notifications: how long a card stays (`None`: until it is closed), how many show
/// at once, how big they are (`k`, a factor on every size of the card) and their colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopupLook {
    pub lifetime: Option<Duration>,
    pub max_shown: usize,
    pub k: f32,
    pub theme: PopupTheme,
}

impl Default for PopupLook {
    fn default() -> Self {
        PopupLook { lifetime: Some(LIFETIME), max_shown: MAX_SHOWN, k: 1.0, theme: PopupTheme::Glass }
    }
}

impl PopupLook {
    /// From the settings' numbers; a number this version does not know is the default.
    pub fn from_values(secs: u8, size: u8, theme: u8, max: u8) -> Self {
        PopupLook {
            lifetime: match secs {
                0 => None,
                3 | 5 | 8 | 10 => Some(Duration::from_secs(u64::from(secs))),
                _ => Some(LIFETIME),
            },
            max_shown: if (1..=5).contains(&max) { usize::from(max) } else { MAX_SHOWN },
            k: match size {
                85 => 0.85,
                120 => 1.2,
                _ => 1.0,
            },
            theme: match theme {
                1 => PopupTheme::Light,
                2 => PopupTheme::Dark,
                _ => PopupTheme::Glass,
            },
        }
    }

    /// The current settings' look (the default without settings).
    pub fn of(cx: &App) -> Self {
        cx.try_global::<Settings>()
            .map(|s| Self::from_values(s.dock_popup_secs, s.dock_popup_size, s.dock_popup_theme, s.dock_popup_max))
            .unwrap_or_default()
    }

    pub fn card_w(&self) -> f32 {
        CARD_W * self.k
    }

    pub fn card_h(&self) -> f32 {
        CARD_H * self.k
    }

    /// The time a card may stay, as [`remaining`] counts it (a card kept until it is closed never runs out).
    fn life(&self) -> Duration {
        self.lifetime.unwrap_or(Duration::MAX)
    }
}

// ---------------------------------------------------------------- the pure parts

/// Where the pointer `at` is on the stack of cards (`rects`, device px): the card under it, or the one it came from, `current`, while it
/// crosses a gap between two cards; and whether it is on the stack at all (the cards and the gaps between them), which pauses the clock.
pub fn pointer_on(rects: &[(u32, Rect)], at: Option<(i32, i32)>, current: Option<u32>) -> (Option<u32>, bool) {
    let Some((x, y)) = at else { return (None, false) };
    if let Some(&(id, _)) = rects.iter().find(|(_, r)| r.contains(x, y)) {
        return (Some(id), true);
    }
    let mut all = rects.iter().map(|(_, r)| *r);
    let Some(first) = all.next() else { return (None, false) };
    let stack = all.fold(first, |a, r| Rect { left: a.left.min(r.left), top: a.top.min(r.top), right: a.right.max(r.right), bottom: a.bottom.max(r.bottom) });
    if stack.contains(x, y) { (current.filter(|c| rects.iter().any(|(id, _)| id == c)), true) } else { (None, false) }
}

/// The time a card has left: `shown_at` is when it appeared, `paused_total` the time it spent paused before, `paused_since` when the
/// current pause began (`None` when not paused), `now` the moment asked. A pause counts from `paused_since` to `now` without being
/// added up yet, so the answer does not move while paused.
pub fn remaining(shown_at: Instant, paused_total: Duration, paused_since: Option<Instant>, now: Instant, life: Duration) -> Duration {
    let until = paused_since.unwrap_or(now);
    let running = until.saturating_duration_since(shown_at).saturating_sub(paused_total);
    life.saturating_sub(running)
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

/// The open "more" menu after the pointer moved to `hover`: it stays only while the pointer is on its own card, so the rule buttons are
/// never under a pointer that came there for something else.
pub fn menu_after(menu: Option<u32>, hover: Option<u32>) -> Option<u32> {
    menu.filter(|m| hover == Some(*m))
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

/// The top of the card in slot `i` of `n` (oldest first), logical px from the stack's top: the newest card is the bottom one, or the
/// top one in the top corner.
fn card_top(place: PopupPlace, i: usize, n: usize, card_h: f32) -> f32 {
    let row = if place.newest_on_top() { n - 1 - i } else { i };
    row as f32 * (card_h + GAP)
}

/// How far a card's content is from its place while it comes in or goes (`shift` from 0 to [`SHIFT`]): from below at the dock, from
/// above in the top corner.
fn content_shift(place: PopupPlace, shift: f32) -> f32 {
    if place.newest_on_top() { -shift } else { shift }
}

/// The rectangle (device px) of a pop-up of `size` logical px in a right corner (`top`, else the bottom one) of the monitor's `work`
/// area, [`EDGE`] from its edges and off the dock's `glass`: a bottom dock's top edge is the lowest it goes, a right (vertical) dock's
/// left edge the furthest right. Too big for the room, it is narrowed and shortened to it.
pub fn corner_rect(top: bool, size: (f32, f32), scale: f32, work: Rect, glass: Rect, vertical: bool, dock: f32) -> Rect {
    let gap = dpx(preview::icon_gap(dock), scale);
    let edge = dpx(EDGE, scale);
    let right = if vertical { (glass.left - gap).min(work.right - edge) } else { work.right - edge };
    let bottom = if vertical { work.bottom - edge } else { (glass.top - gap).min(work.bottom - edge) };
    let w = dpx(size.0, scale).clamp(1, (right - work.left).max(1));
    let h = dpx(size.1, scale).clamp(1, (bottom - work.top - edge).max(1));
    let y = if top { work.top + edge } else { bottom - h };
    Rect::from_xywh(right - w, y, w, h)
}

/// The size of the stack of `n` cards, logical px (each card's window is its part of it).
pub fn window_size(n: usize, look: &PopupLook) -> (f32, f32) {
    let n = n.max(1) as f32;
    (look.card_w(), n * look.card_h() + (n - 1.0) * GAP)
}

// ---------------------------------------------------------------- the host side

/// One card's window. A window is not tied to a card for good: when its card has gone it is hidden and the next card takes it.
struct Win {
    handle: WindowHandle<CardView>,
    hwnd: isize,
    /// The card it shows; `None` while it is free (and hidden).
    id: Option<u32>,
    /// Whether it has been made a frameless pop-up yet (`island::make_popup`, done once, before it is first shown).
    styled: bool,
}

#[derive(Default)]
struct PopupHost {
    /// The cards' state, shared by the windows; made with the first card.
    cards: Option<Entity<Cards>>,
    wins: Vec<Win>,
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

/// The dock ends: the windows go with it.
pub fn shutdown(cx: &mut App) {
    if !cx.has_global::<PopupHost>() {
        return;
    }
    let host = cx.remove_global::<PopupHost>();
    for w in host.wins {
        let _ = w.handle.update(cx, |v, window, _| {
            v.glass_off();
            window.remove_window();
        });
    }
}

/// The toolkit's ids of the windows made so far.
pub fn window_ids(cx: &App) -> Vec<WindowId> {
    cx.try_global::<PopupHost>().map(|h| h.wins.iter().map(|w| w.handle.window_id()).collect()).unwrap_or_default()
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
    let max = PopupLook::of(cx).max_shown;
    // only the newest are drawn; an older one that is pushed out is not drawn later either (it is in the bell)
    if items.len() > max {
        for t in &items[..items.len() - max] {
            notif_popups::dismiss(t.id, cx);
        }
        // (the dismissal changes the queue again, which brings this function back with the trimmed list)
        return;
    }
    let cards = match host_g(cx).cards.clone() {
        Some(c) => c,
        None if items.is_empty() => return,
        None => {
            let c = cx.new(|_| Cards::new());
            host_g(cx).cards = Some(c.clone());
            c
        }
    };
    cards.update(cx, |c, cx| c.set_items(&items, cx));
    place(cx);
}

/// A new card window, hidden. `None` when it cannot be made.
fn make_window(cards: Entity<Cards>, cx: &mut App) -> Option<Win> {
    let (scale, _, glass) = popup_win::anchor_basis(cx)?;
    let display = cx.primary_display().map(|d| d.id());
    let look = PopupLook::of(cx);
    let handle = popup_win::open_hidden((look.card_w(), look.card_h()), display, glass, scale, on_window_close, move |_, cx| CardView::new(cards, cx), cx)?;
    let hwnd = handle.update(cx, |_, window, _| crate::look::window::hwnd_of(window)).ok().filter(|h| *h != 0)?;
    // (styled when first shown, outside any update: see `place`)
    let _ = handle.update(cx, |v, _, _| v.hwnd = hwnd);
    Some(Win { handle, hwnd, id: None, styled: false })
}

/// Puts every card in its own window: the stack is laid out as one block (above the dock's middle island, beside a vertical dock or in
/// a corner, on the dock's own monitor) and each card's window is its part of it. A window whose card has gone is hidden and freed.
fn place(cx: &mut App) {
    let Some(cards) = cx.try_global::<PopupHost>().and_then(|h| h.cards.clone()) else { return };
    let ids: Vec<u32> = cards.read(cx).slots.iter().map(|s| s.toast.id).collect();
    let mut gone = Vec::new();
    for w in &mut host_g(cx).wins {
        if w.id.is_some_and(|id| !ids.contains(&id)) {
            w.id = None;
            gone.push((w.handle, w.hwnd));
        }
    }
    for (handle, hwnd) in gone {
        let _ = handle.update(cx, |v, _, _| {
            v.id = None;
            v.glass_off();
        });
        // (hiding makes Windows send the window messages at once: outside any update, as the hover preview does)
        cx.spawn(async move |_| geo::hide(hwnd)).detach();
    }
    if ids.is_empty() {
        cards.update(cx, |c, _| c.rects.clear());
        return;
    }
    let Some((scale, work, glass)) = popup_win::anchor_basis(cx) else { return };
    let dock = super::host::size_on(super::host::active(cx), cx);
    let n = ids.len();
    let look = PopupLook::of(cx);
    let size = window_size(n, &look);
    let at = cx.try_global::<Settings>().map(|s| PopupPlace::from_setting(s.dock_popup_place)).unwrap_or_default();
    let vertical = super::host::vertical(cx);
    let stack = match at {
        PopupPlace::Dock if vertical => preview::beside_icon((glass.top + glass.bottom) / 2, glass.left, size, scale, dock, work),
        PopupPlace::Dock => preview::above_icon((glass.left + glass.right) / 2, glass.top, size, scale, dock, work),
        corner => corner_rect(corner == PopupPlace::TopRight, size, scale, work, glass, vertical, dock),
    };
    let mut rects = Vec::with_capacity(n);
    for (i, &id) in ids.iter().enumerate() {
        let top = stack.top + dpx(card_top(at, i, n, look.card_h()), scale);
        let rect = Rect::from_xywh(stack.left, top, stack.width(), dpx(look.card_h(), scale).min(stack.bottom - top).max(1));
        let wins = &host_g(cx).wins;
        let k = match wins.iter().position(|w| w.id == Some(id)).or_else(|| wins.iter().position(|w| w.id.is_none())) {
            Some(k) => k,
            None => match make_window(cards.clone(), cx) {
                Some(w) => {
                    host_g(cx).wins.push(w);
                    host_g(cx).wins.len() - 1
                }
                None => continue,
            },
        };
        let w = &mut host_g(cx).wins[k];
        w.id = Some(id);
        let style = !std::mem::replace(&mut w.styled, true);
        let (handle, hwnd) = (w.handle, w.hwnd);
        let _ = handle.update(cx, |v, _, cx| {
            if v.id != Some(id) {
                v.id = Some(id);
                cx.notify();
            }
        });
        rects.push((id, rect));
        cx.spawn(async move |cx| {
            // never activated, no frame: what is drawn is all there is (the same styling as the hover preview). Outside any update: the
            // frame change makes Windows send the window a move and a resize at once, and inside one GPUI could not take them ("RefCell
            // already borrowed" in the log, once for each new window)
            if style && let Err(e) = island::make_popup(hwnd) {
                log::warn!("dock: a notification pop-up window could not be styled: {e:#}");
            }
            geo::show_at(hwnd, rect);
            // the glass goes on once the window is on the screen (as the islands' and the hover preview's)
            cx.update(|cx| {
                let _ = handle.update(cx, |v, _, cx| v.glass_on(rect, scale, cx));
            });
        })
        .detach();
    }
    cards.update(cx, |c, cx| {
        c.rects = rects;
        c.place = at;
        cx.notify();
    });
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

// ---------------------------------------------------------------- the cards' state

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
    fn left(&self, now: Instant, life: Duration) -> Duration {
        remaining(self.shown_at, self.paused_total, self.paused_since, now, life)
    }

    fn resume(&mut self, now: Instant) {
        if let Some(since) = self.paused_since.take() {
            self.paused_total += now.saturating_duration_since(since.max(self.shown_at));
        }
    }
}

/// What the card windows share: the cards, their clock, the pause and the pictures.
pub struct Cards {
    slots: Vec<Slot>,
    /// Each card window's place on the screen, device px (to read the pointer against).
    rects: Vec<(u32, Rect)>,
    /// Where the stack is, which decides from which side a card comes in.
    place: PopupPlace,
    /// The pointer is on a card: every card's time is paused.
    paused: bool,
    /// The card under the pointer (highlighted, with its "more" button).
    hover: Option<u32>,
    /// The card whose "more" menu is open: its rule buttons take the place of the body. It closes when the pointer leaves that card.
    menu: Option<u32>,
    icons: IconCache,
    ticker: Option<Task<()>>,
}

impl Cards {
    fn new() -> Self {
        Cards { slots: Vec::new(), rects: Vec::new(), place: PopupPlace::default(), paused: false, hover: None, menu: None, icons: IconCache::default(), ticker: None }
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
        let (hover, inside) = pointer_on(&self.rects, geo::cursor(), self.hover);
        let moved = hover != self.hover || inside != self.paused;
        self.hover = hover;
        self.menu = menu_after(self.menu, hover);
        self.set_paused(inside, now);
        let life = PopupLook::of(cx).life();
        let before = self.slots.len();
        self.slots.retain(|s| s.leaving.is_none_or(|at| now.saturating_duration_since(at).as_millis() < u128::from(LEAVE_MS)));
        let due: Vec<u32> = self.slots.iter().filter(|s| s.leaving.is_none() && s.left(now, life).is_zero()).map(|s| s.toast.id).collect();
        let changed = self.slots.len() != before;
        let empty = self.slots.is_empty();
        if empty {
            self.ticker = None;
            self.hover = None;
            self.menu = None;
            self.paused = false;
        }
        // (a redraw only when something on the cards moves: the time line runs while not paused, a card comes in or goes, the pointer
        // went to another card; three windows redrawn every 16 ms for nothing made the hover stutter)
        let moving = self.slots.iter().any(|s| s.leaving.is_some() || now.saturating_duration_since(s.shown_at).as_millis() < u128::from(ENTER_MS));
        if !self.paused || moving || moved || changed {
            cx.notify();
        }
        if !due.is_empty() {
            cx.defer(move |cx| {
                for id in due {
                    notif_popups::dismiss(id, cx);
                }
            });
        }
        if changed {
            // (a card has gone: its window is hidden and the others close up, or all go when none is left)
            cx.defer(place);
        }
        !empty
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

    /// The pointer came onto a card: shown at once, without waiting for the tick (which alone decides when it has left, see
    /// [`pointer_on`]).
    fn hover_card(&mut self, id: u32, on: bool, cx: &mut Context<Self>) {
        if on && self.hover != Some(id) {
            self.hover = Some(id);
            self.set_paused(true, Instant::now());
            cx.notify();
        }
    }

    /// The "more" button of a card: opens its menu (the rule buttons), or closes it again.
    fn toggle_menu(&mut self, id: u32, cx: &mut Context<Self>) {
        self.menu = if self.menu == Some(id) { None } else { Some(id) };
        cx.notify();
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
        cx.defer(move |cx| notif_popups::dismiss(id, cx));
    }

    fn rule(&mut self, id: u32, rule: NotifRule, cx: &mut Context<Self>) {
        let Some(aumid) = self.toast_of(id).map(|t| t.app_id.clone()) else { return };
        // (written from the message loop, outside this update: saving the settings refreshes the windows)
        cx.defer(move |cx| choose_rule(aumid, rule, cx));
    }

    /// A program's picture at `icon` px, a first-letter box until it has arrived.
    fn picture(&mut self, app_id: &str, name: &str, placeholder: Hsla, icon: f32, scale: f32, cx: &mut Context<Self>) -> AnyElement {
        let px_size = (icon * scale.max(1.0)).ceil() as u32;
        let key = format!("p:{app_id}@{px_size}");
        if !app_id.is_empty() {
            if let Some(img) = self.icons.get(&key) {
                return gpui_kit::img(img).size(px(icon)).flex_shrink_0().into_any_element();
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
            .size(px(icon))
            .flex_shrink_0()
            .rounded(px(icon * 0.24))
            .bg(placeholder)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(icon * 0.5))
            .map(|d| match unnamed(name) {
                // (Windows gave neither the program nor its name: a bell, not a "?")
                true => d.child(Icon::new(L::Bell).size(px(icon * 0.55))),
                false => d.child(super::plan::initial(name)),
            })
            .into_any_element()
    }
}

/// A program Windows told nothing about (no AppUserModelID registered, so no name): its picture is a bell.
pub(super) fn unnamed(name: &str) -> bool {
    !name.chars().any(char::is_alphanumeric)
}

// ---------------------------------------------------------------- one card's window

pub struct CardView {
    cards: Entity<Cards>,
    /// The card shown; `None` while the window is free.
    id: Option<u32>,
    hwnd: isize,
    /// The island glass while the window is on the screen; `None` (or its fallback) paints the islands' own fill.
    glass: Option<IslandGlass>,
    /// Looks at the engine and at the brightness behind the glass a few times a second, while the glass is on.
    glass_ticker: Option<Task<()>>,
    focus: FocusHandle,
    _cards: Subscription,
}

impl CardView {
    fn new(cards: Entity<Cards>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&cards, |_, _, cx| cx.notify());
        CardView { cards, id: None, hwnd: 0, glass: None, glass_ticker: None, focus: cx.focus_handle(), _cards: sub }
    }

    /// The window is on the screen at `rect` (device px): the island glass fills it, with the dock's radius and shadow and the tone
    /// that follows what is behind it. Called again when the window moves: only a new size is told to the engine.
    fn glass_on(&mut self, rect: Rect, scale: f32, cx: &mut Context<Self>) {
        if self.hwnd == 0 || self.id.is_none() || PopupLook::of(cx).theme != PopupTheme::Glass {
            return;
        }
        let shape = [0.0, 0.0, rect.width() as f32, rect.height() as f32];
        if let Some(g) = self.glass.as_mut() {
            g.set_shape(shape);
            return;
        }
        let dark = cx.try_global::<Env>().is_none_or(|e| e.dark);
        let mut g = IslandGlass::new();
        g.set_shape(shape);
        g.start(self.hwnd, dark, scale, backdrop::now_ms());
        self.glass = Some(g);
        self.glass_ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(GLASS_TICK).await;
                let more = this.update(cx, |v, cx| {
                    let Some(g) = v.glass.as_mut() else { return false };
                    let now = backdrop::now_ms();
                    let (a, b) = (g.tick(now), g.poll_tone(now));
                    if a || b {
                        cx.notify();
                    }
                    true
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// The window is hidden: the glass comes off (a new one goes on when it shows again).
    fn glass_off(&mut self) {
        if let Some(mut g) = self.glass.take() {
            g.release();
        }
        self.glass_ticker = None;
    }
}

impl Render for CardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().id("notif-card").relative().size_full().track_focus(&self.focus);
        let Some(id) = self.id else { return root.into_any_element() };
        let now = Instant::now();
        let look = PopupLook::of(cx);
        let k = look.k;
        // every size of the card follows the chosen card size
        let z = move |v: f32| px(v * k);
        let (toast, born, left, leaving, hot, menu) = {
            let c = self.cards.read(cx);
            let Some(s) = c.slots.iter().find(|s| s.toast.id == id) else { return root.into_any_element() };
            let live = s.leaving.is_none();
            (s.toast.clone(), s.shown_at, s.left(now, look.life()), s.leaving, c.hover == Some(id) && live, c.menu == Some(id) && live)
        };
        let place = self.cards.read(cx).place;
        let (env_dark, accent, scale) = cx.try_global::<Env>().map_or((true, 0x0A84FF, 1.0), |e| (e.dark, e.accent, e.scale));
        // the island's colours: those that suit what is behind the glass, eased (as `host::frame_palette` gives the islands); a fixed
        // light or dark theme is a solid card of that theme, without the glass
        let clock = backdrop::now_ms();
        let (pal, mut fallback) = match look.theme {
            PopupTheme::Light | PopupTheme::Dark => {
                self.glass_off();
                (Palette { mix: if look.theme == PopupTheme::Dark { 0.0 } else { 1.0 } }, true)
            }
            PopupTheme::Glass => match self.glass.as_ref() {
                Some(g) => {
                    if !g.tone_settled(clock) {
                        window.request_animation_frame();
                    }
                    (g.palette(clock), g.fallback() || g.plain())
                }
                None => (Palette { mix: if env_dark { 0.0 } else { 1.0 } }, true),
            },
        };
        // a card that goes: the glass cannot fade, so it gives way to the islands' own fill, which fades with the card
        if leaving.is_some() {
            if let Some(g) = self.glass.as_mut() {
                g.set_hidden(true);
            }
            fallback = true;
        }
        let animate = settings::animations();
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
        let shift = content_shift(place, shift);
        let (text, secondary) = (pal.text().hsla(), pal.text_secondary().hsla());
        let placeholder = pal.placeholder_fill().hsla();
        let (button_fill, button_hot) = (pal.field_fill().hsla(), pal.pressed_fill().hsla());
        let card_hot = pal.hover_fill().hsla();
        let bar = Tint::new(accent & 0xFF_FFFF, 0.85).hsla();
        let words = Words::current();
        // (kept until closed: no time line)
        let fraction = look.lifetime.map(|l| (left.as_secs_f32() / l.as_secs_f32()).clamp(0.0, 1.0));
        let icon = APP_ICON * k;
        let picture = self.cards.update(cx, |c, cx| c.picture(&toast.app_id, &toast.app, placeholder, icon, scale, cx));
        let heading: SharedString = if toast.app.trim().is_empty() { super::notif_model::unknown_app(words).into() } else { toast.app.clone().into() };
        let when: SharedString = (words.tr)("şimdi").into();
        let cards = self.cards.clone();
        // the rule buttons, behind the "more" button: shown only once its menu was opened on purpose
        let buttons = |key: &'static str, rule: NotifRule, n: usize| {
            let cards = cards.clone();
            div()
                .id(("np-rule", n))
                .flex_1()
                .h(z(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(z(8.))
                .bg(button_fill)
                .text_size(z(11.5))
                .text_color(text)
                .cursor_pointer()
                .hover(move |s| s.bg(button_hot))
                .child((words.tr)(key))
                // the press is the button's: the card under it would take it as its own click and open the app
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    cards.update(cx, |c, cx| c.rule(id, rule, cx));
                })
        };
        // a small round button of the title row (the x, the "more" menu)
        let round = move |key: &'static str, icon: L, on: bool| {
            div()
                .id(key)
                .size(z(18.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(if on { button_hot } else { button_fill })
                .cursor_pointer()
                .hover(move |s| s.bg(button_hot))
                .child(Icon::new(icon).size(z(10.)).text_color(secondary))
        };
        let menu_cards = self.cards.clone();
        let radius = rf_win::dock::layout::radius();
        let (hover_cards, open_cards) = (self.cards.clone(), self.cards.clone());
        root.rounded(px(radius))
            .overflow_hidden()
            .when(fallback, |d| d.bg(pal.fallback_fill().hsla()))
            .opacity(opacity)
            .text_color(text)
            .cursor_pointer()
            .on_hover(move |on: &bool, _, cx| hover_cards.update(cx, |c, cx| c.hover_card(id, *on, cx)))
            .on_click(move |_, _, cx| open_cards.update(cx, |c, cx| c.open(id, cx)))
            .on_key_down(cx.listener(move |_, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    cx.stop_propagation();
                    notif_popups::dismiss(id, cx);
                }
            }))
            .child(
                div()
                    .size_full()
                    .relative()
                    .top(px(shift))
                    // (rounded as the card: the clip of `overflow_hidden` is square, so a square highlight showed past the corners)
                    .rounded(px(radius))
                    .when(hot, |d| d.bg(card_hot))
                    .px(z(PAD))
                    .py(z(12.))
                    .flex()
                    .gap(z(12.))
                    .child(div().pt(z(2.)).child(picture))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(z(1.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(z(6.))
                                    .h(z(18.))
                                    .child(div().flex_1().min_w_0().truncate().text_size(z(13.)).font_weight(FontWeight::SEMIBOLD).child(toast.title.clone()))
                                    .child(div().flex_shrink_0().text_size(z(11.)).text_color(secondary).child(when))
                                    // "more" only under the pointer: it opens the rule buttons, which are never shown without it
                                    .when(hot, |d| {
                                        d.child(round("np-more", L::Ellipsis, menu).on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            cx.stop_propagation();
                                            menu_cards.update(cx, |c, cx| c.toggle_menu(id, cx));
                                        }))
                                    })
                                    .child(round("np-x", L::X, false).on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        notif_popups::dismiss(id, cx);
                                    })),
                            )
                            .child(div().h(z(15.)).truncate().text_size(z(11.)).text_color(secondary).child(heading))
                            // two lines of the body, or the rule buttons while the "more" menu is open
                            .when(!menu, |d| d.child(div().text_size(z(12.)).line_height(z(16.)).max_h(z(32.)).overflow_hidden().child(toast.body.clone())))
                            .when(menu, |d| {
                                d.child(div().mt(z(4.)).flex().gap(z(6.)).child(buttons("Yalnızca zil", NotifRule::Bell, 0)).child(buttons("Uygulamayı yoksay", NotifRule::Ignore, 1)))
                            }),
                    ),
            )
            // the time that is left: a thin line inside the card's bottom edge
            .when_some(fraction, |d, fraction| {
                d.child(
                    div()
                        .absolute()
                        .left(z(PAD + APP_ICON + 12.))
                        .bottom(z(7.))
                        .h(px(2.))
                        .w(z((CARD_W - 2. * PAD - APP_ICON - 12.) * fraction))
                        .rounded_full()
                        .bg(bar),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Named, so it wins over the glob: `gpui_kit::*` (through `super::*`) brings GPUI's own `test` attribute, which would take the
    // place of the built-in one (see the note in `cal_view.rs`).
    use std::prelude::v1::test;

    #[test]
    fn a_program_windows_names_nothing_about_gets_the_bell_and_a_named_one_its_letter() {
        assert!(unnamed(""));
        assert!(unnamed("  "));
        assert!(!unnamed("Posta"));
        assert_eq!(super::super::plan::initial("Posta"), "P");
    }

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn the_time_runs_down_from_five_seconds() {
        let t0 = Instant::now();
        assert_eq!(remaining(t0, Duration::ZERO, None, t0, LIFETIME), LIFETIME);
        assert_eq!(remaining(t0, Duration::ZERO, None, at(t0, 3_000), LIFETIME), Duration::from_secs(2));
        assert_eq!(remaining(t0, Duration::ZERO, None, at(t0, 5_000), LIFETIME), Duration::ZERO);
        assert_eq!(remaining(t0, Duration::ZERO, None, at(t0, 9_000), LIFETIME), Duration::ZERO, "never below zero");
    }

    #[test]
    fn a_card_kept_until_closed_never_runs_out() {
        let t0 = Instant::now();
        let look = PopupLook::from_values(0, 100, 0, 3);
        assert_eq!(look.lifetime, None);
        assert!(!remaining(t0, Duration::ZERO, None, at(t0, 86_400_000), look.life()).is_zero());
        let ten = PopupLook::from_values(10, 100, 0, 3);
        assert_eq!(remaining(t0, Duration::ZERO, None, at(t0, 8_000), ten.life()), Duration::from_secs(2));
    }

    #[test]
    fn the_look_reads_the_settings_and_falls_back_to_the_default() {
        assert_eq!(PopupLook::from_values(5, 100, 0, 3), PopupLook::default());
        let d = Settings::default();
        assert_eq!(PopupLook::from_values(d.dock_popup_secs, d.dock_popup_size, d.dock_popup_theme, d.dock_popup_max), PopupLook::default(), "the defaults are the old look");
        assert_eq!(PopupLook::from_values(7, 50, 9, 0), PopupLook::default(), "unknown numbers");
        assert_eq!(PopupLook::from_values(7, 50, 9, 9).max_shown, MAX_SHOWN);
        let l = PopupLook::from_values(3, 120, 2, 5);
        assert_eq!((l.lifetime, l.max_shown, l.theme), (Some(Duration::from_secs(3)), 5, PopupTheme::Dark));
        assert_eq!(l.card_w(), CARD_W * 1.2);
        assert_eq!(PopupLook::from_values(5, 85, 1, 1).theme, PopupTheme::Light);
    }

    #[test]
    fn the_rule_buttons_need_the_more_menu_and_go_with_the_pointer() {
        assert_eq!(menu_after(Some(1), Some(1)), Some(1), "open while the pointer is on its card");
        assert_eq!(menu_after(Some(1), Some(2)), None, "another card: closed");
        assert_eq!(menu_after(Some(1), None), None, "pointer gone: closed");
        assert_eq!(menu_after(None, Some(1)), None, "the pointer alone never opens it");
    }

    #[test]
    fn a_pause_stops_the_clock_and_its_end_gives_the_time_back() {
        let t0 = Instant::now();
        // paused at 3 s: still 2 s left however long the pointer stays
        assert_eq!(remaining(t0, Duration::ZERO, Some(at(t0, 3_000)), at(t0, 3_000), LIFETIME), Duration::from_secs(2));
        assert_eq!(remaining(t0, Duration::ZERO, Some(at(t0, 3_000)), at(t0, 60_000), LIFETIME), Duration::from_secs(2));
        // resumed at 10 s (7 s paused): at 12 s it has run 12 - 7 = 5 s
        assert_eq!(remaining(t0, Duration::from_secs(7), None, at(t0, 10_000), LIFETIME), Duration::from_secs(2));
        assert_eq!(remaining(t0, Duration::from_secs(7), None, at(t0, 12_000), LIFETIME), Duration::ZERO);
        // two pauses add up
        assert_eq!(remaining(t0, Duration::from_millis(1_500), Some(at(t0, 4_000)), at(t0, 8_000), LIFETIME), Duration::from_millis(2_500));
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
    fn the_pointer_is_read_against_the_cards_and_the_gaps_keep_the_card() {
        let rects = [(1, Rect::from_xywh(0, 0, 100, 50)), (2, Rect::from_xywh(0, 60, 100, 50))];
        assert_eq!(pointer_on(&rects, Some((10, 10)), None), (Some(1), true));
        assert_eq!(pointer_on(&rects, Some((10, 70)), Some(1)), (Some(2), true), "back and forth between cards is always seen");
        assert_eq!(pointer_on(&rects, Some((10, 55)), Some(1)), (Some(1), true), "in the gap: still the card it came from, still paused");
        assert_eq!(pointer_on(&rects, Some((10, 55)), Some(9)), (None, true), "a card that has gone is not kept");
        assert_eq!(pointer_on(&rects, Some((200, 55)), Some(1)), (None, false));
        assert_eq!(pointer_on(&rects, None, Some(1)), (None, false));
        assert_eq!(pointer_on(&[], Some((0, 0)), None), (None, false));
    }

    #[test]
    fn the_window_is_as_tall_as_its_cards_and_the_room_to_move() {
        let d = PopupLook::default();
        assert_eq!(window_size(1, &d), (CARD_W, CARD_H));
        // (the newest card, the last slot: nearest the dock at the bottom, or on top in the top corner; both fill the window exactly)
        let (n, h) = (3, window_size(3, &d).1);
        assert_eq!(card_top(PopupPlace::Dock, n - 1, n, CARD_H) + CARD_H, h);
        assert_eq!(card_top(PopupPlace::Dock, 0, n, CARD_H), 0.0);
        assert_eq!(card_top(PopupPlace::TopRight, n - 1, n, CARD_H), 0.0);
        assert_eq!(card_top(PopupPlace::TopRight, 0, n, CARD_H) + CARD_H, h);
        // (a row coming in starts SHIFT away from the side it comes from: below at the dock, above in the top corner)
        assert_eq!(content_shift(PopupPlace::Dock, SHIFT), SHIFT);
        assert_eq!(content_shift(PopupPlace::TopRight, SHIFT), -SHIFT);
        assert_eq!(window_size(3, &d).1, 3.0 * CARD_H + 2.0 * GAP);
        // (the cards do not touch: the next one starts a GAP below)
        assert_eq!(card_top(PopupPlace::Dock, 1, n, CARD_H) - card_top(PopupPlace::Dock, 0, n, CARD_H), CARD_H + GAP);
        assert_eq!(window_size(0, &d), window_size(1, &d));
        // (a bigger card: the stack grows with it, the gap stays)
        let big = PopupLook::from_values(5, 120, 0, 3);
        assert_eq!(window_size(2, &big), (big.card_w(), 2.0 * big.card_h() + GAP));
        assert!(big.card_h() > CARD_H);
    }

    #[test]
    fn the_corners_keep_off_the_dock_and_the_edges() {
        let work = Rect::from_xywh(0, 0, 1920, 1040);
        let size = window_size(1, &PopupLook::default());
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
