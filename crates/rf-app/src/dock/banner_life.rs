//! When the dock switches Windows' pop-up banners off and when it puts them back (the registry work is `rf_win::toasts::banners`).
//!
//! The banners are silenced only while ALL of these hold ([`plan`]): the bell's panel is ours (`dock_own_notifications`), the pop-ups
//! are ours (`dock_own_popups`) and Windows let the dock read the notifications (`Access::Granted`; without it nothing could show the
//! notification instead). Any other state puts them back, so a notification is never invisible.
//!
//! WHEN IT RUNS (the dock's own process):
//! - at start, ALWAYS first: `recover_on_start` (a journal left by a crash is restored), then the plan of the moment;
//! - when the settings are read again (`sync`, from `host::apply_reloaded`) and when the access changes (`sync`, from
//!   `notif_state::apply`): the plan decides silence or restore; a rule that became "Windows" for a program that is silenced puts only
//!   that one back;
//! - when the dock ends ([`stop`], from `host::shutdown`: the `stop` message, the switch off, the islands closed) and, for the ends
//!   that do not pass through `shutdown`, `rf_win::toasts::banners::restore_armed` (session end in `rf_win::dock::system`, the panic
//!   hook and `exits::after_run`). A kill, a power cut or a crash in native code cannot restore: the next start does it.
//!
//! The registry is touched by ONE worker thread, in the order the jobs were sent (so a restore never overtakes the silence before
//! it); [`stop`] and the end of the session restore on the spot, under the same lock inside `banners`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};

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

fn worker(dir: PathBuf) -> Sender<Job> {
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
                    let n = banners::silence(&dir, &aumids, &exceptions(&aumids, &rules));
                    log::info!("banners: {n} of {} programs silenced", aumids.len());
                }
                Job::SilenceOne(a) => {
                    banners::silence(&dir, &[a], &[] as &[String]);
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
}

impl Global for Life {}

/// Set when the dock ends: jobs still queued for the worker that would silence something are dropped.
static STOPPED: AtomicBool = AtomicBool::new(false);

/// At the dock's start, before anything else reads notifications: restores what a crash left, arms the end-of-session restore and
/// applies the plan. Called once (`host::run`, after `notif_state::init`).
pub fn start(cx: &mut App) {
    let Some(dir) = crate::settings::app_dir() else { return };
    banners::arm(&dir);
    // synchronous on purpose: it is a file check and, only after a crash, a few registry writes; it must come before the first silence
    let n = banners::recover_on_start(&dir);
    if n > 0 {
        log::warn!("banners: {n} programs put back after the last run did not end cleanly");
    }
    cx.set_global(Life { tx: worker(dir), last: None, stopped: false });
    sync(cx);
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
    // (the rules only matter while silencing: a change of them while restored is nothing to do)
    let now = (action, if action == Action::Silence { rules.clone() } else { BTreeMap::new() });
    if life.last.as_ref() == Some(&now) || (life.last.is_none() && action == Action::Restore) {
        life.last.get_or_insert(now);
        return;
    }
    life.last = Some(now);
    let _ = life.tx.send(match action {
        Action::Silence => Job::Silence(rules),
        Action::Restore => Job::Restore,
    });
}

/// A program that was not there when the dock silenced appeared (task 3's reader): silence it when the feature is on and its rule is
/// not "Windows".
pub fn silence_new(aumid: &str, cx: &App) {
    let Some(life) = cx.try_global::<Life>() else { return };
    if life.stopped || life.last.as_ref().is_none_or(|(a, _)| *a != Action::Silence) {
        return;
    }
    let rules = cx.try_global::<Settings>().map(|s| s.notif_rules.clone()).unwrap_or_default();
    if rule_for(&rules, aumid) == NotifRule::Windows {
        return;
    }
    let _ = life.tx.send(Job::SilenceOne(aumid.to_string()));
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
