use std::collections::HashSet;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_NamePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetShellWindow, GetWindowRect, GetWindowThreadProcessId};
use windows::core::{PCWSTR, w};

static READING: AtomicBool = AtomicBool::new(false);
const MONITORINFOF_PRIMARY: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonitorButtons {
    pub monitor: isize,
    pub primary: bool,
    pub ids: Vec<String>,
    pub names: Vec<String>,
}

pub fn read_monitors() -> Vec<MonitorButtons> {
    if READING.swap(true, Ordering::AcqRel) {
        return Vec::new();
    }
    let (send, receive) = mpsc::sync_channel(1);
    let worker = std::thread::Builder::new().name("dock-explorer-buttons".into()).spawn(move || {
        let monitors = std::panic::catch_unwind(read_on_worker).unwrap_or_default();
        READING.store(false, Ordering::Release);
        let _ = send.send(monitors);
    });
    if worker.is_err() {
        READING.store(false, Ordering::Release);
        return Vec::new();
    }
    receive.recv_timeout(Duration::from_secs(3)).unwrap_or_default()
}

struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

struct ExplorerTaskbar {
    window: HWND,
    monitor: isize,
    primary: bool,
    screen_bounds: RECT,
    taskbar_bounds: RECT,
}

fn read_on_worker() -> Vec<MonitorButtons> {
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return Vec::new();
        }
        let _apartment = ComApartment;
        let Ok(automation) = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else {
            return Vec::new();
        };
        let taskbars = explorer_taskbars();
        taskbars
            .into_iter()
            .map(|taskbar| {
                let (ids, names) = taskbar_buttons(&automation, taskbar.window, taskbar.taskbar_bounds).into_iter().unzip();
                MonitorButtons { monitor: taskbar.monitor, primary: taskbar.primary, ids, names }
            })
            .collect()
    }
}

fn explorer_taskbars() -> Vec<ExplorerTaskbar> {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return Vec::new();
        }
        let mut explorer_pid = 0;
        if GetWindowThreadProcessId(shell, Some(&mut explorer_pid)) == 0 || explorer_pid == 0 {
            return Vec::new();
        }

        let mut taskbars = Vec::new();
        for class_name in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
            let mut previous = None;
            loop {
                let Ok(window) = FindWindowExW(None, previous, class_name, PCWSTR::null()) else {
                    break;
                };
                previous = Some(window);
                let mut window_pid = 0;
                if GetWindowThreadProcessId(window, Some(&mut window_pid)) == 0 || window_pid != explorer_pid {
                    continue;
                }
                let monitor: HMONITOR = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
                if monitor.is_invalid() {
                    continue;
                }
                let mut monitor_info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                if !GetMonitorInfoW(monitor, &mut monitor_info).as_bool() {
                    continue;
                }
                let mut taskbar_bounds = RECT::default();
                if GetWindowRect(window, &mut taskbar_bounds).is_err() {
                    continue;
                }
                taskbars.push(ExplorerTaskbar {
                    window,
                    monitor: monitor.0 as isize,
                    primary: monitor_info.dwFlags & MONITORINFOF_PRIMARY != 0,
                    screen_bounds: monitor_info.rcMonitor,
                    taskbar_bounds,
                });
            }
        }
        taskbars.sort_by_key(|taskbar| {
            (!taskbar.primary, taskbar.screen_bounds.left, taskbar.screen_bounds.top, taskbar.monitor)
        });
        let mut seen_monitors = HashSet::new();
        taskbars.retain(|taskbar| seen_monitors.insert(taskbar.monitor));
        taskbars
    }
}

fn application_name(caption: &str) -> String {
    let caption = caption.trim();
    if let Some((name, suffix)) = caption.rsplit_once(['—', '–', '-', ','])
        && suffix.trim_start().chars().next().is_some_and(char::is_numeric)
    {
        return name.trim_end().to_lowercase();
    }
    caption.to_lowercase()
}

fn taskbar_buttons(automation: &IUIAutomation, taskbar: HWND, bounds: RECT) -> Vec<(String, String)> {
    unsafe {
        let Ok(bridge) = FindWindowExW(Some(taskbar), None, w!("Windows.UI.Composition.DesktopWindowContentBridge"), PCWSTR::null()) else {
            return Vec::new();
        };
        let Ok(condition) = automation.CreatePropertyCondition(UIA_ClassNamePropertyId, &VARIANT::from("Taskbar.TaskListButtonAutomationPeer")) else {
            return Vec::new();
        };
        let Ok(cache) = automation.CreateCacheRequest() else {
            return Vec::new();
        };
        if cache.AddProperty(UIA_AutomationIdPropertyId).is_err() || cache.AddProperty(UIA_BoundingRectanglePropertyId).is_err() {
            return Vec::new();
        }
        let names_cached = cache.AddProperty(UIA_NamePropertyId).is_ok();
        let Ok(root) = automation.ElementFromHandle(bridge) else {
            return Vec::new();
        };
        let Ok(buttons) = root.FindAllBuildCache(TreeScope_Descendants, &condition, &cache) else {
            return Vec::new();
        };
        let vertical = bounds.bottom - bounds.top > bounds.right - bounds.left;
        let mut entries = Vec::new();
        for index in 0..buttons.Length().unwrap_or(0) {
            let Ok(button) = buttons.GetElement(index) else {
                continue;
            };
            let Ok(raw_id) = button.CachedAutomationId() else {
                continue;
            };
            let Some(id) = app_id(&raw_id.to_string()) else {
                continue;
            };
            let Ok(button_bounds) = button.CachedBoundingRectangle() else {
                continue;
            };
            if button_bounds.right > button_bounds.left && button_bounds.bottom > button_bounds.top {
                let name = if names_cached { button.CachedName().ok().map(|caption| application_name(&caption.to_string())).unwrap_or_default() } else { String::new() };
                entries.push((if vertical { button_bounds.top } else { button_bounds.left }, id, name));
            }
        }
        entries.sort_by_key(|(position, ..)| *position);
        let mut seen_ids = HashSet::new();
        entries.into_iter().filter_map(|(_, id, name)| seen_ids.insert(id.to_lowercase()).then_some((id, name))).collect()
    }
}

fn app_id(raw: &str) -> Option<String> {
    let (prefix, id) = raw.trim().split_once(':')?;
    let id = id.trim();
    (prefix.eq_ignore_ascii_case("Appid") && !id.is_empty()).then(|| id.to_owned())
}
