//! The pop-up banners Windows draws for other programs' notifications, switched off while the dock shows its own (and put back after).
//!
//! WHERE: `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\<AUMID>`, DWORD `ShowBanner`. Absent means Windows shows the
//! banner (the default), `0` hides it, `1` shows it. The notification still lands in Windows' list (and in the dock's bell); only the
//! pop-up is gone. It is the user's own hive (no admin rights), and Windows' own settings page writes the same value.
//!
//! THE JOURNAL (`banners.json`, in the dock's data folder, path given by the caller): one `{aumid, before}` per program the dock
//! silenced, `before` being `0`, `1` or absent (null). It is written BEFORE the registry is touched and by an atomic tmp + rename, so a
//! crash at any point leaves either nothing to restore or a journal that restores correctly. If the dock is killed, the next start
//! finds the journal and puts everything back first ([`recover_on_start`]). It never holds the text of a notification, only AUMIDs
//! and the old numbers (same privacy rule as `toasts/mod.rs`).
//!
//! NEVER LOSE THE ORIGINAL: silencing twice keeps the first `before` (the second time the value is already 0 and would be mistaken
//! for the user's choice). A value the user already had at 0 is not journaled and not touched: it is theirs.
//!
//! THE PURE PARTS, tested with an in-memory [`BannerStore`]: what is silenced, what is skipped (exceptions, already 0), what is
//! restored, a journal that cannot be read (logged, set aside as `.bad`, nothing restored that is not known) and the default exceptions
//! ([`is_default_exception`]). The registry is [`RegistryStore`]; errors there are logged with their code, never a panic.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The key whose subkeys are the programs (one per AUMID).
const SETTINGS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";
const VALUE: &str = "ShowBanner";
/// The journal's file name inside the dock's data folder.
pub const JOURNAL_FILE: &str = "banners.json";

/// The registry as the rules see it: so the decisions are tested without Windows' registry.
pub trait BannerStore {
    /// `ShowBanner` of this program: `None` when the value (or the program's key) is absent.
    fn get(&self, aumid: &str) -> Option<u32>;
    /// Writes `ShowBanner`. `true` when it is written (or when there is nothing to write to: the program's key is gone).
    fn set(&self, aumid: &str, value: u32) -> bool;
    /// Removes `ShowBanner` (back to Windows' default). `true` when it is gone (it was already absent counts).
    fn delete(&self, aumid: &str) -> bool;
    /// The AUMIDs that have a key.
    fn list(&self) -> Vec<String>;
}

/// The real registry (HKCU).
pub struct RegistryStore;

impl RegistryStore {
    fn open(aumid: &str, write: bool) -> windows_registry::Result<windows_registry::Key> {
        let path = format!(r"{SETTINGS_KEY}\{aumid}");
        let mut o = windows_registry::CURRENT_USER.options();
        o.read();
        if write {
            o.write();
        }
        o.open(path)
    }
}

fn not_found(e: &windows::core::Error) -> bool {
    e.code() == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult()
}

impl BannerStore for RegistryStore {
    fn get(&self, aumid: &str) -> Option<u32> {
        Self::open(aumid, false).ok()?.get_u32(VALUE).ok()
    }

    fn set(&self, aumid: &str, value: u32) -> bool {
        // opened without create: a program that was uninstalled meanwhile must not get a key made for it
        match Self::open(aumid, true) {
            Ok(k) => match k.set_u32(VALUE, value) {
                Ok(()) => true,
                Err(e) => {
                    log::warn!("banners: writing ShowBanner={value} for {aumid} failed: {:?}", e.code());
                    false
                }
            },
            Err(e) if not_found(&e) => true,
            Err(e) => {
                log::warn!("banners: opening the key of {aumid} failed: {:?}", e.code());
                false
            }
        }
    }

    fn delete(&self, aumid: &str) -> bool {
        match Self::open(aumid, true) {
            Ok(k) => match k.remove_value(VALUE) {
                Ok(()) => true,
                Err(e) if not_found(&e) => true,
                Err(e) => {
                    log::warn!("banners: removing ShowBanner of {aumid} failed: {:?}", e.code());
                    false
                }
            },
            Err(e) if not_found(&e) => true,
            Err(e) => {
                log::warn!("banners: opening the key of {aumid} failed: {:?}", e.code());
                false
            }
        }
    }

    fn list(&self) -> Vec<String> {
        let key = match windows_registry::CURRENT_USER.open(SETTINGS_KEY) {
            Ok(k) => k,
            Err(e) => {
                if !not_found(&e) {
                    log::warn!("banners: listing the programs failed: {:?}", e.code());
                }
                return Vec::new();
            }
        };
        let mut nodes = Vec::new();
        walk(&key, "", 0, &mut nodes);
        programs(&nodes)
    }
}

/// How deep [`walk`] goes under the settings key: the deepest AUMID seen has four parts
/// (`{1AC14E77-…}\WindowsPowerShell\v1.0\powershell.exe`).
const MAX_DEPTH: usize = 8;

/// One key under the settings key, as [`programs`] needs it.
#[derive(Debug)]
struct Node {
    path: String,
    has_values: bool,
    has_children: bool,
}

/// Every key under `key`, depth first. An AUMID with a backslash (a path-shaped one, of a program without its own identity) is not one
/// key but a chain of them, so the subkeys of the settings key are not the programs by themselves.
fn walk(key: &windows_registry::Key, prefix: &str, depth: usize, out: &mut Vec<Node>) {
    let children: Vec<String> = match key.keys() {
        Ok(it) => it.collect(),
        Err(e) => {
            log::warn!("banners: listing the programs failed: {:?}", e.code());
            Vec::new()
        }
    };
    if !prefix.is_empty() {
        let has_values = key.values().is_ok_and(|mut v| v.next().is_some());
        out.push(Node { path: prefix.to_string(), has_values, has_children: !children.is_empty() });
    }
    if depth >= MAX_DEPTH {
        return;
    }
    for name in children {
        if let Ok(child) = key.open(&name) {
            let path = if prefix.is_empty() { name } else { format!(r"{prefix}\{name}") };
            walk(&child, &path, depth + 1, out);
        }
    }
}

/// The programs among the keys: a key with values of its own (Windows writes at least one for each program it knows), or one with
/// nothing under it. A key with no values that only holds others is a step of a path-shaped AUMID, not a program. Pure.
fn programs(nodes: &[Node]) -> Vec<String> {
    nodes.iter().filter(|n| n.has_values || !n.has_children).map(|n| n.path.clone()).collect()
}

/// One program the dock silenced and what its `ShowBanner` was before (`None`: the value did not exist).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub aumid: String,
    #[serde(default)]
    pub before: Option<u32>,
}

/// What reading the journal found.
#[derive(Debug, PartialEq, Eq)]
enum Journal {
    Missing,
    Entries(Vec<Entry>),
    Corrupt,
}

fn read_journal(path: &Path) -> Journal {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Journal::Missing,
        Err(e) => {
            log::warn!("banners: the journal cannot be read: {e}");
            return Journal::Corrupt;
        }
    };
    match serde_json::from_slice::<Vec<Entry>>(&bytes) {
        Ok(v) => Journal::Entries(v),
        Err(e) => {
            log::warn!("banners: the journal is not valid ({e}); nothing is restored from it");
            Journal::Corrupt
        }
    }
}

/// Atomic: written next to the journal and renamed over it, so a crash never leaves half a file.
fn write_journal(path: &Path, entries: &[Entry]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(entries).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, path)
}

/// A journal that cannot be understood is set aside (not deleted: it is evidence) so it stops being found at every start.
fn quarantine(path: &Path) {
    let bad = path.with_extension("json.bad");
    if let Err(e) = std::fs::rename(path, &bad) {
        log::warn!("banners: setting the broken journal aside failed ({e}); removing it");
        let _ = std::fs::remove_file(path);
    }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// What one silencing did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// How many programs got `ShowBanner=0` now.
    pub written: usize,
    /// Programs whose `ShowBanner` was ALREADY 0 and that are not in the journal: the user had silenced them in Windows before the dock
    /// came. The dock did not touch them; the caller gives them the rule "bell only" so that they do not start popping up (the dock's
    /// pop-up is the default rule for a program without one).
    pub already_off: Vec<String>,
}

/// [`silence_report_with`] for callers that only want the count.
pub fn silence_with<S: BannerStore, A: AsRef<str>, E: AsRef<str>>(store: &S, journal: &Path, aumids: &[A], exceptions: &[E]) -> usize {
    silence_report_with(store, journal, aumids, exceptions).written
}

/// Silences every program in `aumids` that is not an exception and whose `ShowBanner` is not already 0. The old value goes to the journal
/// first (only when the program is not in it yet), then the registry gets 0.
pub fn silence_report_with<S: BannerStore, A: AsRef<str>, E: AsRef<str>>(store: &S, journal: &Path, aumids: &[A], exceptions: &[E]) -> Report {
    let mut entries = match read_journal(journal) {
        Journal::Entries(v) => v,
        Journal::Missing => Vec::new(),
        Journal::Corrupt => {
            // Not knowing what the journal held, a value of 0 found now could be the user's or ours from before: silencing on top of
            // that could make an original unrecoverable. Set it aside and silence nothing in this run.
            quarantine(journal);
            log::warn!("banners: the journal was broken and was set aside; nothing is silenced in this run");
            return Report::default();
        }
    };
    let mut already_off: Vec<String> = Vec::new();
    let mut todo: Vec<&str> = Vec::new();
    for a in aumids {
        let a = a.as_ref();
        if a.is_empty()
            || exceptions.iter().any(|e| same(e.as_ref(), a))
            || todo.iter().any(|t| same(t, a))
            || already_off.iter().any(|x| same(x, a))
        {
            continue;
        }
        let now = store.get(a);
        if now == Some(0) {
            // already silent: the user's own choice, or ours (and then it is in the journal already)
            if !entries.iter().any(|e| same(&e.aumid, a)) && !already_off.iter().any(|x| same(x, a)) {
                already_off.push(a.to_string());
            }
            continue;
        }
        if !entries.iter().any(|e| same(&e.aumid, a)) {
            entries.push(Entry { aumid: a.to_string(), before: now });
        }
        todo.push(a);
    }
    if todo.is_empty() {
        return Report { written: 0, already_off };
    }
    // journal first: if this fails nothing is silenced (an unrecorded change could never be undone)
    if let Err(e) = write_journal(journal, &entries) {
        log::warn!("banners: the journal cannot be written ({e}); nothing is silenced");
        return Report { written: 0, already_off };
    }
    Report { written: todo.into_iter().filter(|a| store.set(a, 0)).count(), already_off }
}

/// Puts one program back to what the journal says it was (`None`: the value is deleted). `true` when it is done.
fn put_back<S: BannerStore>(store: &S, e: &Entry) -> bool {
    match e.before {
        Some(v) => store.set(&e.aumid, v),
        None => store.delete(&e.aumid),
    }
}

/// What is left to restore goes back to the journal; with nothing left the journal is deleted.
fn save_remaining(journal: &Path, left: &[Entry]) {
    if left.is_empty() {
        if let Err(e) = std::fs::remove_file(journal) {
            log::warn!("banners: removing the journal failed: {e}");
        }
    } else if let Err(e) = write_journal(journal, left) {
        log::warn!("banners: rewriting the journal failed: {e}");
    }
}

/// Puts every program in the journal back to its old value and deletes the journal. What could not be put back stays in the journal
/// for the next try. Returns how many were restored.
pub fn restore_all_with<S: BannerStore>(store: &S, journal: &Path) -> usize {
    let entries = match read_journal(journal) {
        Journal::Missing => return 0,
        Journal::Corrupt => {
            quarantine(journal);
            return 0;
        }
        Journal::Entries(v) => v,
    };
    let mut left = Vec::new();
    let mut done = 0;
    for e in entries {
        if put_back(store, &e) {
            done += 1;
        } else {
            left.push(e);
        }
    }
    save_remaining(journal, &left);
    done
}

/// A crash left the journal behind: restore it. Without a journal nothing is touched. Returns how many were restored.
pub fn recover_on_start_with<S: BannerStore>(store: &S, journal: &Path) -> usize {
    if !journal.exists() {
        return 0;
    }
    log::info!("banners: a journal from a previous run exists; restoring");
    restore_all_with(store, journal)
}

/// Puts ONE program back (the user gave it the rule "Windows' pop-up" while it was silenced). Nothing happens when it is not in the
/// journal (an exception was never touched). Returns whether it was restored.
pub fn restore_one_with<S: BannerStore>(store: &S, journal: &Path, aumid: &str) -> bool {
    let mut entries = match read_journal(journal) {
        Journal::Missing => return false,
        Journal::Corrupt => {
            quarantine(journal);
            return false;
        }
        Journal::Entries(v) => v,
    };
    let Some(i) = entries.iter().position(|e| same(&e.aumid, aumid)) else { return false };
    if !put_back(store, &entries[i]) {
        return false;
    }
    entries.remove(i);
    save_remaining(journal, &entries);
    true
}

/// One thread at a time touches the journal and the registry (the dock's worker, the end of the session and the panic hook can meet).
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn locked() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Set by the final restore (under [`LOCK`]): a silencing that was waiting for the lock meanwhile must not run after it, or the
/// banners would be switched off again with nobody left to put them back.
static ENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn ended() -> bool {
    ENDED.load(std::sync::atomic::Ordering::SeqCst)
}

/// The dock's data folder, set once by the dock so that paths that cannot be given it (the end of the session, the panic hook) can
/// still put the banners back.
static ARMED: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Remembers the data folder for [`restore_armed`] and lets silencing work again (start of a run). Only the first call sets the folder.
pub fn arm(dir: &Path) {
    let _g = locked();
    let _ = ARMED.set(dir.to_path_buf());
    ENDED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// The final restore with the lock already held: marks the end first, so nothing is silenced after it.
fn restore_armed_locked() -> usize {
    ENDED.store(true, std::sync::atomic::Ordering::SeqCst);
    ARMED.get().map_or(0, |d| restore_all_with(&RegistryStore, &journal_path(d)))
}

/// The final restore on the folder given to [`arm`]; nothing when it was never armed. Short and synchronous (local registry): fit for
/// `WM_ENDSESSION`. After it, [`silence`] does nothing until the next [`arm`]. Safe to call again: without a journal it does nothing.
pub fn restore_armed() -> usize {
    let _g = locked();
    restore_armed_locked()
}

/// [`restore_armed`] for the panic hook: the panicking thread may be holding the lock (a panic inside the registry work), and waiting
/// for it here would hang the process. It gives up then; the journal stays and the next start restores it.
pub fn restore_armed_from_panic() -> usize {
    use std::sync::TryLockError;
    let _g = match LOCK.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => return 0,
    };
    restore_armed_locked()
}

/// [`silence_report_with`] on the real registry; `dir` is the dock's data folder (`%APPDATA%\renandock`). Nothing after the final restore.
pub fn silence<A: AsRef<str>, E: AsRef<str>>(dir: &Path, aumids: &[A], exceptions: &[E]) -> Report {
    let _g = locked();
    if ended() {
        return Report::default();
    }
    silence_report_with(&RegistryStore, &journal_path(dir), aumids, exceptions)
}

/// [`restore_all_with`] on the real registry.
pub fn restore_all(dir: &Path) -> usize {
    let _g = locked();
    restore_all_with(&RegistryStore, &journal_path(dir))
}

/// [`restore_one_with`] on the real registry.
pub fn restore_one(dir: &Path, aumid: &str) -> bool {
    let _g = locked();
    restore_one_with(&RegistryStore, &journal_path(dir), aumid)
}

/// [`recover_on_start_with`] on the real registry.
pub fn recover_on_start(dir: &Path) -> usize {
    let _g = locked();
    recover_on_start_with(&RegistryStore, &journal_path(dir))
}

pub fn journal_path(dir: &Path) -> PathBuf {
    dir.join(JOURNAL_FILE)
}

/// The AUMIDs Windows has a notification setting for.
pub fn list_aumids() -> Vec<String> {
    RegistryStore.list()
}

/// The programs whose own pop-up stays (spec, scenario 7): Teams, WhatsApp, Zoom, Discord, Phone Link (calls), the clock and alarms, and the dock itself (its Ferry
/// questions would vanish otherwise). Case does not matter; AUMIDs come in many shapes (`MSTeams_8wekyb3d8bbwe!MSTeams`, `5319275A.WhatsAppDesktop_…`).
pub fn is_default_exception(aumid: &str) -> bool {
    let a = aumid.to_ascii_lowercase();
    ["msteams", "microsoft.teams", "com.squirrel.teams", "whatsapp", "microsoft.windowsalarms", "renandock", "microsoft.yourphone", "zoom", "discord"].iter().any(|p| a.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn a_path_shaped_aumid_is_the_whole_chain_not_its_first_step() {
        let n = |path: &str, has_values, has_children| Node { path: path.into(), has_values, has_children };
        let ps = r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}";
        let nodes = [
            n("Windows.SystemToast.StartupApp", true, false),
            n(ps, false, true),
            n(&format!(r"{ps}\WindowsPowerShell"), false, true),
            n(&format!(r"{ps}\WindowsPowerShell\v1.0"), false, true),
            n(&format!(r"{ps}\WindowsPowerShell\v1.0\powershell.exe"), true, false),
            n("Empty.Program", false, false),
        ];
        assert_eq!(
            programs(&nodes),
            vec!["Windows.SystemToast.StartupApp".to_string(), format!(r"{ps}\WindowsPowerShell\v1.0\powershell.exe"), "Empty.Program".into()]
        );
    }

    #[derive(Default)]
    struct Fake(RefCell<BTreeMap<String, Option<u32>>>);

    impl Fake {
        fn with(items: &[(&str, Option<u32>)]) -> Self {
            Fake(RefCell::new(items.iter().map(|(a, v)| (a.to_string(), *v)).collect()))
        }
        fn value(&self, a: &str) -> Option<u32> {
            self.0.borrow().get(a).copied().flatten()
        }
    }

    impl BannerStore for Fake {
        fn get(&self, a: &str) -> Option<u32> {
            self.value(a)
        }
        fn set(&self, a: &str, v: u32) -> bool {
            self.0.borrow_mut().insert(a.to_string(), Some(v));
            true
        }
        fn delete(&self, a: &str) -> bool {
            self.0.borrow_mut().insert(a.to_string(), None);
            true
        }
        fn list(&self) -> Vec<String> {
            self.0.borrow().keys().cloned().collect()
        }
    }

    /// A folder of its own per test (the tests run in parallel), removed at the end.
    struct Dir(PathBuf);
    impl Dir {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let p = std::env::temp_dir().join(format!("rd-banners-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
        fn journal(&self) -> PathBuf {
            journal_path(&self.0)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const NONE: [&str; 0] = [];

    #[test]
    fn silencing_writes_zero_and_journals_the_old_value() {
        let d = Dir::new();
        let s = Fake::with(&[("A", Some(1)), ("B", None)]);
        assert_eq!(silence_with(&s, &d.journal(), &["A", "B"], &NONE), 2);
        assert_eq!((s.value("A"), s.value("B")), (Some(0), Some(0)));
        let Journal::Entries(e) = read_journal(&d.journal()) else { panic!("no journal") };
        assert_eq!(e, vec![Entry { aumid: "A".into(), before: Some(1) }, Entry { aumid: "B".into(), before: None }]);
    }

    #[test]
    fn silencing_twice_keeps_the_first_before_and_restoring_goes_back_to_the_original() {
        let d = Dir::new();
        let s = Fake::with(&[("A", Some(1)), ("B", None)]);
        silence_with(&s, &d.journal(), &["A", "B"], &NONE);
        assert_eq!(silence_with(&s, &d.journal(), &["A", "B"], &NONE), 0, "already 0: nothing to do");
        // a program that came back to 1 meanwhile and is silenced again keeps its journal entry as it was first recorded
        s.set("A", 1);
        silence_with(&s, &d.journal(), &["A"], &NONE);
        let Journal::Entries(e) = read_journal(&d.journal()) else { panic!("no journal") };
        assert_eq!(e.iter().filter(|x| x.aumid == "A").count(), 1);
        assert_eq!(restore_all_with(&s, &d.journal()), 2);
        assert_eq!((s.value("A"), s.value("B")), (Some(1), None));
        assert!(!d.journal().exists(), "the journal is deleted after restoring");
    }

    #[test]
    fn the_journal_keeps_the_original_even_when_the_second_silence_sees_zero() {
        let d = Dir::new();
        let s = Fake::with(&[("A", Some(1))]);
        silence_with(&s, &d.journal(), &["A"], &NONE);
        silence_with(&s, &d.journal(), &["A", "A"], &NONE);
        restore_all_with(&s, &d.journal());
        assert_eq!(s.value("A"), Some(1));
    }

    #[test]
    fn an_exception_is_never_touched_nor_journaled() {
        let d = Dir::new();
        let s = Fake::with(&[("Teams", Some(1)), ("X", Some(1))]);
        assert_eq!(silence_with(&s, &d.journal(), &["Teams", "X"], &["teams"]), 1, "case does not matter");
        assert_eq!(s.value("Teams"), Some(1));
        assert_eq!(s.value("X"), Some(0));
        let Journal::Entries(e) = read_journal(&d.journal()) else { panic!("no journal") };
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].aumid, "X");
    }

    #[test]
    fn a_banner_the_user_already_turned_off_is_left_alone() {
        let d = Dir::new();
        let s = Fake::with(&[("A", Some(0))]);
        assert_eq!(silence_with(&s, &d.journal(), &["A"], &NONE), 0);
        assert!(!d.journal().exists(), "nothing to undo, so no journal");
        restore_all_with(&s, &d.journal());
        assert_eq!(s.value("A"), Some(0));
    }

    #[test]
    fn restoring_an_absent_value_deletes_it() {
        let d = Dir::new();
        let s = Fake::with(&[("A", None)]);
        silence_with(&s, &d.journal(), &["A"], &NONE);
        assert_eq!(s.value("A"), Some(0));
        restore_all_with(&s, &d.journal());
        assert_eq!(s.0.borrow().get("A"), Some(&None), "delete was called, not set(0)");
    }

    #[test]
    fn recover_acts_only_with_a_journal() {
        let d = Dir::new();
        let s = Fake::with(&[("A", Some(0))]);
        assert_eq!(recover_on_start_with(&s, &d.journal()), 0);
        assert_eq!(s.value("A"), Some(0), "no journal: the 0 may be the user's");
        write_journal(&d.journal(), &[Entry { aumid: "A".into(), before: Some(1) }]).unwrap();
        assert_eq!(recover_on_start_with(&s, &d.journal()), 1);
        assert_eq!(s.value("A"), Some(1));
        assert!(!d.journal().exists());
    }

    #[test]
    fn a_broken_journal_restores_nothing_and_does_not_panic() {
        let d = Dir::new();
        let s = Fake::with(&[("A", Some(0))]);
        std::fs::write(d.journal(), b"{ not json").unwrap();
        assert_eq!(recover_on_start_with(&s, &d.journal()), 0);
        assert_eq!(s.value("A"), Some(0), "unknown values are not guessed");
        assert!(!d.journal().exists(), "set aside so it is not found at every start");
        assert!(d.0.join("banners.json.bad").exists());
        // and silencing does nothing in the run that found it broken (a 0 found then could be ours from before), then works
        std::fs::write(d.journal(), b"[1,2").unwrap();
        let s2 = Fake::with(&[("B", Some(1))]);
        assert_eq!(silence_with(&s2, &d.journal(), &["B"], &NONE), 0);
        assert_eq!(s2.value("B"), Some(1), "nothing was silenced");
        assert!(!d.journal().exists());
        assert_eq!(silence_with(&s2, &d.journal(), &["B"], &NONE), 1, "the next run has no broken journal");
    }

    #[test]
    fn programs_already_off_and_not_ours_are_reported_once() {
        let d = Dir::new();
        let s = Fake::with(&[("Mine", Some(0)), ("Ours", Some(1)), ("Teams", Some(0)), ("On", Some(1))]);
        let r = silence_report_with(&s, &d.journal(), &["Mine", "mine", "Ours", "Teams", "On"], &["teams"]);
        assert_eq!(r.written, 2);
        assert_eq!(r.already_off, ["Mine"], "Teams is an exception (skipped before the look); Ours was 1");
        // now Ours is 0 and in the journal: it is not reported as the user's
        let r2 = silence_report_with(&s, &d.journal(), &["Mine", "Ours", "On"], &NONE);
        assert_eq!(r2.already_off, ["Mine"]);
    }

    #[test]
    fn what_could_not_be_restored_stays_in_the_journal() {
        struct Stubborn(Fake);
        impl BannerStore for Stubborn {
            fn get(&self, a: &str) -> Option<u32> {
                self.0.get(a)
            }
            fn set(&self, a: &str, v: u32) -> bool {
                a != "B" && self.0.set(a, v)
            }
            fn delete(&self, a: &str) -> bool {
                self.0.delete(a)
            }
            fn list(&self) -> Vec<String> {
                self.0.list()
            }
        }
        let d = Dir::new();
        write_journal(&d.journal(), &[Entry { aumid: "A".into(), before: Some(1) }, Entry { aumid: "B".into(), before: Some(1) }]).unwrap();
        let s = Stubborn(Fake::with(&[("A", Some(0)), ("B", Some(0))]));
        assert_eq!(restore_all_with(&s, &d.journal()), 1);
        let Journal::Entries(e) = read_journal(&d.journal()) else { panic!("no journal") };
        assert_eq!(e, vec![Entry { aumid: "B".into(), before: Some(1) }]);
    }

    #[test]
    fn the_journal_has_only_aumids_and_numbers() {
        let d = Dir::new();
        let s = Fake::with(&[("A", Some(1)), ("B", None)]);
        silence_with(&s, &d.journal(), &["A", "B"], &NONE);
        let text = std::fs::read_to_string(d.journal()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        for item in v.as_array().unwrap() {
            let mut keys: Vec<_> = item.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            assert_eq!(keys, ["aumid", "before"]);
        }
        assert!(!d.0.join("banners.json.tmp").exists(), "the tmp file is renamed away");
    }

    #[test]
    fn restoring_one_program_leaves_the_others_silenced_and_journaled() {
        let d = Dir::new();
        let s = Fake::with(&[("A", Some(1)), ("B", None)]);
        silence_with(&s, &d.journal(), &["A", "B"], &NONE);
        assert!(!restore_one_with(&s, &d.journal(), "Z"), "not in the journal: nothing to do");
        assert!(restore_one_with(&s, &d.journal(), "a"), "case does not matter");
        assert_eq!((s.value("A"), s.value("B")), (Some(1), Some(0)));
        let Journal::Entries(e) = read_journal(&d.journal()) else { panic!("no journal") };
        assert_eq!(e.iter().map(|x| x.aumid.as_str()).collect::<Vec<_>>(), ["B"]);
        assert!(restore_one_with(&s, &d.journal(), "B"));
        assert_eq!(s.value("B"), None, "an absent value is deleted again");
        assert!(!d.journal().exists(), "the last one takes the journal with it");
    }

    #[test]
    fn default_exceptions_match_without_case() {
        for a in [
            "MSTeams_8wekyb3d8bbwe!MSTeams",
            "com.squirrel.Teams.Teams",
            "Microsoft.Teams.Classic",
            "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App",
            "WHATSAPP",
            "Microsoft.YourPhone_8wekyb3d8bbwe!App",
            "zoom.us",
            "com.squirrel.Discord.Discord",
            "Microsoft.WindowsAlarms_8wekyb3d8bbwe!App",
            "velopack.RenanDock",
            "com.renandock.app",
        ] {
            assert!(is_default_exception(a), "{a}");
        }
        for a in ["Microsoft.Outlook", "Chrome", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", "Spotify.exe", ""] {
            assert!(!is_default_exception(a), "{a}");
        }
    }
}
