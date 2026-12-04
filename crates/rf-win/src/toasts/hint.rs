//! The bell's dot while the panel is closed: the number of notifications, kept fresh by ONE cheap signal.
//!
//! THE SIGNAL is a plain directory-change wait (`ReadDirectoryChangesW`, through `crate::watch`) on Windows' notification folder,
//! `%LOCALAPPDATA%\Microsoft\Windows\Notifications`, where the notification database lives. A change there is only a HINT that the
//! list may have changed: the worker then waits for the folder to settle ([`super::HINT_SETTLE`]), keeps at least
//! [`super::HINT_MIN_GAP`] between two reads (the rule is [`super::read_at`], kept by [`HintTimer`]), and counts the list once. Nothing polls: with no change in the folder the thread
//! sleeps in a channel and the only other wake-up is the panel closing. While the bell's panel is open the worker is paused ([`Dot::pause`]): the
//! panel reads the list itself every 2 s, and a second read of the same list for a hint would only be waste. That every new notification touches the folder is an
//! observation of the research and is not guaranteed by Windows; if the folder cannot be watched ([`Dot::hinted`] is false) the dot is only as
//! fresh as the last time the panel was open, and the panel says what it saw when it closes ([`Dot::set`]).
//!
//! THE FAST PATH (`dock_own_popups`): the same worker, the same signal, but with [`Dot::full`] on it reads the WHOLE list instead of
//! counting it, paced by [`Pacing::FAST`] (settle 150 ms, at most one read per 250 ms, and a read every 2 s when the folder says nothing:
//! on some Windows a new notification never touches it) and hands the app a [`FullRead`]. The folder's signal is not enough for a
//! person waiting: measured on the notebook (04/12/2026), `wpndatabase.db-wal` grows 2 to 4 ms after a toast is shown, but Windows keeps
//! it open and the folder reports nothing until someone else opens the file, so every pop-up waited for the 2 s read. So the fast path
//! also looks at that file every [`super::FAST_PROBE`] through a handle of its own ([`wal_stamp`]: open, size and time, close; no
//! read of the database) and takes a change as a hint. A [`FullRead`] holds only the
//! notifications that are new ([`super::fresh`]) plus the program of every notification of the list (for the count, which the app
//! filters by its rules). One worker rather than a sibling because the folder watch, the pause while the panel is open and the
//! channel already exist here, and two workers would watch the same folder and read the same list twice.
//!
//! Only a COUNT is kept (fast path off): the notifications read for it are dropped on the spot, with their texts.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use super::{Access, HintTimer, Pacing, SeenSet, Toast};
use crate::sysstatus::{Subscription, init_mta};
use crate::watch::DirWatch;

/// What the dot knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DotCount {
    pub access: Access,
    pub count: usize,
}

/// What the fast path hands the app after one read of the list.
#[derive(Debug)]
pub struct FullRead {
    pub access: Access,
    /// The program (AUMID) of every notification in the list, so the app can count them by its rules. No texts.
    pub apps: Vec<String>,
    /// The notifications that are new since the last read, in order of arrival. Their texts live only as long as the app keeps them.
    pub fresh: Vec<Toast>,
}

enum Msg {
    /// The fast path (full reads for the pop-up) switched on or off.
    Full(bool),
    /// The folder changed.
    Hint,
    /// The panel closed and saw this many: take it as the count (no read).
    Set(DotCount),
    /// The panel opened (true) or went away (false).
    Pause(bool),
    Quit,
}

/// The folder Windows keeps the notification database in.
pub fn notifications_dir() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join(r"Microsoft\Windows\Notifications"))
}

/// Size and last write of the database's write-ahead log, read through a handle of our own: the folder's entry for a file Windows
/// keeps open is not updated until another handle is opened and closed, so `std::fs::metadata` (which reads that entry) would not see
/// a new toast either. `None` when the file is not there or cannot be opened (the backstop read still runs).
fn wal_stamp(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    let f = std::fs::File::open(path).ok()?;
    let m = f.metadata().ok()?;
    Some((m.len(), m.modified().ok()))
}

/// The dot's worker. Dropping it ends the thread and the folder watch.
pub struct Dot {
    tx: Sender<Msg>,
    hinted: bool,
    _watch: Option<DirWatch>,
    _end: Subscription,
}

impl Dot {
    /// Whether the folder is being watched (else the count only changes when [`set`](Dot::set) says so).
    pub fn hinted(&self) -> bool {
        self.hinted
    }

    /// The panel opened (hint reads stop: it reads the list itself) or went away (one read, for what changed meanwhile).
    pub fn pause(&self, paused: bool) {
        let _ = self.tx.send(Msg::Pause(paused));
    }

    /// The panel closed: this is what it last saw.
    pub fn set(&self, c: DotCount) {
        let _ = self.tx.send(Msg::Set(c));
    }

    /// The fast path for the pop-ups on or off: on, every read lists the notifications in full and tells the new ones (`on_full` of
    /// [`start`]); off, only the count is read, with the slow pacing.
    pub fn full(&self, on: bool) {
        let _ = self.tx.send(Msg::Full(on));
    }
}

/// Starts the worker: one read now, then one per hint. `callback` runs on the worker's thread, only when the count differs from the
/// one told before. `on_full` runs for each read of the fast path (see [`Dot::full`]).
pub fn start(callback: impl Fn(DotCount) + Send + 'static, on_full: impl Fn(FullRead) + Send + 'static) -> Dot {
    let (tx, rx) = channel::<Msg>();
    let hint_tx = tx.clone();
    // (the debounce here is the folder watcher's own; the worker settles again on top of it)
    let watch = notifications_dir().filter(|d| d.is_dir()).and_then(|dir| {
        crate::watch::watch_dir(&dir, Duration::from_millis(300), move || {
            let _ = hint_tx.send(Msg::Hint);
        })
        .map_err(|e| log::debug!("notifications: the folder cannot be watched ({e}); the dot is as fresh as the last opening"))
        .ok()
    });
    let hinted = watch.is_some();
    let wal = notifications_dir().map(|d| d.join("wpndatabase.db-wal"));
    let spawned = std::thread::Builder::new().name("rf-toast-dot".into()).spawn(move || {
        init_mta();
        let mut last: Option<DotCount> = None;
        let mut last_read: Option<Instant> = None;
        let tell = |c: DotCount, last: &mut Option<DotCount>| {
            if *last != Some(c) {
                callback(c);
                *last = Some(c);
            }
        };
        let read = |last_read: &mut Option<Instant>| {
            *last_read = Some(Instant::now());
            super::listener::count_now().map(|(access, count)| DotCount { access, count })
        };
        if let Some(c) = read(&mut last_read) {
            tell(c, &mut last);
        }
        // (the timer only decides WHEN; every wait below is the time it asks for, so a second hint inside the wait cannot shorten it)
        let mut timer = HintTimer::default();
        let mut full = false;
        let mut seen = SeenSet::default();
        // (the first read after the fast path began, or after a pause that skipped changes, only fills `seen`)
        let mut first_read = true;
        // (the log's last stamp; the outer `None` until the first look, which only takes note)
        let mut stamp: Option<Option<(u64, Option<SystemTime>)>> = None;
        let mut paused = false;
        // (when the bell's panel last closed, seconds since 1970: the first read after it still announces what came after it)
        let mut since: Option<i64> = None;
        let mut next_probe = Instant::now();
        loop {
            let probing = full && !paused && wal.is_some();
            let wake = match (timer.due(last_read), probing.then_some(next_probe)) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let msg = match wake {
                None => match rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => break,
                },
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
            };
            match msg {
                Some(Msg::Quit) => break,
                Some(Msg::Set(c)) => tell(c, &mut last),
                Some(Msg::Hint) => {
                    log::trace!("notifications: the folder changed");
                    timer.hint(Instant::now());
                }
                Some(Msg::Pause(p)) => {
                    paused = p;
                    stamp = None;
                    timer.set_paused(p, Instant::now());
                    // (while the panel is open nothing is read: what arrives meanwhile is seen in the panel, not announced after; what
                    // arrives after it closed is, see `fresh_since`)
                    if p {
                        first_read = true;
                        since = None;
                    } else if first_read {
                        since = Some(super::now_unix());
                    }
                }
                Some(Msg::Full(on)) if on != full => {
                    full = on;
                    seen = SeenSet::default();
                    first_read = true;
                    since = None;
                    // (the count told before may no longer be the one the app shows: tell the next one even when equal)
                    last = None;
                    timer.set_pacing(if on { Pacing::FAST } else { Pacing::SLOW });
                    stamp = None;
                    next_probe = Instant::now();
                    // (one read now: the first one of the fast path, or the count again)
                    timer.hint(Instant::now());
                }
                Some(Msg::Full(_)) => {}
                None => {
                    let now = Instant::now();
                    if probing && now >= next_probe {
                        next_probe = now + super::FAST_PROBE;
                        let s = wal.as_deref().and_then(wal_stamp);
                        if stamp.is_some_and(|old| old != s) {
                            log::trace!("notifications: the database's log changed");
                            timer.hint(now);
                        }
                        stamp = Some(s);
                    }
                    if !timer.due(last_read).is_some_and(|at| at <= now) {
                        continue;
                    }
                    timer.read_done();
                    if full {
                        last_read = Some(Instant::now());
                        if let Some(s) = super::listener::read_now() {
                            // (an unreadable list is empty, not gone: it must not empty `seen`, or the notifications still there would
                            // count as new, and pop up again, when the access comes back)
                            let fresh = if s.access.may_read() {
                                let f = super::fresh_since(&mut seen, &s.toasts, first_read, since, super::now_unix());
                                first_read = false;
                                since = None;
                                f
                            } else {
                                first_read = true;
                                since = None;
                                Vec::new()
                            };
                            log::debug!("notifications: full read, access {:?}, {} in the list, {} new", s.access, s.toasts.len(), fresh.len());
                            let apps = s.toasts.iter().map(|t| t.app_id.clone()).collect();
                            on_full(FullRead { access: s.access, apps, fresh });
                        }
                    } else if let Some(c) = read(&mut last_read) {
                        tell(c, &mut last);
                    }
                }
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("notifications: the dot's thread did not start: {e}");
    }
    let quit = tx.clone();
    Dot {
        tx,
        hinted,
        _watch: watch,
        _end: Subscription::new(move || {
            let _ = quit.send(Msg::Quit);
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::wal_stamp;
    use std::io::Write;

    /// The writer keeps the file open, as Windows does with the database's log: the stamp must still see each write.
    #[test]
    fn the_logs_stamp_changes_with_each_write_while_the_writer_keeps_it_open() {
        let dir = std::env::temp_dir().join(format!("rf-wal-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wpndatabase.db-wal");
        let mut w = std::fs::File::create(&path).unwrap();
        let before = wal_stamp(&path).expect("the file is there");
        w.write_all(b"a toast").unwrap();
        w.flush().unwrap();
        let after = wal_stamp(&path).expect("the file is there");
        assert_ne!(before, after);
        assert_eq!(after.0, 7);
        assert_eq!(wal_stamp(&dir.join("missing")), None);
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
