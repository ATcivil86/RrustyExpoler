//! Reads and changes the opacity of Explorer's taskbar windows. Windows Snap relies on the taskbar retaining `WS_VISIBLE`.
//!
//! Window handles and process IDs can be reused. Before changing a window, check its class, owner, process start time
//! and Explorer image. Mark the original opacity on the HWND before changing the layered attributes, so the guard can
//! undo an interrupted operation. Remove the mark after a successful restore. A visibility record from an older
//! version still needs an asynchronous show request: waiting on a hung Explorer thread would block recovery.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;

use windows::Win32::Foundation::{COLORREF, CloseHandle, ERROR_SUCCESS, FILETIME, GetLastError, HANDLE, HWND, LPARAM, RECT, SetLastError};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetClassNameW, GetLayeredWindowAttributes, GetPropW, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, LWA_COLORKEY, RemovePropW, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetPropW, SetWindowLongW, SetWindowPos, WS_EX_LAYERED,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

use crate::sys::TaskbarVisibility;
use crate::tbmodel::{self, HideRecord, LiveWindow, OriginalOpacity, Target};

const OPACITY_OWNER: PCWSTR = w!("RustyFiles.Taskbar.OriginalOpacity.v1");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayerAttributes {
    color_key: COLORREF,
    alpha: u8,
    flags: LAYERED_WINDOW_ATTRIBUTES_FLAGS,
}

impl LayerAttributes {
    fn transparent(self) -> bool {
        self.flags.contains(LWA_ALPHA) && self.alpha == 0
    }

    fn restorable_alpha(self) -> Option<OriginalOpacity> {
        (self.flags.contains(LWA_ALPHA) && self.alpha != 0 && self.flags.0 & !(LWA_ALPHA | LWA_COLORKEY).0 == 0)
            .then_some(OriginalOpacity::Alpha(self.alpha))
    }
}

fn extended_style(hwnd: HWND) -> Result<u32, String> {
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if style == 0 && GetLastError() != ERROR_SUCCESS {
            return Err("cannot read the taskbar's extended style".into());
        }
        Ok(style as u32)
    }
}

fn set_layered_bit(hwnd: HWND, enabled: bool) -> Result<(), String> {
    let previous = extended_style(hwnd)?;
    let wanted = if enabled { previous | WS_EX_LAYERED.0 } else { previous & !WS_EX_LAYERED.0 };
    if wanted != previous {
        unsafe {
            SetLastError(ERROR_SUCCESS);
            if SetWindowLongW(hwnd, GWL_EXSTYLE, wanted as i32) == 0 && GetLastError() != ERROR_SUCCESS {
                return Err("cannot change the taskbar's layered style".into());
            }
        }
    }
    if (extended_style(hwnd)? & WS_EX_LAYERED.0 != 0) != enabled {
        return Err("the layered style did not take effect".into());
    }
    Ok(())
}

fn layer_attributes(hwnd: HWND) -> Result<LayerAttributes, String> {
    let mut color_key = COLORREF(0);
    let mut alpha = 0;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    unsafe { GetLayeredWindowAttributes(hwnd, Some(&mut color_key), Some(&mut alpha), Some(&mut flags)) }.map_err(|err| err.to_string())?;
    Ok(LayerAttributes { color_key, alpha, flags })
}

fn write_alpha(hwnd: HWND, attributes: LayerAttributes) -> Result<(), String> {
    unsafe { SetLayeredWindowAttributes(hwnd, attributes.color_key, attributes.alpha, attributes.flags) }.map_err(|err| err.to_string())?;
    let observed = layer_attributes(hwnd)?;
    if observed.flags != attributes.flags || observed.alpha != attributes.alpha || (attributes.flags.contains(LWA_COLORKEY) && observed.color_key != attributes.color_key) {
        return Err("taskbar opacity readback differs".into());
    }
    Ok(())
}

const MASK_APPLIED: usize = 1 << 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MaskMark {
    original: OriginalOpacity,
    applied: bool,
}

impl MaskMark {
    fn store(self, hwnd: HWND) -> Result<(), String> {
        let code = self.original.code() | if self.applied { MASK_APPLIED } else { 0 };
        unsafe { SetPropW(hwnd, OPACITY_OWNER, Some(HANDLE(code as *mut c_void))) }.map_err(|err| err.to_string())
    }
}

fn marked_opacity(hwnd: HWND) -> Option<MaskMark> {
    let code = unsafe { GetPropW(hwnd, OPACITY_OWNER) }.0 as usize;
    Some(MaskMark { original: OriginalOpacity::from_code(code & !MASK_APPLIED)?, applied: code & MASK_APPLIED != 0 })
}

fn original_opacity(hwnd: HWND) -> Option<OriginalOpacity> {
    if extended_style(hwnd).ok()? & WS_EX_LAYERED.0 == 0 {
        Some(OriginalOpacity::Unlayered)
    } else {
        layer_attributes(hwnd).ok()?.restorable_alpha()
    }
}

fn mask_confirmed(hwnd: HWND) -> bool {
    marked_opacity(hwnd).is_some() && unsafe { IsWindowVisible(hwnd) }.as_bool() && layer_attributes(hwnd).is_ok_and(LayerAttributes::transparent)
}

/// When the process started, in FILETIME ticks; None when it cannot be asked (gone, or not ours to ask).
pub fn process_start_time(pid: u32) -> Option<u64> {
    // SAFETY: a query-only handle, used for one call and closed.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let r = GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user);
        let _ = CloseHandle(h);
        r.ok()?;
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

fn windows_explorer_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("explorer.exe")
}

/// Does the process run `explorer.exe` from the Windows folder? (A program with that name from anywhere else is not Explorer.)
pub fn runs_windows_explorer(pid: u32) -> bool {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: query-only handle; `buf` holds `len` units.
    let path = unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        if r.is_err() {
            return false;
        }
        PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]))
    };
    path.as_os_str().eq_ignore_ascii_case(windows_explorer_path().as_os_str())
}

struct Collect {
    found: Vec<LiveWindow>,
    explorer: HashMap<u32, bool>,
}

unsafe extern "system" fn collect_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the address of the `Collect` on the caller's stack, alive during EnumWindows; the queries only read.
    unsafe {
        let c = &mut *(lparam.0 as *mut Collect);
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut buf);
        if n <= 0 {
            return BOOL(1);
        }
        let class = String::from_utf16_lossy(&buf[..n as usize]);
        if !tbmodel::is_taskbar_class(&class) {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let explorer = *c.explorer.entry(pid).or_insert_with(|| pid != 0 && runs_windows_explorer(pid));
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let native_visible = IsWindowVisible(hwnd).as_bool();
        let mark = if explorer { marked_opacity(hwnd) } else { None };
        c.found.push(LiveWindow {
            handle: hwnd.0 as isize,
            class,
            pid,
            start: if pid != 0 { process_start_time(pid).unwrap_or(0) } else { 0 },
            explorer,
            visible: native_visible && !(mark.is_some() && layer_attributes(hwnd).is_ok_and(LayerAttributes::transparent)),
            mask_owned: mark.is_some(),
            opacity: if explorer { mark.map(|mark| mark.original).or_else(|| original_opacity(hwnd)) } else { None },
            rect: [r.left, r.top, r.right, r.bottom],
        });
    }
    BOOL(1)
}

/// The taskbar-class windows that exist now. Read-only.
pub fn list_taskbar_windows() -> Result<Vec<LiveWindow>, String> {
    let mut c = Collect { found: Vec::new(), explorer: HashMap::new() };
    // SAFETY: `c` outlives the call.
    unsafe { EnumWindows(Some(collect_cb), LPARAM(&mut c as *mut Collect as isize)) }.map_err(|e| e.to_string())?;
    Ok(c.found)
}

fn target_window(target: &Target) -> Result<HWND, String> {
    let hwnd = HWND(target.handle as *mut c_void);
    unsafe {
        let mut class_name = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut class_name);
        if len <= 0 || String::from_utf16_lossy(&class_name[..len as usize]) != target.class || !tbmodel::is_taskbar_class(&target.class) {
            return Err("the recorded taskbar class changed".into());
        }
        let mut owner_pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut owner_pid));
        if owner_pid != target.pid || target.start == 0 || process_start_time(owner_pid) != Some(target.start) || !runs_windows_explorer(owner_pid) {
            return Err("the recorded taskbar owner changed".into());
        }
    }
    Ok(hwnd)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayerRestore {
    Keep,
    RemoveLayeredBit,
    WriteAlpha(LayerAttributes),
    Retry,
}

fn restore_layer(mark: MaskMark, current: Option<LayerAttributes>) -> LayerRestore {
    match (mark.original, current) {
        (OriginalOpacity::Unlayered, None) if !mark.applied => LayerRestore::RemoveLayeredBit,
        (_, None) => LayerRestore::Retry,
        (OriginalOpacity::Unlayered, Some(layer)) if (!mark.applied && layer.flags.0 == 0) || (layer.transparent() && layer.flags == LWA_ALPHA) => {
            LayerRestore::RemoveLayeredBit
        }
        (OriginalOpacity::Alpha(alpha), Some(layer)) if layer.transparent() => LayerRestore::WriteAlpha(LayerAttributes { alpha, ..layer }),
        (OriginalOpacity::Unlayered, Some(layer)) if layer.transparent() => LayerRestore::WriteAlpha(LayerAttributes { alpha: 255, ..layer }),
        _ => LayerRestore::Keep,
    }
}

fn restore_opacity(hwnd: HWND, mark: MaskMark) -> Result<(), String> {
    if extended_style(hwnd)? & WS_EX_LAYERED.0 != 0 {
        match restore_layer(mark, layer_attributes(hwnd).ok()) {
            LayerRestore::Keep => (),
            LayerRestore::RemoveLayeredBit => set_layered_bit(hwnd, false)?,
            LayerRestore::WriteAlpha(layer) => write_alpha(hwnd, layer)?,
            LayerRestore::Retry => return Err("cannot verify current layered taskbar attributes".into()),
        }
    }
    unsafe { RemovePropW(hwnd, OPACITY_OWNER) }.map_err(|err| err.to_string())?;
    Ok(())
}

pub fn mask_taskbar(target: &Target) -> Result<(), String> {
    let hwnd = target_window(target)?;
    if let Some(mark) = marked_opacity(hwnd) {
        if mask_confirmed(hwnd) {
            return Ok(());
        }
        restore_opacity(hwnd, mark)?;
    }
    let original = target.opacity.ok_or("missing original taskbar opacity")?;
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || original_opacity(hwnd) != Some(original) {
        return Err("taskbar visibility or opacity changed before masking".into());
    }
    let transparent = match original {
        OriginalOpacity::Unlayered => LayerAttributes { color_key: COLORREF(0), alpha: 0, flags: LWA_ALPHA },
        OriginalOpacity::Alpha(_) => LayerAttributes { alpha: 0, ..layer_attributes(hwnd)? },
    };
    let mark = MaskMark { original, applied: false };
    mark.store(hwnd)?;
    let applied = (|| {
        if original == OriginalOpacity::Unlayered {
            set_layered_bit(hwnd, true)?;
        }
        write_alpha(hwnd, transparent)?;
        MaskMark { applied: true, ..mark }.store(hwnd)
    })();
    if let Err(apply_error) = applied {
        restore_opacity(target_window(target)?, mark).map_err(|restore_error| format!("{apply_error}; restore: {restore_error}"))?;
        return Err(apply_error);
    }
    Ok(())
}

pub fn restore_taskbar(target: &Target) -> Result<(), String> {
    let hwnd = target_window(target)?;
    if let Some(mark) = marked_opacity(hwnd) {
        return restore_opacity(hwnd, mark);
    }
    if target.opacity.is_none() && !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        unsafe { SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) }.map_err(|err| err.to_string())?;
    }
    Ok(())
}

pub fn wait_visible(targets: &[Target]) -> usize {
    let restored = |target: &Target| match target_window(target) {
        Ok(hwnd) => marked_opacity(hwnd).is_none() && (target.opacity.is_some() || unsafe { IsWindowVisible(hwnd) }.as_bool()),
        Err(_) => !unsafe { IsWindow(Some(HWND(target.handle as *mut c_void))) }.as_bool(),
    };
    for _ in 0..10 {
        if targets.iter().all(&restored) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    targets.iter().filter(|target| !restored(target)).count()
}

pub fn wait_hidden(targets: &[Target]) -> Vec<Target> {
    targets.iter().filter(|target| !target_window(target).is_ok_and(mask_confirmed)).cloned().collect()
}

/// Shows `targets` and waits until they are visible. `Err` names how many did not come back.
fn show_and_verify(targets: &[Target]) -> Result<(), String> {
    let mut failed = 0;
    for t in targets {
        if restore_taskbar(t).is_err() {
            failed += 1;
        }
    }
    let hidden = wait_visible(targets);
    if failed > 0 || hidden > 0 { Err(format!("{} taskbar window(s) did not come back", failed.max(hidden))) } else { Ok(()) }
}

/// Shows every hidden taskbar window of Explorer's, with no record to go by. Used by the panic hook and by the sweep.
pub fn sweep_show_all() -> Result<usize, String> {
    let live = list_taskbar_windows()?;
    let targets = tbmodel::plan_sweep(&live);
    show_and_verify(&targets)?;
    Ok(live.iter().filter(|w| w.explorer && tbmodel::is_taskbar_class(&w.class)).count())
}

/// The guard's real taskbar side.
pub struct RealTaskbar;

impl TaskbarVisibility for RealTaskbar {
    fn show_windows_taskbar(&mut self) -> Result<usize, String> {
        sweep_show_all()
    }

    fn show_recorded(&mut self, rec: &HideRecord) -> Result<usize, String> {
        let live = list_taskbar_windows()?;
        let plan = tbmodel::plan_restore(rec, &live);
        show_and_verify(&plan.show)?;
        Ok(plan.restored_count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_can_undo_a_crash_at_each_opacity_write() {
        let pending = MaskMark { original: OriginalOpacity::Unlayered, applied: false };
        let transparent = LayerAttributes { alpha: 0, color_key: COLORREF(0), flags: LWA_ALPHA };
        assert_eq!(restore_layer(pending, None), LayerRestore::RemoveLayeredBit);
        assert_eq!(restore_layer(pending, Some(transparent)), LayerRestore::RemoveLayeredBit);
        let applied = MaskMark { applied: true, ..pending };
        assert_eq!(restore_layer(applied, None), LayerRestore::Retry);
        assert_eq!(restore_layer(applied, Some(transparent)), LayerRestore::RemoveLayeredBit);
    }

    #[test]
    fn a_foreign_color_key_and_flags_survive_the_alpha_round_trip() {
        let original = LayerAttributes { alpha: 173, color_key: COLORREF(0x123456), flags: LWA_ALPHA | LWA_COLORKEY };
        let mark = MaskMark { original: original.restorable_alpha().unwrap(), applied: true };
        assert_eq!(restore_layer(mark, Some(LayerAttributes { alpha: 0, ..original })), LayerRestore::WriteAlpha(original));
        assert_eq!(restore_layer(mark, Some(LayerAttributes { alpha: 83, ..original })), LayerRestore::Keep);
        assert_eq!(LayerAttributes { flags: LWA_COLORKEY, ..original }.restorable_alpha(), None);
        assert_eq!(LayerAttributes { alpha: 0, ..original }.restorable_alpha(), None);
        let plain = MaskMark { original: OriginalOpacity::Unlayered, applied: true };
        assert_eq!(restore_layer(plain, Some(LayerAttributes { alpha: 0, ..original })), LayerRestore::WriteAlpha(LayerAttributes { alpha: 255, ..original }));
    }
}
