//! What the dock needs to know about the screen, and how it learns that it changed: the primary monitor (its rectangle, work area
//! and DPI), the band the application desktop toolbar reserves at the bottom of it, and one hidden window that hears about every
//! change.
//!
//! [`DockSystem`] owns that hidden window on a thread of its own (a zero-size, never shown pop-up: the toolbar needs an owner, and
//! the messages that tell of display, DPI, work-area, theme and clock changes are broadcast to top-level windows, which a
//! message-only window would not get). It sends [`SystemEvent`]s to a callback on that thread; the app turns them into a re-read of
//! [`primary_monitor`] and a re-placement of the islands. Dropping it takes the reserved band back.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rf_shellguard::tbctl::MaskedEdge;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use super::band::{placement_bottom, AppBarCalls, Applied, Band, MAX_REGISTER_TRIES, TrayId, announcement_is_restart};
use super::layout::{Rect, placement_area};
use crate::shellhost::ShellMode;
use crate::shellhost::watch::{Cause, ModeWatch, Seen, SystemLook};

/// The primary monitor as the dock sees it, device px.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    /// The monitor handle (an `HMONITOR`).
    pub handle: isize,
    /// The whole monitor.
    pub rect: Rect,
    /// What is left of it after the Windows taskbar and other desktop toolbars (ours included, once it has reserved its band).
    pub work: Rect,
    /// Effective DPI of the monitor (96 = 100 %).
    pub dpi: u32,
}

impl MonitorInfo {
    /// Device px per logical px.
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }
}

/// Makes the calling thread per-monitor DPI aware (v2) for as long as it lives, so that rectangles come back in device px whatever
/// the process was started as. GPUI's own process already is; this makes the functions here correct from any caller.
struct Aware(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT);

impl Aware {
    fn enter() -> Aware {
        use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
        Aware(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for Aware {
    fn drop(&mut self) {
        use windows::Win32::UI::HiDpi::SetThreadDpiAwarenessContext;
        unsafe {
            SetThreadDpiAwarenessContext(self.0);
        }
    }
}

/// The calling thread per-monitor DPI aware until the returned guard is dropped (for the other files of this module).
pub(super) fn aware_thread() -> impl Drop {
    Aware::enter()
}

fn rect_of(r: windows::Win32::Foundation::RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

/// The primary monitor now. `None` only when Windows has no monitor to give (a session without a display).
pub fn primary_monitor() -> Option<MonitorInfo> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let _aware = Aware::enter();
    unsafe {
        // the primary monitor's top left corner is the origin of the virtual screen
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if hmon.is_invalid() {
            return None;
        }
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (0u32, 0u32);
        let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 { dx } else { 96 };
        Some(MonitorInfo { handle: hmon.0 as isize, rect: rect_of(mi.rcMonitor), work: rect_of(mi.rcWork), dpi })
    }
}

/// What changed on the system, for the dock to react to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    /// The display configuration, the primary monitor's DPI or its work area changed (also: the Windows taskbar moved, hid itself or
    /// came back, another desktop toolbar came or went, our own band was set). Read [`primary_monitor`] again and re-place the islands.
    /// Coalesced: a burst of messages gives one event.
    LayoutChanged,
    /// The light / dark theme or the accent colour changed. Read [`crate::accent`] again.
    ThemeChanged,
    /// A full-screen application came to the front on the primary monitor (`true`) or left it (`false`).
    Fullscreen(bool),
    /// The system time or time zone changed, or the machine woke up: show the clock again.
    TimeChanged,
    /// The shell window came, went or is another one (Explorer closed, restarted or replaced), and the mode is now this. Sent from the
    /// watch in [`crate::shellhost::watch`]; the receiver compares the mode with the one it knows to see whether the MODE changed.
    ShellChanged(ShellMode),
}

#[derive(Default)]
struct Shared {
    /// The thickness the app wants reserved (`None`: no band), device px.
    want: Option<i32>,
    /// The band the system granted.
    band: Option<Rect>,
    anchors: Vec<(String, Rect, i32)>,
}

/// The hidden window, the toolbar registration and the change watch. See the module docs.
pub struct DockSystem {
    hwnd: isize,
    shared: Arc<Mutex<Shared>>,
    fullscreen: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Signalled when the window thread has ended (so that dropping never waits for ever on a thread stuck in the shell).
    ended: std::sync::mpsc::Receiver<()>,
}

/// How long dropping waits for the window thread to take the band back and end.
const END_WAIT: Duration = Duration::from_secs(3);

/// The band the host took out of the work area ITSELF, with no shell to ask (see `shellhost/workarea.rs`). The islands float inside it
/// just like inside a granted band, so [`DockSystem::placement_area`] puts it back the same way. `None`: there is none.
static OWN_BAND: Mutex<Option<Rect>> = Mutex::new(None);

fn own_band() -> Option<Rect> {
    *OWN_BAND.lock().unwrap_or_else(|p| p.into_inner())
}

/// Tells the placement about a band the host took itself (or that it gave it back).
pub fn set_own_band(band: Option<Rect>) {
    let changed = {
        let mut g = OWN_BAND.lock().unwrap_or_else(|p| p.into_inner());
        let changed = *g != band;
        *g = band;
        changed
    };
    // the islands are placed from it, so they are placed again when it changed. (The work area's own change says so too, but a work
    // area that an earlier host left as wanted is adopted without any change, and the islands stayed above their band.)
    if changed {
        wake_system();
    }
}

static MASKED_EDGES: Mutex<Vec<MaskedEdge>> = Mutex::new(Vec::new());

pub fn set_masked_edges(edges: &[MaskedEdge]) {
    {
        let mut current = MASKED_EDGES.lock().unwrap_or_else(|p| p.into_inner());
        if *current == edges { return }
        edges.clone_into(&mut current);
    }
    wake_system();
}

/// The host has docks on the other monitors (or is about to): the 2 s tick then also looks at every monitor's rectangle, work area and
/// scale, so that a change of a monitor that is not the primary one (its scale, its resolution, its place) reaches the host too. Off, the
/// tick looks at the primary monitor only, as it always did.
static WATCH_ALL: AtomicBool = AtomicBool::new(false);

/// Switches the look at every monitor on or off (the host: a dock on every monitor is wanted).
pub fn watch_all_monitors(on: bool) {
    WATCH_ALL.store(on, Ordering::Relaxed);
}

/// The system window (0: there is none), so that the host's thread can wake it.
static SYSTEM_WINDOW: AtomicIsize = AtomicIsize::new(0);

fn wake_system() {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    let h = SYSTEM_WINDOW.load(Ordering::SeqCst);
    if h != 0 {
        // SAFETY: posting to a window of this process; if it is gone the post fails and nothing happens.
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_RESERVE, WPARAM(0), LPARAM(0));
        }
    }
}

static REGISTERED_WINDOWS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

const WM_RESERVE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 2;
/// The message the system sends the toolbar's window about toolbars (`uCallbackMessage`).
const WM_BAR: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
const TIMER_POLL: usize = 1;
const TIMER_DEBOUNCE: usize = 2;
/// One shot: the toolbar registration is tried again after Explorer refused it right after its announcement.
const TIMER_RETRY: usize = 3;
const RETRY_MS: u32 = 1000;
const POLL_MS: u32 = 500;
const DEBOUNCE_MS: u32 = 150;

struct Ctx {
    on_event: Box<dyn Fn(SystemEvent) + Send>,
    shared: Arc<Mutex<Shared>>,
    fullscreen: Arc<AtomicBool>,
    /// The toolbar registration and the band last granted (see `band.rs`).
    bars: Vec<MonitorBar>,
    /// Failed registrations since the last announcement or success.
    register_tries: u8,
    retry_after: Option<std::time::Instant>,
    /// Whether the shell window is still the one the host saw (see `shellhost/watch.rs`).
    shell: ModeWatch,
    started: std::time::Instant,
    last_monitor: Option<MonitorInfo>,
    /// Every monitor as the last 2 s tick saw it (only kept while [`watch_all_monitors`] is on).
    last_all: Vec<MonitorInfo>,
    ticks: u32,
    layout_pending: bool,
    /// Explorer's taskbar window as it was when it took our registration (see [`announcement_is_restart`]).
    tray_at_registration: Option<TrayId>,
    /// The shell host's own band when Explorer is absent.
    own_band_seen: Option<Rect>,
}

impl Ctx {
    fn emit(&self, e: SystemEvent) {
        (self.on_event)(e);
    }

    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl DockSystem {
    /// Starts the hidden window and its thread. `on_event` runs on that thread (not the UI thread): hand the event over to the UI
    /// thread and return. It must not drop the `DockSystem`.
    pub fn start(on_event: impl Fn(SystemEvent) + Send + 'static) -> anyhow::Result<DockSystem> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let fullscreen = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<Result<isize, String>>();
        let (s2, f2) = (shared.clone(), fullscreen.clone());
        let (end_tx, ended) = std::sync::mpsc::channel::<()>();
        install_panic_cleanup();
        let thread = std::thread::Builder::new().name("rf-dock-system".into()).spawn(move || {
            let ctx = Box::new(Ctx {
                on_event: Box::new(on_event),
                shared: s2,
                fullscreen: f2,
                bars: Vec::new(),
                register_tries: 0,
                retry_after: None,
                shell: ModeWatch::new(&SystemLook),
                started: std::time::Instant::now(),
                last_monitor: None,
                last_all: Vec::new(),
                ticks: 0,
                layout_pending: false,
                tray_at_registration: None,
                own_band_seen: None,
            });
            run(ctx, tx);
            let _ = end_tx.send(());
        })?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(hwnd)) => Ok(DockSystem { hwnd, shared, fullscreen, thread: Some(thread), ended }),
            Ok(Err(e)) => Err(anyhow::anyhow!(e)),
            Err(e) => Err(anyhow::anyhow!("the dock's system window did not start: {e}")),
        }
    }

    /// Asks the system to keep `thickness_px` (device px, see [`super::layout::reserved_thickness`]) free above the bottom of the
    /// primary monitor: maximised windows then stop above the band. Registers the toolbar the first time and moves it afterwards.
    /// Asynchronous: a [`SystemEvent::LayoutChanged`] follows when the work area has changed.
    pub fn reserve(&self, thickness_px: i32) {
        self.shared.lock().unwrap_or_else(|p| p.into_inner()).want = Some(thickness_px.max(1));
        self.post_reserve();
    }

    /// Gives the band back (the toolbar is unregistered). The dock then only floats.
    pub fn release(&self) {
        self.shared.lock().unwrap_or_else(|p| p.into_inner()).want = None;
        self.post_reserve();
    }

    fn post_reserve(&self) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_RESERVE, WPARAM(0), LPARAM(0));
        }
    }

    /// The band the system granted, if any.
    pub fn band(&self) -> Option<Rect> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner()).band
    }

    /// The area to place the islands in: the primary monitor's work area with this toolbar's band put back (see
    /// [`placement_area`]). `None` without a monitor.
    pub fn placement_area(&self) -> Option<(MonitorInfo, Rect)> {
        let m = primary_monitor()?;
        let area = self.anchored_area(None, m).unwrap_or_else(|| placement_area(m.work, own_band(), m.rect));
        Some((m, area))
    }

    pub fn anchored_area(&self, name: Option<&str>, monitor: MonitorInfo) -> Option<Rect> {
        let state = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        let (_, _, bottom) = state.anchors.iter().find(|(id, screen, _)| *screen == monitor.rect && name.is_none_or(|n| n == id))?;
        Some(placement_area(monitor.work, Some(Rect { bottom: *bottom, ..monitor.rect }), monitor.rect))
    }

    /// The last known state of the full-screen check (kept up to date by the watch).
    pub fn fullscreen(&self) -> bool {
        self.fullscreen.load(Ordering::Relaxed)
    }
}

impl Drop for DockSystem {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take()
            && t.thread().id() != std::thread::current().id()
        {
            // The window thread makes synchronous calls to Explorer (the toolbar messages). With Explorer hung they never return,
            // and the dock must still be able to end: wait a while, then leave the thread to die with the process.
            if !matches!(self.ended.recv_timeout(END_WAIT), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
                let _ = t.join();
            } else {
                log::warn!("dock: the system window did not end in {END_WAIT:?}; the toolbar band may stay until Explorer notices");
            }
        }
    }
}

/// If the dock panics (the release build then aborts, and no destructor runs) the toolbar band is given back first, from the panic
/// hook. Installed once; the hook that was there (the crash log) still runs after it.
fn install_panic_cleanup() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            remove_registered_bar();
            previous(info);
        }));
    });
}

/// `ABM_REMOVE` for the window that holds a registration, if any. Safe to call from any thread and more than once.
fn remove_registered_bar() {
    let windows = std::mem::take(&mut *REGISTERED_WINDOWS.lock().unwrap_or_else(|p| p.into_inner()));
    for handle in windows {
        let mut request = bar_data(HWND(handle as *mut _));
        unsafe { windows::Win32::UI::Shell::SHAppBarMessage(windows::Win32::UI::Shell::ABM_REMOVE, &mut request) };
    }
}

/// The id of the broadcast message Explorer sends every top-level window when its taskbar is (re)created: after it crashed or was
/// restarted it has forgotten every application toolbar.
fn taskbar_created() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| unsafe { windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(windows::core::w!("TaskbarCreated")) })
}

/// The toolbar message block of `SHAppBarMessage`, for this window.
fn bar_data(hwnd: windows::Win32::Foundation::HWND) -> windows::Win32::UI::Shell::APPBARDATA {
    windows::Win32::UI::Shell::APPBARDATA { cbSize: size_of::<windows::Win32::UI::Shell::APPBARDATA>() as u32, hWnd: hwnd, uCallbackMessage: WM_BAR, ..Default::default() }
}

struct MonitorBar {
    name: String,
    screen: Rect,
    band: Band,
    api: RealBar,
}

struct RealBar {
    hwnd: HWND,
    display_name: String,
    original: Option<(Rect, Rect)>,
}

impl RealBar {
    fn read_work(&self) -> Option<(Rect, Rect)> {
        super::monitors::displays().into_iter().find(|display| display.name == self.display_name).map(|d| (d.info.rect, d.info.work))
    }

    fn position(&self, message: u32, rc: Rect) -> Option<Rect> {
        use windows::Win32::UI::Shell::{ABE_BOTTOM, SHAppBarMessage};
        let mut request = bar_data(self.hwnd);
        request.uEdge = ABE_BOTTOM;
        request.rc = windows::Win32::Foundation::RECT { left: rc.left, top: rc.top, right: rc.right, bottom: rc.bottom };
        let proposed = request.rc;
        if !super::appbar_position::owns_first_tray() {
            let result = unsafe { SHAppBarMessage(message, &mut request) };
            if !super::appbar_position::owns_first_tray() {
                return (result != 0).then(|| rect_of(request.rc));
            }
        }
        super::appbar_position::position(message, self.hwnd, proposed).map(rect_of)
    }
}

impl AppBarCalls for RealBar {
    fn register(&mut self) -> bool {
        let before = self.read_work();
        let mut request = bar_data(self.hwnd);
        if unsafe { windows::Win32::UI::Shell::SHAppBarMessage(windows::Win32::UI::Shell::ABM_NEW, &mut request) } == 0 {
            return false;
        }
        let handle = self.hwnd.0 as isize;
        let mut registered = REGISTERED_WINDOWS.lock().unwrap_or_else(|p| p.into_inner());
        if !registered.contains(&handle) {
            registered.push(handle);
        }
        self.original = before;
        true
    }

    fn query(&mut self, edge: Rect) -> Option<Rect> {
        self.position(windows::Win32::UI::Shell::ABM_QUERYPOS, edge)
    }

    fn set_pos(&mut self, rc: Rect) -> Option<Rect> {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
        let grant = self.position(windows::Win32::UI::Shell::ABM_SETPOS, rc)?;
        if grant.width() <= 0 || grant.height() <= 0 { return None }
        unsafe { SetWindowPos(self.hwnd, None, grant.left, grant.top, grant.width(), grant.height(), SWP_NOACTIVATE | SWP_NOZORDER) }.ok()?;
        Some(grant)
    }

    fn remove(&mut self) {
        let mut request = bar_data(self.hwnd);
        let removed = unsafe { windows::Win32::UI::Shell::SHAppBarMessage(windows::Win32::UI::Shell::ABM_REMOVE, &mut request) };
        REGISTERED_WINDOWS.lock().unwrap_or_else(|p| p.into_inner()).retain(|h| *h != self.hwnd.0 as isize);
        if removed == 0 {
            log::warn!("dock: Explorer did not confirm AppBar removal for {}", self.display_name);
        }
        if let Some((screen, original)) = self.original.take()
            && let Some((now, actual)) = self.read_work()
            && screen == now
        {
            log::info!("dock: {} after ABM_REMOVE: original={original:?}, current={actual:?}, matched={}", self.display_name, original == actual);
        } else {
            log::debug!("dock: {} changed topology or lacks a comparable pre-registration work area", self.display_name);
        }
    }
}

impl MonitorBar {
    fn create(display: &super::monitors::Display) -> windows::core::Result<Self> {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP};
        use windows::core::w;
        let screen = display.info.rect;
        let hwnd = unsafe {
            CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("RustyfilesDockAppBar"), w!(""), WS_POPUP,
                screen.left, screen.bottom - 1, screen.width(), 1, None, None, Some(GetModuleHandleW(None)?.into()), None)?
        };
        Ok(Self { name: display.name.clone(), screen, band: Band::new(), api: RealBar { hwnd, display_name: display.name.clone(), original: None } })
    }
}

impl Drop for MonitorBar {
    fn drop(&mut self) {
        self.band.release(&mut self.api);
        unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.api.hwnd); }
    }
}

unsafe extern "system" fn bar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, PostMessageW, WM_WINDOWPOSCHANGED, WM_ACTIVATE};
    use windows::Win32::UI::Shell::{ABM_ACTIVATE, ABM_WINDOWPOSCHANGED, SHAppBarMessage};
    unsafe {
        if msg == WM_BAR {
            let owner = SYSTEM_WINDOW.load(Ordering::SeqCst);
            if owner != 0 {
                let _ = PostMessageW(Some(HWND(owner as *mut _)), WM_BAR, wp, lp);
            }
            return LRESULT(0);
        }
        if matches!(msg, WM_WINDOWPOSCHANGED | WM_ACTIVATE)
            && REGISTERED_WINDOWS.lock().unwrap_or_else(|p| p.into_inner()).contains(&(hwnd.0 as isize))
        {
            let mut request = bar_data(hwnd);
            SHAppBarMessage(if msg == WM_ACTIVATE { ABM_ACTIVATE } else { ABM_WINDOWPOSCHANGED }, &mut request);
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

thread_local! {
    static APPLYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn apply_reservation(hwnd: HWND, ctx: &mut Ctx) {
    APPLYING.set(true);
    update_monitor_bars(hwnd, ctx);
    APPLYING.set(false);
}

fn update_monitor_bars(hwnd: HWND, ctx: &mut Ctx) {
    let displays = super::monitors::displays();
    if !super::monitors::usable(&displays) { return }
    let beside = ctx.shell.mode() == ShellMode::Beside;
    let edges = MASKED_EDGES.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let primary_want = ctx.shared().want;
    let mut anchors = Vec::new();
    let mut primary_band = None;
    let mut failed = false;
    let retry_due = ctx.retry_after.is_none_or(|deadline| std::time::Instant::now() >= deadline);
    let desired = |display: &super::monitors::Display| {
        let screen = display.info.rect;
        let edge = edges.iter().find(|edge| edge.monitor == display.name && edge.screen == [screen.left, screen.top, screen.right, screen.bottom]);
        let want = if display.primary { primary_want } else { edge.and_then(|edge| edge.band_px) };
        (want, edge.map(|edge| edge.taskbar_top))
    };
    ctx.bars.retain(|bar| beside && displays.iter().any(|display| display.name == bar.name && display.info.rect == bar.screen && desired(display).0.is_some()));
    for display in displays.iter().filter(|_| beside) {
        let (want, masked_top) = desired(display);
        let screen = display.info.rect;
        let work = display.info.work;
        let mut granted = None;
        let index = ctx.bars.iter().position(|bar| bar.name == display.name);
        if want.is_some() && index.is_none() && !retry_due {
            failed = true;
        } else if want.is_some() {
            let bar = match index {
                Some(index) => Some(&mut ctx.bars[index]),
                None => match MonitorBar::create(display) {
                    Ok(bar) => { ctx.bars.push(bar); ctx.bars.last_mut() }
                    Err(error) => { log::debug!("dock: AppBar window for {}: {error}", display.name); None }
                },
            };
            if let Some(bar) = bar {
                let applied = bar.band.apply(&mut bar.api, want, Some((screen, work)), masked_top);
                granted = bar.band.granted();
                if applied == Applied::RegisterFailed {
                    failed = true;
                    ctx.bars.retain(|bar| bar.name != display.name);
                }
            } else {
                failed = true;
            }
        }
        if display.primary {
            primary_band = granted;
        }
        if granted.is_some() || masked_top.is_some() {
            let bottom = placement_bottom(screen, granted.map_or(work.bottom, |band| band.bottom), masked_top);
            anchors.push((display.name.clone(), screen, bottom));
        }
    }
    let changed = {
        let mut shared = ctx.shared();
        let changed = shared.anchors != anchors || shared.band != primary_band;
        shared.anchors = anchors;
        shared.band = primary_band;
        changed
    };
    if changed { ctx.emit(SystemEvent::LayoutChanged); }
    if !ctx.bars.iter().any(|bar| bar.band.registered()) {
        super::appbar_position::close();
        ctx.tray_at_registration = None;
    } else if ctx.tray_at_registration.is_none() {
        ctx.tray_at_registration = explorer_tray_id();
    }
    if failed && retry_due {
        ctx.register_tries = ctx.register_tries.saturating_add(1);
        if ctx.register_tries == MAX_REGISTER_TRIES {
            log::warn!("dock: Explorer declined an AppBar reservation; keeping Explorer's work area");
        }
        let delay_ms = if ctx.register_tries < MAX_REGISTER_TRIES { RETRY_MS } else { 30_000 };
        ctx.retry_after = Some(std::time::Instant::now() + Duration::from_millis(delay_ms.into()));
        unsafe { windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(hwnd), TIMER_RETRY, delay_ms, None); }
    } else if !failed {
        ctx.register_tries = 0;
        ctx.retry_after = None;
    }
}

/// Explorer's own taskbar window right now (the one of class `Shell_TrayWnd` that Explorer owns): handle, owner, the owner's start
/// time. `None` when there is none or it cannot be told. A look through the list of windows, made only when an announcement or a
/// registration needs it.
fn explorer_tray_id() -> Option<TrayId> {
    let live = rf_shellguard::win::tbwin::list_taskbar_windows().ok()?;
    live.iter().find(|w| w.class == rf_shellguard::tbmodel::PRIMARY && w.explorer && w.start != 0).map(|w| TrayId { hwnd: w.handle, pid: w.pid, start: w.start })
}

/// The 2 s tick and the taskbar announcement ask the shell watch whether the shell window is another one; the app is told when it is.
fn watch_shell(ctx: &mut Ctx, cause: Cause) {
    let now = ctx.started.elapsed().as_millis() as u64;
    if let Seen::Changed { mode, mode_changed } = ctx.shell.check(&SystemLook, now, cause) {
        log::info!("shell host: the shell window changed, mode {}{}", mode.name(), if mode_changed { " (the mode changed)" } else { "" });
        ctx.emit(SystemEvent::ShellChanged(mode));
        wake_system();
    }
}

fn run(ctx: Box<Ctx>, tx: std::sync::mpsc::Sender<Result<isize, String>>) {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetMessageW, MSG, RegisterClassExW, SetTimer, TranslateMessage, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::w;
    unsafe {
        let hinst = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                let _ = tx.send(Err(format!("module handle: {e}")));
                return;
            }
        };
        let _aware = Aware::enter();
        let bar_class = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(bar_proc), hInstance: hinst.into(), lpszClassName: w!("RustyfilesDockAppBar"), ..Default::default() };
        RegisterClassExW(&bar_class);
        let class = w!("RustyfilesDockSystem");
        let wc = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
        // a second DockSystem in the same process registers the same class again: that failing is fine
        RegisterClassExW(&wc);
        let raw = Box::into_raw(ctx);
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst.into()), Some(raw as *const _));
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(e) => {
                drop(Box::from_raw(raw));
                let _ = tx.send(Err(format!("the dock's system window: {e}")));
                return;
            }
        };
        SetTimer(Some(hwnd), TIMER_POLL, POLL_MS, None);
        SYSTEM_WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = tx.send(Ok(hwnd.0 as isize));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: windows::Win32::Foundation::HWND, msg: u32, wp: windows::Win32::Foundation::WPARAM, lp: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, KillTimer, PostQuitMessage, SetTimer, SetWindowLongPtrW, WM_CLOSE, WM_DESTROY,
        WM_DISPLAYCHANGE, WM_ENDSESSION, WM_NCCREATE, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_THEMECHANGED, WM_TIMECHANGE, WM_TIMER,
    };
    // WM_DWMCOLORIZATIONCOLORCHANGED
    const WM_DWM_COLOR: u32 = 0x0320;
    // PBT_APMRESUMEAUTOMATIC
    const PBT_RESUME: usize = 0x0012;
    const SPI_SETWORKAREA: usize = 0x002F;

    unsafe {
        if msg == WM_NCCREATE {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Ctx;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        if msg == WM_DESTROY {
            // the last message: free the state, end the loop
            let mut ctx = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            // (the band is given back: want None)
            SYSTEM_WINDOW.store(0, Ordering::SeqCst);
            ctx.bars.clear();
            ctx.shared().band = None;
            drop(ctx);
            PostQuitMessage(0);
            return LRESULT(0);
        }
        if APPLYING.get() {
            use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
            if msg == WM_SETTINGCHANGE {
                let _ = PostMessageW(Some(hwnd), WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0));
                if wp.0 == 0 && lp.0 != 0 {
                    match windows::core::PCWSTR(lp.0 as *const u16).to_string().as_deref() {
                        Ok("ImmersiveColorSet") => { let _ = PostMessageW(Some(hwnd), WM_THEMECHANGED, WPARAM(0), LPARAM(0)); }
                        Ok("intl" | "TraySettings") => { let _ = PostMessageW(Some(hwnd), WM_TIMECHANGE, WPARAM(0), LPARAM(0)); }
                        _ => {}
                    }
                }
                return LRESULT(0);
            }
            if msg == taskbar_created() || matches!(msg, WM_CLOSE | WM_ENDSESSION | WM_BAR | WM_RESERVE | WM_DISPLAYCHANGE | WM_TIMECHANGE | WM_THEMECHANGED | WM_DWM_COLOR | WM_TIMER)
                || (msg == WM_POWERBROADCAST && wp.0 == PBT_RESUME)
            {
                let _ = PostMessageW(Some(hwnd), msg, wp, LPARAM(0));
                return LRESULT(0);
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        if msg == WM_CLOSE || (msg == WM_ENDSESSION && wp.0 != 0) {
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        let ctx = &mut *ptr;
        let schedule_layout = |ctx: &mut Ctx| {
            if !ctx.layout_pending {
                ctx.layout_pending = true;
                SetTimer(Some(hwnd), TIMER_DEBOUNCE, DEBOUNCE_MS, None);
            }
        };
        if msg == taskbar_created() {
            let registered = ctx.bars.iter().any(|bar| bar.band.registered());
            let restart = announcement_is_restart(registered, ctx.tray_at_registration, if registered { explorer_tray_id() } else { None });
            if restart {
                for bar in &mut ctx.bars {
                    if bar.band.registered() { bar.band.announced(); }
                }
                ctx.tray_at_registration = None;
                ctx.register_tries = 0;
                ctx.retry_after = None;
                ctx.shared().band = None;
                apply_reservation(hwnd, ctx);
                schedule_layout(ctx);
            } else {
                log::debug!("dock: TaskbarCreated from another program; Explorer's taskbar is the same one, the band stays");
            }
            // (and the shell window is looked at: it is new, and the parts that depend on it - the desktop, the band - are told)
            watch_shell(ctx, Cause::Announced);
            return LRESULT(0);
        }
        match msg {
            WM_RESERVE => {
                apply_reservation(hwnd, ctx);
                // the host took or gave back the bottom edge (beside Explorer, or by itself with no shell: the own band): the islands are
                // placed again (from the edge, or from the work area)
                let edge = own_band();
                if edge != ctx.own_band_seen {
                    ctx.own_band_seen = edge;
                    ctx.emit(SystemEvent::LayoutChanged);
                }
                LRESULT(0)
            }
            WM_BAR => {
                // ABN_STATECHANGE 0, ABN_POSCHANGED 1: the Windows taskbar or another toolbar changed, ask again where the band may go
                // ABN_FULLSCREENAPP 2: look at the window in front now
                match wp.0 {
                    0 | 1 => {
                        schedule_layout(ctx);
                    }
                    2 => check_fullscreen(ctx),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                schedule_layout(ctx);
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                if wp.0 == SPI_SETWORKAREA {
                    schedule_layout(ctx);
                } else if wp.0 == 0 && lp.0 != 0 {
                    // a named setting: "ImmersiveColorSet" is the theme or the accent, "TraySettings" the Windows taskbar's own
                    let name = windows::core::PCWSTR(lp.0 as *const u16).to_string().unwrap_or_default();
                    match name.as_str() {
                        "ImmersiveColorSet" => ctx.emit(SystemEvent::ThemeChanged),
                        "TraySettings" => {
                            ctx.emit(SystemEvent::TimeChanged);
                            schedule_layout(ctx);
                        }
                        "intl" => ctx.emit(SystemEvent::TimeChanged),
                        "WindowMetrics" => schedule_layout(ctx),
                        _ => {}
                    }
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_THEMECHANGED | WM_DWM_COLOR => {
                ctx.emit(SystemEvent::ThemeChanged);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_TIMECHANGE => {
                ctx.emit(SystemEvent::TimeChanged);
                LRESULT(0)
            }
            WM_POWERBROADCAST => {
                if wp.0 == PBT_RESUME {
                    ctx.emit(SystemEvent::TimeChanged);
                    schedule_layout(ctx);
                }
                LRESULT(1) // TRUE: the request is granted
            }
            WM_TIMER => {
                match wp.0 {
                    TIMER_DEBOUNCE => {
                        let _ = KillTimer(Some(hwnd), TIMER_DEBOUNCE);
                        ctx.layout_pending = false;
                        // the band depends on the monitor (its size, the taskbar's place): ask again, then tell the app
                        apply_reservation(hwnd, ctx);
                        ctx.last_monitor = primary_monitor();
                        ctx.emit(SystemEvent::LayoutChanged);
                    }
                    TIMER_RETRY => {
                        let _ = KillTimer(Some(hwnd), TIMER_RETRY);
                        ctx.retry_after = None;
                        apply_reservation(hwnd, ctx);
                    }
                    TIMER_POLL => {
                        check_fullscreen(ctx);
                        ctx.ticks = ctx.ticks.wrapping_add(1);
                        // every 2 s: a DPI change does not always come with a message to a window that is not shown
                        if ctx.ticks.is_multiple_of(4) {
                            // (one GetShellWindow call; see shellhost/watch.rs)
                            watch_shell(ctx, Cause::Tick);
                            let now = primary_monitor();
                            if now != ctx.last_monitor && !ctx.layout_pending {
                                ctx.last_monitor = now;
                                schedule_layout(ctx);
                            }
                            // the other monitors (a DPI change of one of them is not told to this window): only with docks on them
                            if WATCH_ALL.load(Ordering::Relaxed) {
                                let all: Vec<MonitorInfo> = super::monitors::displays().into_iter().map(|d| d.info).collect();
                                if all != ctx.last_all {
                                    let first = ctx.last_all.is_empty();
                                    ctx.last_all = all;
                                    if !first && !ctx.layout_pending {
                                        schedule_layout(ctx);
                                    }
                                }
                            } else if !ctx.last_all.is_empty() {
                                ctx.last_all.clear();
                            }
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn check_fullscreen(ctx: &mut Ctx) {
    let now = super::fullscreen::on_primary();
    if ctx.fullscreen.swap(now, Ordering::Relaxed) != now {
        ctx.emit(SystemEvent::Fullscreen(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_primary_monitor_is_readable() {
        // read-only: this machine has a display (the suite needs a desktop session anyway)
        let m = primary_monitor().expect("a primary monitor");
        assert!(m.rect.width() > 0 && m.rect.height() > 0);
        assert!(m.rect.covers(&m.work), "{m:?}");
        assert!(m.dpi >= 96 || m.dpi > 0);
        assert!(m.scale() > 0.5);
    }

    #[test]
    fn events_are_comparable_and_small() {
        assert_eq!(SystemEvent::Fullscreen(true), SystemEvent::Fullscreen(true));
        assert_ne!(SystemEvent::Fullscreen(true), SystemEvent::Fullscreen(false));
        assert!(size_of::<SystemEvent>() <= 2);
    }
}
