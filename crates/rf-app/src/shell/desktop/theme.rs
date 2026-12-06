//! The wallpaper of a theme Windows did not apply itself (shell mode).
//!
//! WHY. Choosing a theme in Settings has two steps: it writes `HKCU\...\Themes\CurrentTheme`, then asks the shell's
//! `DesktopWallpaper` COM class to set the wallpaper. Explorer provides that class; with no Explorer it is not registered
//! (`REGDB_E_CLASSNOTREG`, shell plan test T3), so the registry still names the OLD picture and the desktop does not change. This
//! reads the theme the user chose (its `.theme` file) and hands its picture to the wallpaper reader as if Windows had applied it.
//!
//! WHEN. Only when the `CurrentTheme` value this code last saw is not the one it sees now, and Windows has not written a newer
//! wallpaper since: that is the "no Explorer applied it" case. Beside Explorer, choosing a theme also rewrites the transcoded copy,
//! which is newer than our last write, and the system's answer wins; a running slideshow keeps advancing the same way. The rules are
//! pure and tested in `rf_core::desktop::wallpaper::theme_decision`; this file is the file, the clock and the monitors around them.
//!
//! WHAT IS WRITTEN. One file of rustyfiles' own, `desktop-theme.json` under the app's config folder (the last theme and picture this
//! code applied, and when), so a restart keeps showing the theme's picture. When the decision is ours, the picture is also written
//! through `SPI_SETDESKWALLPAPER`: DWM's Mica/acrylic samples the system wallpaper, not this window, so the two must be the same
//! picture. The state's `applied_ms` is bumped after that write, so our own write is not mistaken for Windows applying a newer one.

use std::path::{Path, PathBuf};

use rf_core::desktop::registry::{Hive, RegRead};
use rf_core::desktop::wallpaper::{
    BackgroundKind, KEY_THEMES, ThemeDecision, ThemeState, Wallpaper, theme_decision, theme_picture,
};

/// The file under `settings::app_dir()`.
pub const FILE: &str = "desktop-theme.json";

/// The wallpaper follower (cover mode) and the desktop view's loader read and write the state from different threads of one process.
static STATE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub fn state_path() -> Option<PathBuf> {
    crate::settings::app_dir().map(|d| d.join(FILE))
}

/// The wallpaper the desktop should draw: the system's, with the applied theme's picture standing in when Windows did not apply it.
pub fn apply(system: Wallpaper) -> Wallpaper {
    let before = system.pictures();
    let themed = apply_with(system, &rf_win::desktop::registry::SystemRegistry, state_path().as_deref(), now_ms(), |n| std::env::var(n).ok());
    // DWM's Mica/acrylic samples the system wallpaper, not this window: when this code decided the picture, make it the
    // system's too. The write is synchronous; bumping the state afterwards keeps our own write from looking like Windows'
    // newer one on the next read.
    if let Some(picture) = needs_system_write(&before, &themed) {
        match rf_win::fileactions::set_wallpaper(&picture) {
            Ok(()) => {
                record_system_write(state_path().as_deref(), &picture, now_ms());
                log::info!("desktop: theme wallpaper written through SPI: {}", picture.display());
            }
            Err(e) => log::warn!("desktop: could not write the theme's wallpaper: {e}"),
        }
    }
    themed
}

/// The picture the desktop is about to show that Windows does not have yet. `None` when the system's own answer stands, there is
/// no picture, or the background is a solid colour.
fn needs_system_write(before: &[Option<PathBuf>], themed: &Wallpaper) -> Option<PathBuf> {
    if themed.kind != BackgroundKind::Picture {
        return None;
    }
    let selected = themed.pictures().into_iter().flatten().next()?;
    let current = before.iter().flatten().next().map(|p| p.as_path());
    (current != Some(selected.as_path())).then_some(selected)
}

/// After a successful SPI write the state's `applied_ms` moves to now: the system picture is ours, not a newer one Windows wrote,
/// and the next theme change must still be recognised as a change.
fn record_system_write(state_path: Option<&Path>, picture: &Path, now_ms: i64) {
    let Some(path) = state_path else { return };
    let Some(mut state) = load(path) else { return };
    state.picture = Some(picture.to_string_lossy().into_owned());
    state.from_theme = true;
    state.applied_ms = now_ms;
    save(path, &state);
}

/// [`apply`] with everything injected (tests, and a caller that has the facts already). Only the pictures and the kind are changed;
/// the position, the background colour and the virtual-desktop list stay what the system reported.
pub fn apply_with(
    mut system: Wallpaper,
    registry: &dyn RegRead,
    state_path: Option<&Path>,
    now_ms: i64,
    env: impl Fn(&str) -> Option<String>,
) -> Wallpaper {
    let theme = registry
        .string(Hive::CurrentUser, KEY_THEMES, "CurrentTheme")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let picture = theme
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .and_then(|p| theme_picture(&p, &env));
    let system_ms = system.pictures().iter().flatten().filter_map(|p| mtime_ms(p)).max();

    let _guard = STATE_LOCK.lock();
    let state = state_path.and_then(load);
    let (decision, next) = theme_decision(theme.as_deref(), state.as_ref(), system_ms, now_ms, picture);
    // a picture of ours (the stored one from an earlier run) that no longer exists is not applied; fall back to the system's answer
    let (decision, next) = match decision {
        ThemeDecision::Picture(p) if p.is_file() => (ThemeDecision::Picture(p), next),
        ThemeDecision::Picture(_) => (
            ThemeDecision::System,
            Some(ThemeState { theme: theme.clone(), picture: None, applied_ms: now_ms, from_theme: false }),
        ),
        ThemeDecision::System => (ThemeDecision::System, next),
    };
    if let (Some(path), Some(next)) = (state_path, next.as_ref())
        && Some(next) != state.as_ref()
    {
        save(path, next);
    }

    if let ThemeDecision::Picture(p) = decision {
        log::debug!("desktop: theme {} not applied by Windows; drawing {}", theme.as_deref().unwrap_or("-"), p.display());
        for m in &mut system.monitors {
            m.picture = Some(p.clone());
        }
        // the registry source prefers a virtual desktop's own picture; the theme's applies to the current one too
        for d in system.per_desktop.iter_mut().filter(|d| d.current) {
            d.picture = Some(p.clone());
        }
        system.kind = BackgroundKind::Picture;
    }
    system
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn mtime_ms(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
}

fn load(path: &Path) -> Option<ThemeState> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// A small file written whole and renamed into place, so a reader never sees half of it. A failure only loses the memory of the
/// applied theme (the next read records it again); it never stops the desktop.
fn save(path: &Path, state: &ThemeState) {
    let Some(dir) = path.parent() else { return };
    let _ = std::fs::create_dir_all(dir);
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    match serde_json::to_vec(state).map_err(std::io::Error::other).and_then(|b| std::fs::write(&tmp, b)).and_then(|()| std::fs::rename(&tmp, path)) {
        Ok(()) => {}
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            log::debug!("desktop: could not write {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_core::desktop::geom::{Rect, Rgb};
    use rf_core::desktop::placement::Position;
    use rf_core::desktop::registry::MemRegistry;
    use rf_core::desktop::wallpaper::{MonitorWallpaper, Source};

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "rf-theme-follow-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn system(picture: Option<&Path>) -> Wallpaper {
        Wallpaper {
            source: Source::Registry,
            monitors: vec![MonitorWallpaper { device: "M".into(), rect: Rect::new(0, 0, 100, 100), picture: picture.map(Path::to_path_buf) }],
            position: Position::Fill,
            position_assumed: false,
            background: Rgb(0, 0, 0),
            kind: BackgroundKind::Picture,
            slideshow: None,
            per_desktop: vec![],
        }
    }

    fn registry(theme: &Path) -> MemRegistry {
        MemRegistry::new().cu_string(KEY_THEMES, "CurrentTheme", &theme.to_string_lossy())
    }

    #[test]
    fn only_a_themed_picture_the_system_lacks_is_written() {
        let dir = temp("write");
        let a = dir.join("a.jpg");
        let b = dir.join("b.jpg");
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        let before = vec![Some(a.clone())];
        let themed = system(Some(&b));
        assert_eq!(needs_system_write(&before, &themed), Some(b.clone()));
        // the system already shows it
        assert_eq!(needs_system_write(&before, &system(Some(&a))), None);
        // no system picture: the theme's becomes one
        assert_eq!(needs_system_write(&[None], &themed), Some(b.clone()));
        // no theme picture, or a solid colour: nothing to write
        assert_eq!(needs_system_write(&before, &system(None)), None);
        let mut solid = system(Some(&b));
        solid.kind = BackgroundKind::SolidColor;
        assert_eq!(needs_system_write(&before, &solid), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_of_ours_does_not_look_like_a_newer_system_picture() {
        let dir = temp("bump");
        let state = dir.join(FILE);
        let picture = dir.join("b.jpg");
        std::fs::write(&picture, b"x").unwrap();
        save(&state, &ThemeState { theme: Some("B".into()), picture: None, applied_ms: 0, from_theme: false });
        record_system_write(Some(&state), &picture, 500);
        let now: ThemeState = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
        assert_eq!(now.applied_ms, 500);
        assert!(now.from_theme);
        assert_eq!(now.picture.as_deref(), Some(picture.to_string_lossy().as_ref()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_look_records_the_theme_and_leaves_the_system_picture() {
        let dir = temp("first");
        let old = dir.join("old.jpg");
        std::fs::write(&old, b"x").unwrap();
        let theme = dir.join("a.theme");
        let wp = dir.join("a.jpg");
        std::fs::write(&wp, b"x").unwrap();
        std::fs::write(&theme, "[Control Panel\\Desktop]\nWallpaper=a.jpg\n").unwrap();
        let state = dir.join(FILE);

        let out = apply_with(system(Some(&old)), &registry(&theme), Some(&state), 1_000_000, |_| None);
        assert_eq!(out.pictures()[0].as_deref(), Some(old.as_path()), "a slideshow's current picture is Windows' answer");
        let saved: ThemeState = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
        assert_eq!(saved.theme.as_deref(), Some(theme.to_string_lossy().as_ref()));
        assert!(!saved.from_theme);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_theme_is_applied_when_windows_did_not_write_a_wallpaper() {
        let dir = temp("change");
        let old = dir.join("old.jpg");
        std::fs::write(&old, b"x").unwrap();
        let theme = dir.join("b.theme");
        let wp = dir.join("b.jpg");
        std::fs::write(&wp, b"x").unwrap();
        std::fs::write(&theme, "[Control Panel\\Desktop]\nWallpaper=b.jpg\n").unwrap();
        let state = dir.join(FILE);
        // the first look (theme A), then the user chooses B
        let a = dir.join("a.theme");
        std::fs::write(&a, "[Control Panel\\Desktop]\nWallpaper=old.jpg\n").unwrap();
        let _ = apply_with(system(Some(&old)), &registry(&a), Some(&state), i64::MAX - 10, |_| None);
        let out = apply_with(system(Some(&old)), &registry(&theme), Some(&state), i64::MAX - 5, |_| None);
        assert_eq!(out.pictures()[0].as_deref(), Some(wp.as_path()));
        assert_eq!(out.kind, BackgroundKind::Picture);
        let saved: ThemeState = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
        assert!(saved.from_theme);
        assert_eq!(saved.picture.as_deref(), Some(wp.to_string_lossy().as_ref()));

        // a restart: the same theme keeps the picture, even though the registry still points at the old one
        let out = apply_with(system(Some(&old)), &registry(&theme), Some(&state), i64::MAX - 1, |_| None);
        assert_eq!(out.pictures()[0].as_deref(), Some(wp.as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_system_picture_always_wins() {
        let dir = temp("newer");
        let old = dir.join("old.jpg");
        std::fs::write(&old, b"x").unwrap();
        let theme = dir.join("a.theme");
        std::fs::write(&theme, "[Control Panel\\Desktop]\nWallpaper=old.jpg\n").unwrap();
        let state = dir.join(FILE);
        serde_json::to_vec(&ThemeState { theme: Some(theme.to_string_lossy().into_owned()), picture: None, applied_ms: 0, from_theme: false })
            .map(|b| std::fs::write(&state, b).unwrap())
            .unwrap();
        // the real file's modified time is far past applied_ms=0: Windows (Explorer) applied a picture after our last hand
        let out = apply_with(system(Some(&old)), &registry(&theme), Some(&state), 5, |_| None);
        assert_eq!(out.pictures()[0].as_deref(), Some(old.as_path()));
        let saved: ThemeState = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
        assert!(!saved.from_theme);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stored_picture_that_disappeared_falls_back_to_the_system() {
        let dir = temp("gone");
        let old = dir.join("old.jpg");
        std::fs::write(&old, b"x").unwrap();
        let theme = dir.join("a.theme");
        std::fs::write(&theme, "[Control Panel\\Desktop]\nWallpaper=old.jpg\n").unwrap();
        let state = dir.join(FILE);
        let gone = dir.join("gone.jpg");
        serde_json::to_vec(&ThemeState {
            theme: Some(theme.to_string_lossy().into_owned()),
            picture: Some(gone.to_string_lossy().into_owned()),
            applied_ms: i64::MAX,
            from_theme: true,
        })
        .map(|b| std::fs::write(&state, b).unwrap())
        .unwrap();
        let out = apply_with(system(Some(&old)), &registry(&theme), Some(&state), i64::MAX - 1, |_| None);
        assert_eq!(out.pictures()[0].as_deref(), Some(old.as_path()));
        let saved: ThemeState = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
        assert!(!saved.from_theme);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
