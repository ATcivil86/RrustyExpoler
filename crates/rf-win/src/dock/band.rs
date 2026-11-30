//! The screen band the dock keeps (the application desktop toolbar), as a state machine over a trait of the AppBar calls.
//!
//! WHY IT IS HERE. The band lives in EXPLORER: `ABM_NEW`, `ABM_QUERYPOS` and `ABM_SETPOS` are messages to Explorer's taskbar window,
//! and the work area that maximised windows stop at is computed there. Two things go wrong when Explorer goes away and comes back
//! (seen on the user's PC, 2026-11-12: the work area was 2560x1314 with the taskbar and our band, 2560x1392 after the restart, and
//! maximised windows went under the dock):
//!
//! 1. The new Explorer has forgotten every toolbar. It announces itself with the broadcast message `TaskbarCreated`; [`Band::announced`]
//!    is what the window procedure does with it, and the next [`Band::apply`] registers again even though the rectangle is the same.
//! 2. The new taskbar sets the work area again AFTER our registration went through, from its own rectangle alone. The band we were
//!    granted is the same rectangle as before, so the old code saw "nothing changed" and sent no `ABM_SETPOS`, and the work area stayed
//!    without our band for good. [`Band::apply`] therefore also looks at the work area it is given: when it does not leave the band
//!    free, `ABM_SETPOS` is sent again, at most [`MAX_REASSERT`] times in a row (something that keeps taking the band away on purpose,
//!    such as a taskbar that is being hidden, must not be fought for ever; a new announcement or a changed rectangle starts over).
//!
//! Registering can also fail right after the announcement (the taskbar window exists, its toolbar list may not yet): [`Applied::RegisterFailed`]
//! lets the caller try again a little later, [`MAX_REGISTER_TRIES`] times at most.
//!
//! Everything here is pure; the real calls are in `system.rs` behind [`AppBarCalls`], and the tests use a fake that models Explorer.

use super::layout::Rect;

/// How many times in a row `ABM_SETPOS` is sent again for a band that was granted unchanged but is not in the work area.
pub const MAX_REASSERT: u8 = 3;
/// How many times a failed registration is tried again after one announcement.
pub const MAX_REGISTER_TRIES: u8 = 5;

/// Explorer's taskbar window as it was when it took our registration: enough to tell a restart from a broadcast by someone else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayId {
    pub hwnd: isize,
    pub pid: u32,
    /// The owner's start time (FILETIME ticks).
    pub start: u64,
}

/// Whether a `TaskbarCreated` announcement means that Explorer's taskbar is a NEW one (so our registration is gone with the old).
///
/// The announcement does not say who sent it. Our own tray host broadcasts it when it starts and stops, and so can any program;
/// Explorer still holds our registration then. Answering such a broadcast with `ABM_REMOVE` and `ABM_NEW` is not harmless: every one of
/// those messages goes through the tray host's window when it is on (the first `Shell_TrayWnd` is ours), the work area loses the band
/// for the length of the round, and the band was lost for good in the user's trial of 2026-11-13 (the cause was not shown; the round
/// is not needed). So the registration is kept when Explorer's taskbar window is provably the same one: we hold a registration, and
/// the window (handle, owner, owner's start time) is the one that took it. Anything unknown counts as a restart: the old behaviour.
pub fn announcement_is_restart(registered: bool, at_registration: Option<TrayId>, now: Option<TrayId>) -> bool {
    match (registered, at_registration, now) {
        (true, Some(then), Some(now)) => then != now,
        _ => true,
    }
}

/// The four toolbar calls. The real implementation sends them to Explorer's taskbar window (they block until it answers).
pub trait AppBarCalls {
    /// `ABM_NEW`. False: Explorer did not take the registration.
    fn register(&mut self) -> bool;
    /// `ABM_QUERYPOS` for `edge` (the whole bottom edge of the monitor): the rectangle after the system took away what other toolbars hold.
    fn query(&mut self, edge: Rect) -> Option<Rect>;
    /// `ABM_SETPOS`.
    fn set_pos(&mut self, rc: Rect) -> Option<Rect>;
    /// `ABM_REMOVE`.
    fn remove(&mut self);
}

/// What one [`Band::apply`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Nothing to send (or nothing could be asked: no monitor).
    Unchanged,
    /// The band was set to this rectangle.
    Set(Rect),
    /// The band was given back.
    Released,
    /// Explorer refused registration or positioning.
    RegisterFailed,
}

/// Whether the work area leaves the band free: the band sits at the bottom edge, so the work area must end where it starts.
pub fn in_effect(band: Rect, work: Rect) -> bool {
    work.bottom <= band.top
}

#[derive(Debug, Default)]
pub struct Band {
    registered: bool,
    granted: Option<Rect>,
    requested: Option<Rect>,
    reasserts: u8,
    /// An announcement arrived and no registration has gone through since. The announcement does not say WHO sent it: Explorer
    /// after a restart (it holds nothing of ours), or any program - our own tray host broadcasts `TaskbarCreated` when it starts
    /// and stops - while Explorer still holds our registration. Both must end up with exactly one registration.
    announced: bool,
}

impl Band {
    pub fn new() -> Band {
        Band::default()
    }

    /// Whether Explorer holds our registration as far as we know.
    pub fn registered(&self) -> bool {
        self.registered
    }

    /// The band set last.
    pub fn granted(&self) -> Option<Rect> {
        self.granted
    }

    /// `TaskbarCreated` arrived: the registration and the grant are gone with the old taskbar. Forget them, so that the next
    /// [`Band::apply`] registers and sets again instead of finding "nothing changed".
    pub fn announced(&mut self) {
        self.registered = false;
        self.granted = None;
        self.requested = None;
        self.reasserts = 0;
        self.announced = true;
    }

    /// Brings the band in line with `want` (its thickness in device px; `None`: no band). `view`: the primary monitor's rectangle and
    /// its work area now (`None`: they could not be read; nothing is asked then, except giving the band back).
    pub fn apply(&mut self, api: &mut dyn AppBarCalls, want: Option<i32>, view: Option<(Rect, Rect)>, masked_top: Option<i32>) -> Applied {
        let Some(thickness) = want.filter(|height| *height > 0) else { return self.release(api) };
        let Some((monitor, work)) = view else { return Applied::Unchanged };
        let last_bottom = self.granted.filter(|band| monitor.covers(band)).map_or(work.bottom, |band| band.bottom);
        if masked_top.is_some_and(|top| last_bottom <= top && monitor.bottom.saturating_sub(thickness) >= top) {
            return self.release(api);
        }
        if !self.registered {
            if !api.register() {
                // After an announcement a refusal most likely means "this window is registered already": the broadcast was not from a
                // new Explorer (see `announced`). Give the old registration back and take a new one, so that the band is neither lost nor
                // doubled. Without an announcement nothing is held that is ours, and a refusal is a plain refusal.
                if !self.announced {
                    return Applied::RegisterFailed;
                }
                api.remove();
                if !api.register() {
                    return Applied::RegisterFailed;
                }
            }
            self.registered = true;
            self.announced = false;
            self.reasserts = 0;
        }
        let Some(available) = api.query(monitor).filter(|rect| valid_room(monitor, *rect)) else {
            self.release(api);
            return Applied::RegisterFailed;
        };
        let anchor = placement_bottom(monitor, available.bottom, masked_top);
        let top = anchor.saturating_sub(thickness).max(available.top.saturating_add(1));
        if top >= available.bottom {
            return self.release(api);
        }
        let request = Rect { top, ..available };
        if self.requested != Some(request) {
            self.reasserts = 0;
        } else if self.granted.is_some_and(|grant| in_effect(grant, work)) {
            self.reasserts = 0;
            return Applied::Unchanged;
        } else if self.reasserts >= MAX_REASSERT {
            return Applied::Unchanged;
        } else {
            self.reasserts += 1;
        }
        let Some(grant) = api.set_pos(request).filter(|rect| valid_room(monitor, *rect)) else {
            self.release(api);
            return Applied::RegisterFailed;
        };
        self.requested = Some(request);
        self.granted = Some(grant);
        Applied::Set(grant)
    }

    pub fn release(&mut self, api: &mut dyn AppBarCalls) -> Applied {
        if self.registered || self.announced {
            api.remove();
        }
        self.registered = false;
        self.announced = false;
        self.reasserts = 0;
        self.requested = None;
        if self.granted.take().is_some() { Applied::Released } else { Applied::Unchanged }
    }
}

fn valid_room(monitor: Rect, room: Rect) -> bool {
    room.right > room.left && room.bottom > room.top && monitor.covers(&room)
}

pub fn placement_bottom(monitor: Rect, granted_bottom: i32, masked_top: Option<i32>) -> i32 {
    if masked_top.is_some_and(|top| granted_bottom >= top && granted_bottom <= monitor.bottom) {
        monitor.bottom
    } else {
        granted_bottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect::new(0, 0, 2560, 1440);
    const TASKBAR: i32 = 48;
    const BAND: i32 = 78;

    /// Explorer, as far as the band is concerned: it holds a registration and the work area.
    struct Fake {
        native_strip: i32,
        adjust_px: i32,
        fail_query: bool,
        fail_set: bool,
        explorer_has_us: bool,
        accept_new: bool,
        work: Rect,
        calls: Vec<&'static str>,
        /// Whether `ABM_SETPOS` takes effect on the work area (false: something takes the band away again at once).
        honours: bool,
    }

    impl Fake {
        fn new() -> Fake {
            Fake { native_strip: TASKBAR, adjust_px: 0, fail_query: false, fail_set: false, explorer_has_us: false, accept_new: true, work: Rect::new(0, 0, 2560, 1440 - TASKBAR), calls: Vec::new(), honours: true }
        }
        /// Explorer restarted: it forgot our registration and set the work area from its taskbar alone.
        fn restart(&mut self) {
            self.explorer_has_us = false;
            self.work = Rect::new(0, 0, 2560, 1440 - TASKBAR);
        }
        fn count(&self, what: &str) -> usize {
            self.calls.iter().filter(|c| **c == what).count()
        }
    }

    impl AppBarCalls for Fake {
        fn register(&mut self) -> bool {
            self.calls.push("new");
            if self.explorer_has_us {
                return false; // (a window can be registered once)
            }
            if self.accept_new {
                self.explorer_has_us = true;
            }
            self.accept_new
        }
        fn query(&mut self, edge: Rect) -> Option<Rect> {
            self.calls.push("query");
            assert!(self.explorer_has_us, "a query without a registration");
            (!self.fail_query).then_some(Rect { bottom: edge.bottom - self.native_strip, ..edge })
        }
        fn set_pos(&mut self, rc: Rect) -> Option<Rect> {
            self.calls.push("setpos");
            assert!(self.explorer_has_us, "a setpos without a registration");
            if self.fail_set { return None }
            let rc = Rect { top: rc.top - self.adjust_px, bottom: rc.bottom - self.adjust_px, ..rc };
            if self.honours {
                self.work.bottom = rc.top;
            }
            Some(rc)
        }
        fn remove(&mut self) {
            self.calls.push("remove");
            self.explorer_has_us = false;
            self.work = Rect::new(0, 0, 2560, 1440 - TASKBAR);
        }
    }

    /// One apply with the work area as it is now.
    fn go(b: &mut Band, f: &mut Fake, want: Option<i32>) -> Applied {
        let view = Some((MON, f.work));
        b.apply(f, want, view, None)
    }

    #[test]
    fn masked_taskbars_share_the_measured_bands_and_do_not_accumulate_on_callbacks() {
        for (monitor, native_bottom, height, expected) in [
            (Rect::new(0, 0, 3200, 2000), 1904, 160, Rect::new(0, 1840, 3200, 1904)),
            (Rect::new(-1920, 446, 0, 1526), 1466, 100, Rect::new(-1920, 1426, 0, 1466)),
        ] {
            let mut band = Band::new();
            let mut explorer = Fake::new();
            explorer.native_strip = monitor.bottom - native_bottom;
            let native = Rect { bottom: native_bottom, ..monitor };
            assert_eq!(band.apply(&mut explorer, Some(height), Some((monitor, native)), Some(native_bottom)), Applied::Set(expected));
            let work = Rect { bottom: expected.top, ..native };
            assert_eq!(band.apply(&mut explorer, Some(height), Some((monitor, work)), Some(native_bottom)), Applied::Unchanged);
            assert_eq!(placement_bottom(monitor, expected.bottom, Some(native_bottom)), monitor.bottom);
            assert_eq!(band.apply(&mut explorer, Some(24), Some((monitor, work)), Some(native_bottom)), Applied::Released);
            explorer.calls.clear();
            assert_eq!(band.apply(&mut explorer, Some(24), Some((monitor, native)), Some(native_bottom)), Applied::Unchanged);
            assert!(explorer.calls.is_empty());
        }
    }

    #[test]
    fn foreign_bottom_toolbar_gets_its_own_space_below_the_dock() {
        let mut explorer = Fake::new();
        explorer.native_strip = 124;
        let work = Rect { left: 40, bottom: MON.bottom - 124, ..MON };
        let top = MON.bottom - TASKBAR;
        let mut band = Band::new();
        let Applied::Set(grant) = band.apply(&mut explorer, Some(78), Some((MON, work)), Some(top)) else { panic!("no grant") };
        assert_eq!(grant.height(), 78);
        assert_eq!(placement_bottom(MON, grant.bottom, Some(top)), work.bottom);
    }

    #[test]
    fn a_thin_floating_dock_leaves_a_foreign_bottom_strip_alone() {
        let (mut band, mut explorer) = (Band::new(), Fake::new());
        let native_top = MON.bottom - TASKBAR;
        let work = Rect { bottom: native_top - 44, ..MON };
        assert_eq!(band.apply(&mut explorer, Some(30), Some((MON, work)), Some(native_top)), Applied::Unchanged);
        assert!(explorer.calls.is_empty());
        assert_eq!(placement_bottom(MON, work.bottom, Some(native_top)), work.bottom);
    }

    #[test]
    fn failed_requests_discard_the_old_grant_and_unregister_before_retry() {
        for fail_query in [false, true] {
            let (mut band, mut explorer) = (Band::new(), Fake::new());
            go(&mut band, &mut explorer, Some(BAND));
            explorer.fail_query = fail_query;
            explorer.fail_set = !fail_query;
            assert_eq!(go(&mut band, &mut explorer, Some(BAND + 5)), Applied::RegisterFailed);
            assert!(!band.registered() && band.granted().is_none());
            assert_eq!(explorer.calls.last(), Some(&"remove"));
            explorer.fail_set = false;
            explorer.fail_query = false;
            assert!(matches!(go(&mut band, &mut explorer, Some(BAND + 5)), Applied::Set(_)));
        }
    }

    #[test]
    fn explorer_adjustments_are_retained_across_identical_requests() {
        let (mut band, mut explorer) = (Band::new(), Fake::new());
        explorer.adjust_px = 5;
        let Applied::Set(grant) = go(&mut band, &mut explorer, Some(BAND)) else { panic!("no grant") };
        assert_eq!(grant.bottom, MON.bottom - TASKBAR - 5);
        assert_eq!(band.granted(), Some(grant));
        assert_eq!(go(&mut band, &mut explorer, Some(BAND)), Applied::Unchanged);
    }

    #[test]
    fn the_first_apply_registers_asks_and_sets() {
        let (mut b, mut f) = (Band::new(), Fake::new());
        let r = go(&mut b, &mut f, Some(BAND));
        assert_eq!(r, Applied::Set(Rect::new(0, 1440 - TASKBAR - BAND, 2560, 1440 - TASKBAR)));
        assert_eq!(f.calls, ["new", "query", "setpos"]);
        assert_eq!(f.work.bottom, 1440 - TASKBAR - BAND, "the work area is 2560x1314 as in the trial's before-picture");
        assert!(b.registered());
    }

    #[test]
    fn a_second_apply_with_the_band_in_effect_sends_nothing() {
        let (mut b, mut f) = (Band::new(), Fake::new());
        go(&mut b, &mut f, Some(BAND));
        f.calls.clear();
        assert_eq!(go(&mut b, &mut f, Some(BAND)), Applied::Unchanged);
        assert_eq!(f.calls, ["query"], "one question, no new SETPOS (it would only cause another notification)");
    }

    #[test]
    fn a_taskbar_announcement_makes_it_register_and_set_again_once() {
        let (mut b, mut f) = (Band::new(), Fake::new());
        go(&mut b, &mut f, Some(BAND));
        // the trial: Explorer went away and came back
        f.restart();
        f.calls.clear();
        b.announced();
        assert_eq!(b.granted(), None);
        let r = go(&mut b, &mut f, Some(BAND));
        assert!(matches!(r, Applied::Set(_)));
        assert_eq!(f.calls, ["new", "query", "setpos"], "one registration and one SETPOS per announcement");
        assert_eq!(f.work.bottom, 1440 - TASKBAR - BAND, "back to 2560x1314");
    }

    #[test]
    fn an_announcement_that_is_not_an_explorer_restart_keeps_exactly_one_registration() {
        // our own tray host (or any program) broadcasts TaskbarCreated while Explorer still holds our registration: ABM_NEW is refused
        // for a window that is registered, so the old registration is given back first and taken anew
        let (mut b, mut f) = (Band::new(), Fake::new());
        go(&mut b, &mut f, Some(BAND));
        f.calls.clear();
        b.announced();
        let r = go(&mut b, &mut f, Some(BAND));
        assert!(matches!(r, Applied::Set(_)), "{r:?}: the band is not left forgotten");
        assert_eq!(f.calls, ["new", "remove", "new", "query", "setpos"]);
        assert!(f.explorer_has_us && b.registered());
        assert_eq!(f.work.bottom, 1440 - TASKBAR - BAND, "the work area keeps the band");
        // and it was one announcement: the next apply is quiet
        f.calls.clear();
        assert_eq!(go(&mut b, &mut f, Some(BAND)), Applied::Unchanged);
        assert_eq!(f.calls, ["query"]);
    }

    #[test]
    fn a_refusal_without_an_announcement_does_not_remove_anything() {
        let (mut b, mut f) = (Band::new(), Fake::new());
        f.accept_new = false;
        assert_eq!(go(&mut b, &mut f, Some(BAND)), Applied::RegisterFailed);
        assert_eq!(go(&mut b, &mut f, Some(BAND)), Applied::RegisterFailed);
        assert_eq!(f.calls, ["new", "new"], "no ABM_REMOVE for a registration that was never ours");
    }

    #[test]
    fn a_work_area_that_lost_the_band_after_our_registration_is_set_again() {
        // the cause of "never asked again": the new taskbar set the work area after we had registered; the grant is the same rectangle
        let (mut b, mut f) = (Band::new(), Fake::new());
        go(&mut b, &mut f, Some(BAND));
        f.work = Rect::new(0, 0, 2560, 1440 - TASKBAR); // 2560x1392: only the taskbar
        f.calls.clear();
        let r = go(&mut b, &mut f, Some(BAND));
        assert!(matches!(r, Applied::Set(_)));
        assert_eq!(f.calls, ["query", "setpos"], "no new registration (we still have one), but the position is sent again");
        assert_eq!(f.work.bottom, 1440 - TASKBAR - BAND);
        assert_eq!(go(&mut b, &mut f, Some(BAND)), Applied::Unchanged, "and then it is left alone");
    }

    #[test]
    fn something_that_keeps_taking_the_band_away_is_not_fought_for_ever() {
        let (mut b, mut f) = (Band::new(), Fake::new());
        f.honours = false;
        assert!(matches!(go(&mut b, &mut f, Some(BAND)), Applied::Set(_)));
        for _ in 0..MAX_REASSERT {
            assert!(matches!(go(&mut b, &mut f, Some(BAND)), Applied::Set(_)));
        }
        let before = f.count("setpos");
        assert_eq!(go(&mut b, &mut f, Some(BAND)), Applied::Unchanged);
        assert_eq!(go(&mut b, &mut f, Some(BAND)), Applied::Unchanged);
        assert_eq!(f.count("setpos"), before, "no more after the limit");
        // a new announcement starts over
        b.announced();
        f.restart();
        f.honours = true;
        assert!(matches!(go(&mut b, &mut f, Some(BAND)), Applied::Set(_)));
        assert_eq!(f.work.bottom, 1440 - TASKBAR - BAND);
    }

    #[test]
    fn a_refused_registration_is_reported_and_tried_again_on_the_next_apply() {
        let (mut b, mut f) = (Band::new(), Fake::new());
        f.accept_new = false;
        assert_eq!(go(&mut b, &mut f, Some(BAND)), Applied::RegisterFailed);
        assert_eq!(f.calls, ["new"], "nothing is asked of a toolbar that is not registered");
        assert!(!b.registered());
        f.accept_new = true;
        assert!(matches!(go(&mut b, &mut f, Some(BAND)), Applied::Set(_)));
    }

    #[test]
    fn a_changed_thickness_or_edge_is_set_without_a_new_registration() {
        let (mut b, mut f) = (Band::new(), Fake::new());
        go(&mut b, &mut f, Some(BAND));
        f.calls.clear();
        assert!(matches!(go(&mut b, &mut f, Some(BAND + 10)), Applied::Set(r) if r.height() == BAND + 10));
        assert_eq!(f.calls, ["query", "setpos"]);
    }

    #[test]
    fn giving_the_band_back_removes_the_registration_once() {
        let (mut b, mut f) = (Band::new(), Fake::new());
        assert_eq!(b.apply(&mut f, None, None, None), Applied::Unchanged, "nothing to give back");
        assert!(f.calls.is_empty());
        go(&mut b, &mut f, Some(BAND));
        f.calls.clear();
        assert_eq!(b.apply(&mut f, None, None, None), Applied::Released);
        assert_eq!(f.calls, ["remove"]);
        assert_eq!(b.apply(&mut f, None, None, None), Applied::Unchanged);
        assert_eq!(f.calls, ["remove"]);
        assert_eq!(f.work.bottom, 1440 - TASKBAR);
    }

    #[test]
    fn without_a_readable_monitor_nothing_is_asked() {
        let (mut b, mut f) = (Band::new(), Fake::new());
        assert_eq!(b.apply(&mut f, Some(BAND), None, None), Applied::Unchanged);
        assert!(f.calls.is_empty());
    }

    #[test]
    fn a_taskbar_announcement_from_another_program_is_not_a_restart_when_explorers_taskbar_is_the_same_one() {
        let tray = TrayId { hwnd: 0x1001, pid: 8800, start: 7 };
        // our own tray host broadcast it: Explorer's window is the one that took the registration
        assert!(!announcement_is_restart(true, Some(tray), Some(tray)));
        // a new Explorer: another process (and another window)
        assert!(announcement_is_restart(true, Some(tray), Some(TrayId { hwnd: 0x2002, pid: 9900, start: 99 })));
        // the same handle number, another process start (ids and handles are reused)
        assert!(announcement_is_restart(true, Some(tray), Some(TrayId { start: 8, ..tray })));
        assert!(announcement_is_restart(true, Some(tray), Some(TrayId { pid: 8801, ..tray })));
        // nothing proves it is the same: the old behaviour
        assert!(announcement_is_restart(true, None, Some(tray)));
        assert!(announcement_is_restart(true, Some(tray), None));
        // no registration held (suppressed while the dock owns the edge, or refused): the next apply decides
        assert!(announcement_is_restart(false, Some(tray), Some(tray)));
    }

    #[test]
    fn the_band_counts_as_in_effect_only_when_the_work_area_ends_above_it() {
        let band = Rect::new(0, 1300, 2560, 1392);
        assert!(in_effect(band, Rect::new(0, 0, 2560, 1300)));
        assert!(in_effect(band, Rect::new(0, 0, 2560, 1200)));
        assert!(!in_effect(band, Rect::new(0, 0, 2560, 1392)));
    }
}
