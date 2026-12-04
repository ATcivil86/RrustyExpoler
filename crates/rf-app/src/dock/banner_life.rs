//! When the dock switches Windows' pop-up banners off and when it puts them back (the registry work is `rf_win::toasts::banners`).
//!
//! The banners are silenced only while ALL of these hold ([`plan`]): the bell's panel is ours (`dock_own_notifications`), the pop-ups
//! are ours (`dock_own_popups`) and Windows let the dock read the notifications (`Access::Granted`; without it nothing could show the
//! notification instead). Any other state puts them back, so a notification is never invisible.
//!
//! WHEN IT RUNS (the dock's own process):
//! - at start, ALWAYS first: [`recover`] (a journal left by a crash is restored; it runs even when there is no right island), then
//!   [`start`] with the plan of the moment;
//! - when the settings are read again (`sync`, from `host::apply_reloaded`) and when the access changes (`sync`, from
//!   `notif_state::apply`): the plan decides silence or restore; a rule that became "Windows" for a program that is silenced puts only
//!   that one back;
//! - when the dock ends ([`stop`], from `host::shutdown`: the `stop` message, the switch off, the islands closed) and, for the ends
//!   that do not pass through `shutdown`, `rf_win::toasts::banners::restore_armed` (session end in `rf_win::dock::system`, the panic
//!   hook and `exits::after_run`). A kill, a power cut or a crash in native code cannot restore: the next start does it.
//!
//! The registry is touched by ONE worker thread, in the order the jobs were sent (so a restore never overtakes the silence before
//! it); [`stop`] and the end of the session restore on the spot, under the same lock inside `banners`.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};

use futures::StreamExt;

use gpui_kit::*;
use rf_win::toasts::{Access, banners};

use crate::settings::{NotifRule, Settings, rule_for};

/// What the plan asks of the registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Switch the pop-ups of the programs off (except the ones whose rule is "Windows").
    Silence,
    /// Put every banner back.
    Restore,
}

/// The decision: silence only with the dock's bell, the dock's pop-ups and the permission; anything else restores.
pub fn plan(own_notifications: bool, own_popups: bool, access: Access) -> Action {
    if own_notifications && own_popups && access == Access::Granted { Action::Silence } else { Action::Restore }
}

/// Whether a reading that is not "granted" is only held back (the banners stay as they are): access that flickers to "unavailable" or
/// "not asked" for one reading must not put every banner back and silence it again. `bad` counts the non-granted readings in a row
/// (this one included). An explicit "denied" acts at once; any other state needs two in a row. Only matters while silenced.
pub fn hold_back(access: Access, bad: u8, silenced: bool) -> bool {
    silenced && access != Access::Granted && access != Access::Denied && bad < 2
}

/// The programs Windows had at 0 before the dock ([`banners::Report::already_off`]) that still have no rule of their own: they get
/// "bell only", or they would start popping up in the dock (no rule means the dock's pop-up).
pub fn to_adopt(already_off: &[String], rules: &BTreeMap<String, NotifRule>) -> Vec<String> {
    already_off.iter().filter(|a| !a.is_empty() && !rules.keys().any(|k| k.eq_ignore_ascii_case(a))).cloned().collect()
}

/// The programs whose banner stays: those whose rule is "Windows".
pub fn exceptions(aumids: &[String], rules: &BTreeMap<String, NotifRule>) -> Vec<String> {
    aumids.iter().filter(|a| rule_for(rules, a) == NotifRule::Windows).cloned().collect()
}

/// The programs the user explicitly gave "Windows" (they may be silenced already: those are put back one by one).
pub fn released(rules: &BTreeMap<String, NotifRule>) -> Vec<String> {
    rules.iter().filter(|(_, r)| **r == NotifRule::Windows).map(|(a, _)| a.clone()).collect()
}

enum Job {
    /// Silence everything the registry lists but the exceptions; put back the ones explicitly released.
    Silence(BTreeMap<String, NotifRule>),
    SilenceOne(String),
    Restore,
}

fn worker(dir: PathBuf, adopt_tx: futures::channel::mpsc::UnboundedSender<Vec<String>>) -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    let spawned = std::thread::Builder::new().name("banner-life".into()).spawn(move || {
        while let Ok(job) = rx.recv() {
            if STOPPED.load(Ordering::SeqCst) && !matches!(job, Job::Restore) {
                continue;
            }
            match job {
                Job::Silence(rules) => {
                    for a in released(&rules) {
                        banners::restore_one(&dir, &a);
                    }
                    let aumids = banners::list_aumids();
                    let r = banners::silence(&dir, &aumids, &exceptions(&aumids, &rules));
                    log::info!("banners: {} of {} programs silenced", r.written, aumids.len());
                    if !r.already_off.is_empty() {
                        let _ = adopt_tx.unbounded_send(r.already_off);
                    }
                }
                Job::SilenceOne(a) => {
                    let r = banners::silence(&dir, &[a], &[] as &[String]);
                    if !r.already_off.is_empty() {
                        let _ = adopt_tx.unbounded_send(r.already_off);
                    }
                }
                Job::Restore => {
                    let n = banners::restore_all(&dir);
                    log::info!("banners: {n} restored");
                }
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("banners: the worker thread could not start: {e}");
    }
    tx
}

/// What the last `sync` asked for (so that the same state is not worked again), and the worker.
struct Life {
    tx: Sender<Job>,
    last: Option<(Action, BTreeMap<String, NotifRule>)>,
    stopped: bool,
    /// Readings of the access that were not "granted", in a row (see [`hold_back`]).
    bad: u8,
    /// The programs (lower case) already sent to the worker by [`silence_new`] since the last whole silencing: the bell's panel reads
    /// the list every 2 s, and each program is asked once, not on every reading.
    asked: HashSet<String>,
}

impl Global for Life {}

/// Set when the dock ends: jobs still queued for the worker that would silence something are dropped.
static STOPPED: AtomicBool = AtomicBool::new(false);

/// FIRST thing at the dock's start, with or without the right island: arms the end-of-session restore and puts back what a crash left.
/// Called once from `host::run`, before [`start`].
pub fn recover() {
    let Some(dir) = crate::settings::app_dir() else { return };
    banners::arm(&dir);
    // synchronous on purpose: it is a file check and, only after a crash, a few registry writes; it must come before the first silence
    let n = banners::recover_on_start(&dir);
    if n > 0 {
        log::warn!("banners: {n} programs put back after the last run did not end cleanly");
    }
}

/// Applies the plan of the moment (after [`recover`] and `notif_state::init`): the worker and the first sync.
pub fn start(cx: &mut App) {
    let Some(dir) = crate::settings::app_dir() else { return };
    let (adopt_tx, mut adopt_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
    cx.spawn(async move |cx| {
        while let Some(list) = adopt_rx.next().await {
            cx.update(|cx| adopt(list, cx));
        }
    })
    .detach();
    cx.set_global(Life { tx: worker(dir, adopt_tx), last: None, stopped: false, bad: 0, asked: HashSet::new() });
    sync(cx);
}

/// Programs the user had already silenced in Windows: they keep no pop-up (rule "bell only") instead of gaining the dock's.
fn adopt(list: Vec<String>, cx: &mut App) {
    if !cx.has_global::<Settings>() {
        return;
    }
    let todo = to_adopt(&list, &cx.global::<Settings>().notif_rules);
    if todo.is_empty() {
        return;
    }
    crate::settings::update(cx, move |s| {
        for a in &todo {
            // (checked again inside: the rules may have changed since the check above)
            if !s.notif_rules.keys().any(|k| k.eq_ignore_ascii_case(a)) {
                super::notif_popup_view::with_rule(&mut s.notif_rules, a, NotifRule::Bell);
            }
        }
    });
}

/// Every reading of the access, changed or not (`notif_state::apply`): counts the ones in a row that are not "granted".
pub fn note_access(access: Access, cx: &mut App) {
    if cx.has_global::<Life>() {
        let life = cx.global_mut::<Life>();
        life.bad = if access == Access::Granted { 0 } else { life.bad.saturating_add(1) };
    }
}

/// The plan of this moment from the settings and the access the dock last saw.
pub fn sync(cx: &mut App) {
    if !cx.has_global::<Life>() {
        return;
    }
    let access = cx.try_global::<super::notif_state::NotifState>().map_or(Access::NotAsked, |s| s.access);
    let (own, popups, rules) = match cx.try_global::<Settings>() {
        Some(s) => (s.dock_own_notifications, s.dock_own_popups, s.notif_rules.clone()),
        None => (false, false, BTreeMap::new()),
    };
    let action = plan(own, popups, access);
    let life = cx.global_mut::<Life>();
    if life.stopped {
        return;
    }
    // a lone odd reading of the access does not undo the silencing (the next reading decides)
    if action == Action::Restore && own && popups && hold_back(access, life.bad, matches!(life.last, Some((Action::Silence, _)))) {
        return;
    }
    // (the rules only matter while silencing: a change of them while restored is nothing to do)
    let now = (action, if action == Action::Silence { rules.clone() } else { BTreeMap::new() });
    if life.last.as_ref() == Some(&now) || (life.last.is_none() && action == Action::Restore) {
        life.last.get_or_insert(now);
        return;
    }
    life.last = Some(now);
    // (a whole silencing or a restore starts the programs over: each may be asked again)
    life.asked.clear();
    let _ = life.tx.send(match action {
        Action::Silence => Job::Silence(rules),
        Action::Restore => Job::Restore,
    });
}

/// A program that was not there when the dock silenced appeared (the pop-ups' reader, or the bell's panel while it is open, when the
/// pop-ups' reader is paused): silence it when the feature is on and its rule is not "Windows". Each program once (see `Life::asked`).
pub fn silence_new(aumid: &str, cx: &mut App) {
    let rules = cx.try_global::<Settings>().map(|s| s.notif_rules.clone()).unwrap_or_default();
    let Some(life) = cx.try_global::<Life>() else { return };
    if life.stopped || life.last.as_ref().is_none_or(|(a, _)| *a != Action::Silence) {
        return;
    }
    if rule_for(&rules, aumid) == NotifRule::Windows {
        return;
    }
    if !cx.global_mut::<Life>().asked.insert(aumid.to_lowercase()) {
        return;
    }
    let _ = cx.global::<Life>().tx.send(Job::SilenceOne(aumid.to_string()));
}

/// The dock is ending (`host::shutdown`): everything goes back now, on this thread, and nothing is silenced again.
pub fn stop(cx: &mut App) {
    STOPPED.store(true, Ordering::SeqCst);
    if cx.has_global::<Life>() {
        cx.global_mut::<Life>().stopped = true;
    }
    banners::restore_armed();
}

#[cfg(test)]
mod tests {
    use super::*;
    // Named, so it wins over the glob: `gpui_kit::*` (through `super::*`) brings GPUI's own `test` attribute, which would take the
    // place of the built-in one (see the note in `cal_view.rs`).
    use std::prelude::v1::test;

    #[test]
    fn it_silences_only_with_the_bell_the_popups_and_the_permission() {
        assert_eq!(plan(true, true, Access::Granted), Action::Silence);
        assert_eq!(plan(false, true, Access::Granted), Action::Restore, "our bell off");
        assert_eq!(plan(true, false, Access::Granted), Action::Restore, "our pop-ups off");
        for a in [Access::Denied, Access::NotAsked, Access::Unavailable] {
            assert_eq!(plan(true, true, a), Action::Restore, "{a:?}: nothing could show the notification instead");
        }
    }

    #[test]
    fn one_odd_reading_of_the_access_is_held_two_or_a_denial_act() {
        // silenced, one "unavailable" or "not asked": held; the second in a row acts
        assert!(hold_back(Access::Unavailable, 1, true));
        assert!(hold_back(Access::NotAsked, 1, true));
        assert!(!hold_back(Access::Unavailable, 2, true));
        // an explicit denial restores at once, and granted is never held
        assert!(!hold_back(Access::Denied, 1, true));
        assert!(!hold_back(Access::Granted, 0, true));
        // not silenced: nothing to hold
        assert!(!hold_back(Access::Unavailable, 1, false));
    }

    #[test]
    fn only_programs_without_a_rule_are_adopted_as_bell_only() {
        let mut rules = BTreeMap::new();
        rules.insert("Has.Rule!A".to_string(), NotifRule::Show);
        let off = ["has.rule!a", "New!A", "", "Other!B"].map(String::from).to_vec();
        assert_eq!(to_adopt(&off, &rules), ["New!A", "Other!B"]);
        assert!(to_adopt(&[], &rules).is_empty());
    }

    #[test]
    fn the_exceptions_are_the_programs_whose_rule_is_windows() {
        let aumids = ["MSTeams_8wekyb3d8bbwe!MSTeams", "Contoso.App!App", "Other!X", "Kept!K"].map(String::from).to_vec();
        let mut rules = BTreeMap::new();
        rules.insert("Contoso.App!App".to_string(), NotifRule::Windows);
        rules.insert("MSTeams_8wekyb3d8bbwe!MSTeams".to_string(), NotifRule::Show);
        rules.insert("Kept!K".to_string(), NotifRule::Ignore);
        assert_eq!(exceptions(&aumids, &rules), ["Contoso.App!App"], "Teams was given a rule, so it is no longer the default exception");
        assert_eq!(released(&rules), ["Contoso.App!App"]);
        assert_eq!(exceptions(&["WhatsApp.X!App".to_string()], &BTreeMap::new()), ["WhatsApp.X!App"], "no rule: the default exceptions stay");
    }
}
