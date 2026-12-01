//! The clock the dock's motions are drawn on: the moment of the display's frame a view is drawing, not the moment its `render`
//! happens to run.
//!
//! WHY. Every motion of the dock is a pure function of time (`magnify::Presence` for the magnification and the thin dock,
//! `grow::Motion` for a panel growing out of its island, `panel::frame` for a panel's own easing): a view reads the clock in
//! `render` and draws the motion at that moment. GPUI draws its windows once the display's vertical blank has passed (its vsync
//! thread waits in `DwmFlush` and then invalidates every window), and the display shows each of those frames exactly one refresh
//! after the one before. But the UI thread paints the windows one after the other and runs what was queued between them (the
//! islands' regions and glass shapes, the timers), so a `render` starts a fraction of a millisecond after the blank in one frame and
//! several milliseconds after it in the next. Read from `Instant::now()` there, the motion advanced by the time between two paints,
//! not by one refresh: on a 144 Hz display (6.9 ms a refresh) a paint 0.5 ms after its blank followed by one 4 ms after the next is
//! a step of 10 ms, and the frame after it a step of 3 ms, each shown 6.9 ms apart. The motion runs ahead and falls behind from one
//! frame to the next: it is not slow, it is uneven, and the faster the display the larger that share of a refresh. Every window of
//! the dock read its own moment too, so the left island and the panel's island were not quite at the moment of the middle island or
//! of the panel drawn for the same refresh.
//!
//! WHAT IT DOES. [`now`] is the vertical blank the frame being drawn belongs to, on the compositor's own grid
//! (`DwmGetCompositionTimingInfo`: its last blank and its refresh period, read twice a second and carried forward in between). Every
//! frame of a motion is then exactly one refresh further than the one before, however late in the refresh its window was painted,
//! and every window drawn for one refresh reads the same moment. A frame that missed a refresh reads two refreshes on, as it is shown
//! two refreshes on: the motion keeps its time and never slows down (nothing here counts frames). The clock never goes back. With no
//! timing from the compositor (a remote session, a broken report) it is `Instant::now()`, as before.
//!
//! ONE GRID FOR ALL MONITORS. The compositor's timing (asked with no window) is the desktop's one clock, which follows the primary
//! display. A dock on a second monitor with another refresh rate (a 60 Hz one beside a 144 Hz primary) is drawn at its own display's
//! pace, so there the frames are not one step of the grid apart each: a frame there reads a blank of the primary's grid, a whole number
//! of its refreshes after the last one. The motion's time is still right (and never goes back), and its paints no longer wander; only
//! "exactly one refresh per frame" is the primary's promise, not the second monitor's.
//!
//! A TIMER THAT ENDS A MOTION (a window hidden after its fade) waits [`until_shown`], not the motion's length on the wall clock: this
//! clock runs up to three quarters of a refresh behind the wall clock, and a frame is on the screen one refresh after it is drawn. A
//! motion stamped with `Instant::now()` and timed by the wall clock (as the panels' 120 ms easing was) read 0 ms for its first frames
//! and, at 24 or 30 Hz, had its window hidden before its last frame was shown. Every start of a motion is stamped with [`now`].
//!
//! What it does not do: the motions count whole milliseconds, so a refresh of 6.9 ms is still a step of 6 or of 7 of them. That is
//! a millisecond at most and always the same pattern, where the paint's moment was several and at random.
//!
//! A SWITCH, off by default ([`set_on`], the Dock's setting): while it is off, [`now`] is `Instant::now()` and [`until_shown`] the
//! wall clock's wait, as before this clock.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How far before a blank a paint still counts as that blank's frame, a share of the refresh (a quarter): the blank is the compositor's
/// measurement, and a paint that starts a hair before it must not be counted to the refresh before, which would make a step of two.
const EARLY_SHARE: i64 = 4;
/// How often the compositor's grid is read again, ms. In between it is carried forward: the display's clock and the performance
/// counter part by far less than a millisecond in that time.
const READ_EVERY_MS: i64 = 500;
/// The shortest and the longest refresh believed (500 Hz and 20 Hz): a report outside is a broken one and gives no grid.
const FASTEST_HZ: i64 = 500;
const SLOWEST_HZ: i64 = 20;

/// The compositor's grid, in ticks of one steady clock (the performance counter's): one vertical blank and the refresh period.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    pub blank: i64,
    pub period: i64,
}

impl Grid {
    /// The blank whose frame a paint at `now` belongs to: the last one, or the next one when `now` is less than a quarter of a refresh
    /// before it. Any `now`, before or after `blank` (the grid is carried forward and back).
    pub fn frame_of(&self, now: i64) -> i64 {
        let k = (now - self.blank + self.period / EARLY_SHARE).div_euclid(self.period);
        self.blank + k * self.period
    }
}

/// A refresh period as reported (ticks), if it is one a display has: `None` for nothing, for an impossibly short one (a report of 29
/// microseconds has been seen elsewhere) and for an impossibly long one. `freq`: ticks per second.
pub fn plausible_period(period: i64, freq: i64) -> Option<i64> {
    (freq > 0 && period >= freq / FASTEST_HZ && period <= freq / SLOWEST_HZ && period > 0).then_some(period)
}

/// The clock's state: the grid as last read, when that was, and the last moment given (it never goes back). Pure: the time and the
/// grid are arguments.
#[derive(Clone, Copy, Debug)]
pub struct FrameClock {
    grid: Option<Grid>,
    read_at: Option<i64>,
    last: i64,
}

impl FrameClock {
    pub const fn new() -> FrameClock {
        FrameClock { grid: None, read_at: None, last: i64::MIN }
    }

    /// Whether the grid is to be read again at `now` (`every`: ticks).
    pub fn due(&self, now: i64, every: i64) -> bool {
        self.read_at.is_none_or(|t| now - t >= every)
    }

    /// A new reading of the grid at `now` (`None`: the compositor gave none, the clock is the plain one until the next reading).
    pub fn set_grid(&mut self, grid: Option<Grid>, now: i64) {
        self.grid = grid.filter(|g| g.period > 0);
        self.read_at = Some(now);
    }

    /// The moment of the frame being drawn at `now`: its blank when there is a grid, `now` when there is none, and never before a
    /// moment given already (a reading whose phase moved a little, a grid that went away).
    pub fn at(&mut self, now: i64) -> i64 {
        let t = self.grid.map_or(now, |g| g.frame_of(now)).max(self.last);
        self.last = t;
        t
    }
}

static CLOCK: Mutex<FrameClock> = Mutex::new(FrameClock::new());
static ON: AtomicBool = AtomicBool::new(false);

/// Whether the dock's motions are drawn on the display's frames (the Dock's setting): off, [`now`] is the wall clock.
pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// The performance counter and its ticks per second.
fn counter() -> Option<(i64, i64)> {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    static FREQ: OnceLock<i64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 0;
        unsafe { QueryPerformanceFrequency(&mut f) }.map_or(0, |_| f)
    });
    let mut q = 0;
    unsafe { QueryPerformanceCounter(&mut q) }.ok()?;
    (freq > 0).then_some((q, freq))
}

/// The compositor's grid now: its last blank and its refresh period (from the period it reports, or from its refresh rate when the
/// period is not one a display has).
fn read_grid(freq: i64) -> Option<Grid> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
    let mut info = DWM_TIMING_INFO { cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    // (the window must be none since Windows 8.1: the timing is the compositor's, not a window's)
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.ok()?;
    let (num, den) = (i64::from(info.rateRefresh.uiNumerator), i64::from(info.rateRefresh.uiDenominator));
    let period = plausible_period(i64::try_from(info.qpcRefreshPeriod).ok()?, freq).or_else(|| (num > 0).then(|| freq * den / num).and_then(|p| plausible_period(p, freq)))?;
    Some(Grid { blank: i64::try_from(info.qpcVBlank).ok()?, period })
}

/// The moment of the display's frame being drawn now (see the module's notes). Cheap: a read of the performance counter, and twice a
/// second one of the compositor's timing. Any thread.
pub fn now() -> Instant {
    if !ON.load(Ordering::Relaxed) {
        return Instant::now();
    }
    // The counter's ticks are turned into an `Instant` from ONE pair of readings taken together, not from an `Instant::now()` read
    // beside every call: the two reads of a call are never quite at the same moment, and one frame's blank came back a few hundred
    // nanoseconds earlier on the second call than on the first (the test below saw the clock go back).
    static ORIGIN: OnceLock<Option<(Instant, i64)>> = OnceLock::new();
    let Some((origin, q0)) = *ORIGIN.get_or_init(|| counter().map(|(q, _)| (Instant::now(), q))) else { return Instant::now() };
    let Some((q, freq)) = counter() else { return Instant::now() };
    // (the compositor is asked outside the lock: a render on the UI thread must not wait for a call another thread is making; two
    // threads that both find the reading due both make it, and the later one stays)
    let due = CLOCK.lock().unwrap_or_else(|p| p.into_inner()).due(q, freq * READ_EVERY_MS / 1000);
    let fresh = due.then(|| read_grid(freq));
    let t = {
        let mut c = CLOCK.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(grid) = fresh {
            c.set_grid(grid, q);
        }
        c.at(q)
    };
    let d = Duration::from_nanos(u64::try_from(u128::from((t - q0).unsigned_abs()) * 1_000_000_000 / freq as u128).unwrap_or(u64::MAX));
    if t >= q0 { origin + d } else { origin.checked_sub(d).unwrap_or(origin) }
}

/// The refresh the clock steps by: the compositor's, or 60 Hz while there is no grid.
fn refresh() -> Duration {
    let period = CLOCK.lock().unwrap_or_else(|p| p.into_inner()).grid.map(|g| g.period);
    match (period, counter()) {
        (Some(p), Some((_, freq))) => Duration::from_nanos(u64::try_from(i128::from(p) * 1_000_000_000 / i128::from(freq)).unwrap_or(0)),
        _ => Duration::from_micros(16_667),
    }
}

/// How long a wait that is `left` from now on the wall clock to a moment of this clock must be for the frame drawn for that moment
/// to be on the screen (`refresh`: the clock's step): the first blank at or after that moment, whose frame is the first to read it, is
/// less than a refresh after it, and that frame is shown a refresh after its blank. Two refreshes on top.
pub fn shown_after(left: Duration, refresh: Duration) -> Duration {
    left + 2 * refresh
}

/// How long from now (a timer's wait on the wall clock) until the frame drawn for the moment `at` of this clock is on the screen: what
/// a timer that ends a motion stamped on this clock waits (see the module's notes).
pub fn until_shown(at: Instant) -> Duration {
    let left = at.saturating_duration_since(Instant::now());
    if !ON.load(Ordering::Relaxed) {
        return left;
    }
    shown_after(left, refresh())
}

/// Whole milliseconds from `t0` to the frame being drawn now ([`now`]), 0 for a `t0` after it: what the dock's motions are given as
/// their time.
pub fn ms_since(t0: Instant) -> u64 {
    now().saturating_duration_since(t0).as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::grow::{Motion, OPEN_MS};
    use super::super::magnify::{FADE_MS, Presence};

    /// The performance counter of most machines: 10 MHz.
    const FREQ: i64 = 10_000_000;
    /// 144 Hz in its ticks.
    const P144: i64 = FREQ / 144;
    /// Where each paint starts after its blank, ticks: as the UI thread gets to it, from a tenth of a millisecond to 5 ms.
    const LATE: [i64; 10] = [1_000, 41_000, 5_000, 26_000, 50_000, 1_500, 33_000, 9_000, 49_000, 2_000];

    fn ms(ticks: i64) -> u64 {
        u64::try_from(ticks * 1000 / FREQ).unwrap()
    }

    fn grid() -> Grid {
        Grid { blank: 123_456_789, period: P144 }
    }

    /// The paint moments of `LATE` after the blanks of `grid` (frame 1 on).
    fn paints(g: Grid) -> Vec<i64> {
        LATE.iter().enumerate().map(|(k, late)| g.blank + (k as i64 + 1) * g.period + late).collect()
    }

    /// THE CAUSE AND THE CURE. Paints that start anywhere in their refresh read their blank: one refresh apart, exactly, every frame. Read
    /// at the paint itself (as the dock did) the time between two frames shown one refresh apart wanders between 2 and 11 ms.
    #[test]
    fn paints_at_wandering_moments_read_their_blanks_one_refresh_apart() {
        let g = grid();
        let mut c = FrameClock::new();
        c.set_grid(Some(g), 0);
        let read: Vec<i64> = paints(g).into_iter().map(|p| c.at(p)).collect();
        for w in read.windows(2) {
            assert_eq!(w[1] - w[0], P144);
        }
        let raw: Vec<u64> = paints(g).windows(2).map(|w| ms(w[1]) - ms(w[0])).collect();
        let (lo, hi) = (raw.iter().min().unwrap(), raw.iter().max().unwrap());
        assert!(hi - lo >= 7, "the paint's own moment steps by {lo} to {hi} ms for frames 6.9 ms apart");
        // (in whole milliseconds the blank is a step of 6 or 7, never more apart)
        let steps: Vec<u64> = read.windows(2).map(|w| ms(w[1] - g.blank) - ms(w[0] - g.blank)).collect();
        assert!(steps.iter().all(|s| *s == 6 || *s == 7), "{steps:?}");
    }

    #[test]
    fn a_paint_a_little_before_its_blank_is_that_blanks_frame() {
        let g = grid();
        let b = g.blank + 10 * P144;
        assert_eq!(g.frame_of(b), b);
        assert_eq!(g.frame_of(b - P144 / 8), b, "an eighth of a refresh early");
        assert_eq!(g.frame_of(b + P144 - P144 / 8), b + P144, "the next blank's own early paint");
        assert_eq!(g.frame_of(b - P144 / 2), b - P144, "half a refresh before: the refresh before");
    }

    /// A frame that missed a refresh is shown two refreshes on and reads two refreshes on: a motion keeps its time (nothing counts
    /// frames), and arrives when its time is up whether every refresh was drawn or not.
    #[test]
    fn a_missed_refresh_is_two_refreshes_and_the_motion_keeps_its_time() {
        let g = grid();
        let mut c = FrameClock::new();
        c.set_grid(Some(g), 0);
        let mut times = Vec::new();
        for k in [1i64, 2, 4, 5, 8] {
            times.push(c.at(g.blank + k * P144 + 3_000));
        }
        assert_eq!(times[2] - times[1], 2 * P144);
        assert_eq!(times[4] - times[3], 3 * P144);
        // a growth started at the first frame: where it is at each frame depends on the time alone, the frames skipped or not
        let mut m = Motion::closed();
        let t0 = ms(times[0] - g.blank);
        m.open(t0, true);
        for t in &times {
            let at = ms(t - g.blank);
            let s = m.s_at(at);
            assert!((s - ((at - t0) as f32 / OPEN_MS as f32).min(1.0)).abs() < 1e-6);
        }
        assert!(!m.settled(t0 + u64::from(OPEN_MS) - 1) && m.settled(t0 + u64::from(OPEN_MS)));
    }

    /// A grid read a second ago is carried forward to the blank; a new reading whose phase moved earlier never takes the clock back,
    /// nor does a reading that gives no grid.
    #[test]
    fn the_grid_is_carried_forward_and_the_clock_never_goes_back() {
        let g = grid();
        let mut c = FrameClock::new();
        c.set_grid(Some(g), g.blank);
        let far = g.blank + 144 * P144;
        assert_eq!(c.at(far + 20_000), far);
        assert!(!c.due(g.blank + FREQ / 4, FREQ / 2) && c.due(g.blank + FREQ / 2, FREQ / 2));
        let before = c.at(far + 30_000);
        c.set_grid(Some(Grid { blank: g.blank - P144 / 3, period: P144 }), far);
        assert!(c.at(far + 30_000) >= before);
        c.set_grid(None, far);
        assert!(c.at(far - 1_000) >= before, "no grid: the plain time, but not back");
        assert_eq!(c.at(far + 2 * P144), far + 2 * P144, "no grid: the plain time");
    }

    /// A panel's 120 ms fade at 24, 30, 60 and 144 Hz, started at any moment of a refresh and stamped on this clock: its last frame (the
    /// first to read 120 ms) is shown before the timer that hides its window ends. Timed on the wall clock (120 ms and the 20 the panels
    /// added) the window could go first on a slow display (always at some moment of a refresh at 24 Hz), before the fade was over.
    #[test]
    fn the_timer_that_ends_a_fade_waits_for_its_last_frame_to_be_shown() {
        for hz in [24i64, 30, 60, 144] {
            let g = Grid { blank: 1_000_000, period: FREQ / hz };
            let mut late_by_wall = false;
            for k in 0..20 {
                let wall = g.blank + 5 * g.period + k * g.period / 20;
                let mut c = FrameClock::new();
                c.set_grid(Some(g), 0);
                let end = c.at(wall) + 120 * FREQ / 1000;
                // the first frame that reads `end`: painted just after the first blank at or after it, shown a refresh later
                let first = end + (g.period - (end - g.blank).rem_euclid(g.period)) % g.period;
                assert!(first >= end && first < end + g.period, "{hz} Hz");
                let shown = first + g.period;
                let wait = shown_after(Duration::from_nanos(u64::try_from((end - wall).max(0) * 100).unwrap()), Duration::from_nanos(u64::try_from(g.period * 100).unwrap()));
                assert!(wall + i64::try_from(wait.as_nanos() / 100).unwrap() >= shown, "{hz} Hz, start {k}/20 of a refresh");
                late_by_wall |= wall + (120 + 20) * FREQ / 1000 < shown;
            }
            if hz == 24 || hz == 144 {
                assert_eq!(late_by_wall, hz == 24, "{hz} Hz: the wall clock's 140 ms");
            }
        }
    }

    /// This machine's own compositor (or the plain clock, where there is none): never back, never ahead of the wall clock by more than
    /// a quarter of a refresh, never behind it by more than the slowest refresh believed.
    #[test]
    fn the_real_clock_stays_by_the_wall_clock_and_never_goes_back() {
        set_on(true);
        let mut last = now();
        for _ in 0..100 {
            let wall = Instant::now();
            let t = now();
            assert!(t >= last);
            assert!(t <= wall + Duration::from_millis(15) && wall.saturating_duration_since(t) <= Duration::from_millis(55), "{:?}", wall.saturating_duration_since(t));
            last = t;
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    #[test]
    fn a_broken_report_gives_no_grid() {
        assert_eq!(plausible_period(P144, FREQ), Some(P144));
        assert_eq!(plausible_period(FREQ / 60, FREQ), Some(FREQ / 60));
        assert_eq!(plausible_period(FREQ / 240, FREQ), Some(FREQ / 240));
        assert_eq!(plausible_period(0, FREQ), None);
        assert_eq!(plausible_period(29, FREQ), None, "29 microseconds");
        assert_eq!(plausible_period(FREQ, FREQ), None, "a second");
        assert_eq!(plausible_period(P144, 0), None);
        let mut c = FrameClock::new();
        c.set_grid(Some(Grid { blank: 5, period: 0 }), 0);
        assert_eq!(c.at(777), 777);
    }

    /// The thin dock's growth (and the magnification's) is a spring: drawn on the frame clock it is fed one
    /// refresh per frame, and a pointer that leaves in mid growth turns it round without a jump in place or in speed: the frame after
    /// the turn still goes up a little (the speed it had), and no step differs from the one before it by as much as a whole step (a
    /// clock run backwards, as `grow::Motion` turns, would go from the step to minus the step: twice that).
    #[test]
    fn a_growth_turned_round_in_mid_motion_keeps_its_place_and_its_speed() {
        let g = grid();
        let mut c = FrameClock::new();
        c.set_grid(Some(g), 0);
        let mut p = Presence::new(FADE_MS);
        let times: Vec<u64> = paints(g).into_iter().chain(paints(Grid { blank: g.blank + 10 * P144, ..g })).map(|t| ms(c.at(t) - g.blank)).collect();
        p.enter(times[0]);
        let turn = 9;
        let mut values = Vec::new();
        for (k, t) in times.iter().enumerate() {
            if k == turn {
                p.leave(*t);
            }
            values.push(p.value(*t));
        }
        let steps: Vec<f32> = values.windows(2).map(|w| w[1] - w[0]).collect();
        let biggest = steps.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(biggest > 0.02 && biggest < 0.2, "{steps:?}");
        assert!(steps[turn - 1] > 0.0 && steps[turn] > 0.0, "still going up across the turn: {steps:?}");
        for w in steps.windows(2) {
            assert!((w[1] - w[0]).abs() < biggest, "no jerk: {steps:?}");
        }
        assert!(values[values.len() - 1] < values[turn], "and on its way back: {values:?}");
    }
}
