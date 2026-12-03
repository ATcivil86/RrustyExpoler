//! The logic of the dock's own pop-ups (no window: the window is drawn from [`PopupQueue`]).
//!
//! The fast path of `rf_win::toasts::hint` (on while `dock_own_notifications` and `dock_own_popups` are both on) reads the whole list
//! soon after Windows' notification folder changes and hands over a [`FullRead`]: the notifications that are NEW, and the program of
//! each notification of the list. [`handle`] then, for every new one:
//! 1. `banner_life::silence_new`: a program seen for the first time is silenced at once (the registry work and the "already
//!    silenced" check are there), so Windows' banner does not show next to ours;
//! 2. looks up the program's rule ([`rule_for`]) and [`route`]s it: `Show` goes to the [`PopupQueue`]; `Bell`, `Ignore` and `Windows`
//!    do nothing here (the bell and Windows' own banner take care of them);
//! 3. logs, once per pop-up and without any text, how long after the notification was created it reached the queue.
//!
//! It also keeps the bell's dot: the count is the list minus the programs whose rule is `Ignore` ([`counted`]).
//!
//! THE QUEUE is a [`Global`]: the window (task 4) draws `cx.global::<PopupQueue>().items()` and redraws from
//! `cx.observe_global::<PopupQueue>(..)`, which fires on every change made through this module's functions. It takes what it shows
//! with [`dismiss`] / [`clear`]. The texts live here only while queued (at most [`QUEUE_CAP`]); they are never logged.

use std::collections::BTreeMap;

use gpui_kit::*;
use rf_win::toasts::hint::FullRead;
use rf_win::toasts::{self, Toast};

use crate::settings::{NotifRule, Settings, rule_for};

/// The most pop-ups waiting to be drawn; the oldest are dropped (they are still in the bell).
pub const QUEUE_CAP: usize = 20;

/// What a rule means for the pop-up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Draw the dock's pop-up.
    Popup,
    /// Nothing from here.
    Quiet,
}

pub fn route(rule: NotifRule) -> Route {
    match rule {
        NotifRule::Show => Route::Popup,
        NotifRule::Bell | NotifRule::Ignore | NotifRule::Windows => Route::Quiet,
    }
}

/// The notifications that get a pop-up, in the order given.
pub fn popups_for(rules: &BTreeMap<String, NotifRule>, fresh: Vec<Toast>) -> Vec<Toast> {
    fresh.into_iter().filter(|t| route(rule_for(rules, &t.app_id)) == Route::Popup).collect()
}

/// The count for the bell's dot: every notification of the list except those of programs the user told to ignore.
pub fn counted(rules: &BTreeMap<String, NotifRule>, apps: &[String]) -> usize {
    apps.iter().filter(|a| rule_for(rules, a) != NotifRule::Ignore).count()
}

/// Some program has the `Ignore` rule saved (the dot's count then needs the full reads even with the pop-ups off).
pub fn any_ignored(rules: &BTreeMap<String, NotifRule>) -> bool {
    rules.values().any(|r| *r == NotifRule::Ignore)
}

/// The list of the bell's panel: the notifications of programs the user told to ignore are not in it. Applied before grouping.
pub fn without_ignored(rules: &BTreeMap<String, NotifRule>, toasts: Vec<Toast>) -> Vec<Toast> {
    if !any_ignored(rules) {
        return toasts;
    }
    toasts.into_iter().filter(|t| rule_for(rules, &t.app_id) != NotifRule::Ignore).collect()
}

/// Adds to the queue, dropping the oldest above `cap`.
pub fn push_capped(items: &mut Vec<Toast>, new: Vec<Toast>, cap: usize) {
    items.extend(new);
    if items.len() > cap {
        items.drain(..items.len() - cap);
    }
}

/// The pop-ups waiting to be drawn, oldest first. Observe it with `cx.observe_global::<PopupQueue>`.
#[derive(Default)]
pub struct PopupQueue {
    items: Vec<Toast>,
}

impl Global for PopupQueue {}

impl PopupQueue {
    pub fn items(&self) -> &[Toast] {
        &self.items
    }
}

/// Puts the queue in place (idempotent). Called when the fast path starts; the window may call it too.
pub fn init(cx: &mut App) {
    if !cx.has_global::<PopupQueue>() {
        cx.set_global(PopupQueue::default());
    }
}

/// The window drew this one away (time out, X, click): it leaves the queue.
pub fn dismiss(id: u32, cx: &mut App) {
    if cx.has_global::<PopupQueue>() && cx.global::<PopupQueue>().items.iter().any(|t| t.id == id) {
        cx.global_mut::<PopupQueue>().items.retain(|t| t.id != id);
    }
}

/// Empties the queue (the feature went off).
pub fn clear(cx: &mut App) {
    if cx.has_global::<PopupQueue>() && !cx.global::<PopupQueue>().items.is_empty() {
        cx.global_mut::<PopupQueue>().items.clear();
    }
}

fn enqueue(new: Vec<Toast>, cx: &mut App) {
    if new.is_empty() {
        return;
    }
    init(cx);
    push_capped(&mut cx.global_mut::<PopupQueue>().items, new, QUEUE_CAP);
}

/// One read of the fast path arrived (on the UI thread, from `notif_state`).
pub fn handle(read: FullRead, cx: &mut App) {
    let (own, rules) = cx.try_global::<Settings>().map(|s| (s.dock_own_popups, s.notif_rules.clone())).unwrap_or_default();
    super::notif_state::counted_by_popups(read.access, counted(&rules, &read.apps), cx);
    // (the full reads also run only for the count, while a program is ignored and the pop-ups are off: then nothing is silenced or shown)
    if !own {
        return;
    }
    for t in &read.fresh {
        if !t.app_id.is_empty() {
            super::banner_life::silence_new(&t.app_id, cx);
        }
    }
    let shown = popups_for(&rules, read.fresh);
    if shown.is_empty() {
        return;
    }
    let now = toasts::now_unix_ms();
    for t in &shown {
        // (no text: the id and the delay; `created` has a resolution of one second)
        if t.created > 0 {
            log::info!("notif popup: {} ms after created", now - t.created * 1000);
        }
    }
    enqueue(shown, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    // Named, so it wins over the glob: `gpui_kit::*` (through `super::*`) brings GPUI's own `test` attribute, which would take the
    // place of the built-in one (see the note in `cal_view.rs`).
    use std::prelude::v1::test;

    fn toast(id: u32, app_id: &str) -> Toast {
        Toast { id, app_id: app_id.into(), app: "App".into(), title: String::new(), body: String::new(), created: 0 }
    }

    #[test]
    fn only_show_makes_a_popup() {
        assert_eq!(route(NotifRule::Show), Route::Popup);
        for r in [NotifRule::Bell, NotifRule::Ignore, NotifRule::Windows] {
            assert_eq!(route(r), Route::Quiet, "{r:?}");
        }
    }

    #[test]
    fn popups_follow_the_rule_of_each_program_and_keep_the_order() {
        let mut rules = BTreeMap::new();
        rules.insert("Bell!A".to_string(), NotifRule::Bell);
        rules.insert("Ign!A".to_string(), NotifRule::Ignore);
        rules.insert("Win!A".to_string(), NotifRule::Windows);
        let fresh = vec![toast(1, "Bell!A"), toast(2, "New!A"), toast(3, "Ign!A"), toast(4, "Win!A"), toast(5, "Shown!A")];
        let ids: Vec<u32> = popups_for(&rules, fresh).iter().map(|t| t.id).collect();
        assert_eq!(ids, [2, 5], "no rule means Show");
    }

    #[test]
    fn the_count_leaves_out_ignored_programs_only() {
        let mut rules = BTreeMap::new();
        rules.insert("Ign!A".to_string(), NotifRule::Ignore);
        rules.insert("Bell!A".to_string(), NotifRule::Bell);
        let apps: Vec<String> = ["Ign!A", "Bell!A", "ign!a", "Other!X", ""].map(String::from).to_vec();
        assert_eq!(counted(&rules, &apps), 3, "Bell, Other and the unnamed count; Ignore does not, whatever the case");
        assert_eq!(counted(&BTreeMap::new(), &apps), 5);
        assert_eq!(counted(&rules, &[]), 0);
    }

    #[test]
    fn the_panel_list_leaves_out_ignored_programs_before_grouping() {
        let mut rules = BTreeMap::new();
        let all = vec![toast(1, "Ign!A"), toast(2, "Other!X"), toast(3, "ign!a"), toast(4, "")];
        assert!(!any_ignored(&rules));
        assert_eq!(without_ignored(&rules, all.clone()).len(), 4, "no rule: everything");
        rules.insert("Bell!A".to_string(), NotifRule::Bell);
        assert!(!any_ignored(&rules), "only Ignore counts");
        rules.insert("Ign!A".to_string(), NotifRule::Ignore);
        assert!(any_ignored(&rules));
        let ids: Vec<u32> = without_ignored(&rules, all).iter().map(|t| t.id).collect();
        assert_eq!(ids, [2, 4], "case does not matter; the unnamed one stays");
    }

    #[test]
    fn the_queue_drops_the_oldest_above_the_cap() {
        let mut q = vec![toast(1, "a"), toast(2, "a")];
        push_capped(&mut q, vec![toast(3, "a"), toast(4, "a")], 3);
        assert_eq!(q.iter().map(|t| t.id).collect::<Vec<_>>(), [2, 3, 4]);
        push_capped(&mut q, vec![], 3);
        assert_eq!(q.len(), 3);
    }
}
