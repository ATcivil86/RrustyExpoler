//! Explorer's taskbar buttons, monitor by monitor, for the dock's icon order: ONE cache for the process, and a pass over the taskbars
//! only when a notification says that the buttons can have changed.
//!
//! A pass walks each taskbar's accessibility tree (a few milliseconds per monitor, and up to the three seconds the worker is given).
//! The former 20-second loop read the same list while idle. The cache now changes only after an event that can change the buttons:
//!
//! * a taskbar button was created, removed, shown or hidden,
//! * a button was dragged to another place, reordered, or moved: [`subscribe`] watches taskbar-list events,
//! * Explorer rebuilt or moved a taskbar, or the monitor layout changed: taskbar events or the host's `SystemEvent::LayoutChanged` notify,
//! * the dock's own list changed (a pin from the menu, a drop): `own_pins` reads the cached Explorer order.
//!
//! One cache serves every dock and every caller. One worker reads all monitors, and concurrent calls take its last cached answer.
//!
//! WHAT A FAILED PASS GIVES. A pass that cannot see Explorer at all, or cannot read one taskbar's buttons, keeps the last good list
//! for that part and says so (`complete`). Another pass starts after a taskbar or monitor change, not from a retry timer.

use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, HWINEVENTHOOK, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationPropertyChangedEventHandler,
    IUIAutomationElement, IUIAutomationPropertyChangedEventHandler_Impl, IUIAutomationStructureChangedEventHandler, IUIAutomationStructureChangedEventHandler_Impl, StructureChangeType,
    StructureChangeType_ChildAdded, StructureChangeType_ChildRemoved, StructureChangeType_ChildrenBulkAdded, StructureChangeType_ChildrenBulkRemoved,
    StructureChangeType_ChildrenInvalidated, StructureChangeType_ChildrenReordered, TreeScope, TreeScope_Descendants, TreeScope_Element, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_NamePropertyId, UIA_PROPERTY_ID,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_REORDER, EVENT_OBJECT_SHOW,
    FindWindowExW, GA_PARENT, GA_ROOT, GetAncestor, GetClassNameW, GetMessageW, GetShellWindow, GetWindowRect, GetWindowThreadProcessId, KillTimer, MSG,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetTimer, TranslateMessage, DispatchMessageW, WM_NULL, WM_QUIT, WM_TIMER, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::core::{Interface, PCWSTR, Ref, implement, w};

const MONITORINFOF_PRIMARY: u32 = 1;
/// How long the worker is given for one pass before the caller takes the last good lists (a shell that is hung must not hold the
/// dock's icons).
const PASS_TIMEOUT: Duration = Duration::from_secs(3);
const UIA_CONNECTION_TIMEOUT_MS: u32 = 1000;
const UIA_TRANSACTION_TIMEOUT_MS: u32 = 1500;
const SYSTEM_LAYOUT_MESSAGE: u32 = 0x805d;
const TASK_LIST_UIA_CHANGE_MESSAGE: u32 = 0x805e;
const TASKBAR_ROOT_CHANGED_MESSAGE: u32 = 0x805f;
/// How long the taskbar's own events are collected before one read is asked for: a drag moves the buttons for as long as it lasts,
/// and Explorer makes a taskbar in several steps.
const SETTLE: Duration = Duration::from_millis(400);
thread_local! {
    static SETTLE_TIMER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
const OBJID_WINDOW_VALUE: i32 = 0;
const OBJID_CLIENT_VALUE: i32 = -4;
const CHILDID_SELF_VALUE: i32 = 0;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonitorButtons {
    pub monitor: isize,
    pub primary: bool,
    pub ids: Vec<String>,
    pub names: Vec<String>,
}

/// What a read gives: the taskbar buttons of every monitor, and whether every taskbar that was found could be read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonitorsRead {
    pub monitors: Vec<MonitorButtons>,
/// False when the current pass failed or has not caught up with a newer change; `monitors` keeps each last good list.
    pub complete: bool,
}

/// One taskbar as one pass saw it.
struct TaskbarRead {
    monitor: isize,
    primary: bool,
    /// `None` when this taskbar's buttons could not be read: the previous list for the monitor is kept.
    buttons: Option<Vec<(String, Option<String>)>>,
}

struct TaskbarPass {
    monitor_count: usize,
    secondary_taskbars_enabled: Option<bool>,
    taskbars: Vec<TaskbarRead>,
}

/// The one cache: the lists as the last pass saw them, and the invalidation counter that pass ran at.
#[derive(Default)]
struct Cache {
    monitors: Vec<MonitorButtons>,
    complete: bool,
    /// Whether a pass was made at all (a fresh process has no lists, and must not answer without walking once).
    read: bool,
    read_at: u64,
}

impl Cache {
    /// Whether a pass is needed because none has run or a newer button event arrived.
    fn stale(&self, generation: u64) -> bool {
        !self.read || self.read_at != generation
    }

    fn snapshot(&self) -> MonitorsRead {
        MonitorsRead { monitors: self.monitors.clone(), complete: self.complete }
    }

    fn snapshot_for(&self, generation: u64) -> MonitorsRead {
        let mut snapshot = self.snapshot();
        snapshot.complete &= !self.stale(generation);
        snapshot
    }

    /// Takes one pass: the new lists for the taskbars that were read, the last good ones for those that were not. A pass that saw no
    /// taskbar at all (Explorer is restarting) replaces nothing.
    fn begin(&mut self, generation: u64) {
        self.read = true;
        self.read_at = generation;
        self.complete = false;
    }

    fn publish_monitor(&mut self, generation: u64, read: &TaskbarRead) {
        self.read = true;
        self.read_at = generation;
        self.complete = false;
        let previous = self.monitors.iter().find(|known| known.monitor == read.monitor);
        let (ids, names) = match &read.buttons {
            Some(buttons) => {
                let mut ids = Vec::with_capacity(buttons.len());
                let mut names = Vec::with_capacity(buttons.len());
                for (id, name) in buttons {
                    let previous_name = previous.and_then(|known| {
                        known.ids.iter().position(|known_id| known_id.eq_ignore_ascii_case(id)).and_then(|index| known.names.get(index)).cloned()
                    });
                    ids.push(id.clone());
                    names.push(name.clone().or(previous_name).unwrap_or_default());
                }
                (ids, names)
            }
            None => previous.map_or_else(|| (Vec::new(), Vec::new()), |known| (known.ids.clone(), known.names.clone())),
        };
        let monitor = MonitorButtons { monitor: read.monitor, primary: read.primary, ids, names };
        match self.monitors.iter().position(|known| known.monitor == read.monitor) {
            Some(index) => self.monitors[index] = monitor,
            None => self.monitors.push(monitor),
        }
    }

    fn finish(&mut self, generation: u64, pass: &TaskbarPass) -> MonitorsRead {
        self.read = true;
        self.read_at = generation;
        let secondary_disabled = pass.secondary_taskbars_enabled == Some(false);
        let expected_count = expected_taskbar_count(pass.monitor_count, pass.secondary_taskbars_enabled);
        let has_primary = pass.monitor_count == 0 || pass.taskbars.iter().any(|taskbar| taskbar.primary);
        let complete = pass.taskbars.len() == expected_count && pass.taskbars.iter().all(|taskbar| taskbar.buttons.is_some()) && (!secondary_disabled || has_primary);
        if secondary_disabled {
            self.monitors.retain(|known| known.primary);
        } else if complete {
            let seen_monitors: HashSet<isize> = pass.taskbars.iter().map(|taskbar| taskbar.monitor).collect();
            self.monitors.retain(|known| seen_monitors.contains(&known.monitor));
        }
        self.complete = complete;
        self.snapshot()
    }

    fn fail(&mut self, generation: u64) -> MonitorsRead {
        self.begin(generation);
        self.snapshot()
    }

    #[cfg(test)]
    fn store(&mut self, generation: u64, pass: Option<TaskbarPass>) -> MonitorsRead {
        let Some(pass) = pass else {
            return self.fail(generation);
        };
        self.begin(generation);
        for taskbar in &pass.taskbars {
            self.publish_monitor(generation, taskbar);
        }
        self.finish(generation, &pass)
    }
}

fn expected_taskbar_count(monitor_count: usize, secondary_taskbars_enabled: Option<bool>) -> usize {
    if monitor_count == 0 {
        0
    } else if secondary_taskbars_enabled == Some(false) {
        1
    } else {
        monitor_count
    }
}

fn needs_worker_notification(caller_timed_out: bool, generation_changed: bool) -> bool {
    caller_timed_out || generation_changed
}

/// The cache as it stands.
static CACHE: Mutex<Cache> = Mutex::new(Cache { monitors: Vec::new(), complete: false, read: false, read_at: 0 });
/// Counts the notifications that can change the buttons. A pass stores the number it ran at, so a change that comes while it runs
/// makes the next read walk again.
static GENERATION: AtomicU64 = AtomicU64::new(0);
static READING: ReadGate = ReadGate::new();

struct ReadGate(AtomicBool);

impl ReadGate {
    const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    fn acquire(&self) -> Option<ReadPermit<'_>> {
        self.0.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| ReadPermit(self))
    }
}

struct ReadPermit<'a>(&'a ReadGate);

impl Drop for ReadPermit<'_> {
    fn drop(&mut self) {
        self.0.0.store(false, Ordering::Release);
    }
}

/// The taskbar buttons of every monitor, from the cache: a pass only when something that can change them was seen since the last one.
/// Waits up to [`PASS_TIMEOUT`] for a shared worker: call it from a worker thread.
pub fn read_monitors() -> MonitorsRead {
    let generation = GENERATION.load(Ordering::Acquire);
    {
        let cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
        if !cache.stale(generation) {
            return cache.snapshot();
        }
    }
    let Some(permit) = READING.acquire() else {
        return CACHE.lock().unwrap_or_else(|poison| poison.into_inner()).snapshot_for(GENERATION.load(Ordering::Acquire));
    };
    let generation = GENERATION.load(Ordering::Acquire);
    {
        let cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
        if !cache.stale(generation) {
            drop(permit);
            return cache.snapshot();
        }
    }
    let (send, receive) = mpsc::sync_channel::<()>(1);
    let worker = std::thread::Builder::new().name("dock-explorer-buttons".into()).spawn(move || {
        let _permit = permit;
        let _ = std::panic::catch_unwind(|| read_pass(generation)).unwrap_or_else(|_| CACHE.lock().unwrap_or_else(|poison| poison.into_inner()).fail(generation));
        let changed_during_read = GENERATION.load(Ordering::Acquire) != generation;
        drop(_permit);
        let caller_timed_out = send.send(()).is_err();
        if needs_worker_notification(caller_timed_out, changed_during_read) {
            notify();
        }
    });
    if worker.is_err() {
        return CACHE.lock().unwrap_or_else(|poison| poison.into_inner()).snapshot_for(GENERATION.load(Ordering::Acquire));
    }
    if receive.recv_timeout(PASS_TIMEOUT).is_err() {
        drop(receive);
    }
    CACHE.lock().unwrap_or_else(|poison| poison.into_inner()).snapshot_for(GENERATION.load(Ordering::Acquire))
}

/// One read of the cache, with the pass handed in so that it can be counted (and tested) without Windows.
#[cfg(test)]
fn cached_read(cache: &mut Cache, generation: u64, pass: impl Fn() -> Option<TaskbarPass>) -> MonitorsRead {
    if !cache.stale(generation) {
        return cache.snapshot();
    }
    cache.store(generation, pass())
}

/// Something that can change the taskbar buttons was seen: the next read walks them again. The subscribers are not told (the caller
/// that knows the dock must draw again asks for that itself); the taskbar watch uses [`notify`] as well.
pub fn invalidate() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Tells `on_change` whenever Explorer's taskbar buttons can have changed and starts the one event hook thread.
/// Later calls replace the listener or restart the thread if it has stopped.
pub fn subscribe(on_change: impl Fn() + Send + Sync + 'static) {
    *LISTENER.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(Arc::new(on_change));
    refresh_watch();
    let _ = layout_signature_changed();
}

type Listener = Arc<dyn Fn() + Send + Sync>;

static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

struct WatchThread {
    explorer_pid: u32,
    thread_id: u32,
    thread: JoinHandle<()>,
}

static WATCH: OnceLock<Mutex<Option<WatchThread>>> = OnceLock::new();

pub fn refresh_after_system_event() -> bool {
    let explorer_restarted = refresh_watch();
    let layout_changed = layout_signature_changed();
    explorer_restarted || layout_changed
}

pub fn schedule_system_layout_change() {
    schedule_settled_change(SYSTEM_LAYOUT_MESSAGE);
}

pub fn schedule_task_list_change() {
    schedule_settled_change(TASK_LIST_UIA_CHANGE_MESSAGE);
}

fn schedule_settled_change(message: u32) {
    refresh_watch();
    let thread_id = WATCH.get().and_then(|watch| {
        watch.lock().unwrap_or_else(|poison| poison.into_inner()).as_ref().map(|watch| watch.thread_id)
    });
    if thread_id.is_some_and(|thread_id| unsafe { PostThreadMessageW(thread_id, message, WPARAM(0), LPARAM(0)) }.is_ok()) {
        return;
    }
    taskbar_changed();
}

fn refresh_watch() -> bool {
    let Some(explorer_pid) = explorer_process_id() else {
        return false;
    };
    let watch = WATCH.get_or_init(|| Mutex::new(None));
    let mut watch = watch.lock().unwrap_or_else(|poison| poison.into_inner());
    if watch.as_ref().is_some_and(|watch| !watch.thread.is_finished() && watch.explorer_pid == explorer_pid) {
        return false;
    }
    if let Some(watch) = watch.take() {
        unsafe {
            let _ = PostThreadMessageW(watch.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        let _ = watch.thread.join();
        clear_event_windows();
    }
    match start_watch(explorer_pid) {
        Ok(watch_thread) => {
            *watch = Some(watch_thread);
            true
        }
        Err(error) => {
            log::warn!("dock: cannot watch Explorer's taskbar buttons: {error:#}");
            false
        }
    }
}

fn explorer_process_id() -> Option<u32> {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return None;
        }
        let mut process_id = 0;
        (GetWindowThreadProcessId(shell, Some(&mut process_id)) != 0 && process_id != 0).then_some(process_id)
    }
}

type DisplayLayoutSignature = (Vec<(String, isize, i32, i32, i32, i32, u32, bool)>, Option<bool>);

fn layout_signature_changed() -> bool {
    static LAST_LAYOUT: OnceLock<Mutex<Option<DisplayLayoutSignature>>> = OnceLock::new();
    let displays: Vec<_> = super::monitors::displays()
        .into_iter()
        .map(|display| {
            (
                display.name,
                display.info.handle,
                display.info.rect.left,
                display.info.rect.top,
                display.info.rect.right,
                display.info.rect.bottom,
                display.info.dpi,
                display.primary,
            )
        })
        .collect();
    if displays.is_empty() {
        return false;
    }
    let display_signature = (displays, secondary_taskbars_enabled());
    let last_layout = LAST_LAYOUT.get_or_init(|| Mutex::new(None));
    let mut last_layout = last_layout.lock().unwrap_or_else(|poison| poison.into_inner());
    let changed = display_signatures_changed(last_layout.as_ref(), &display_signature);
    if changed {
        *last_layout = Some(display_signature);
    }
    changed
}

fn display_signatures_changed(previous: Option<&DisplayLayoutSignature>, current: &DisplayLayoutSignature) -> bool {
    previous.is_none_or(|last| last != current)
}

fn notify() {
    let listener = LISTENER.lock().unwrap_or_else(|poison| poison.into_inner()).clone();
    if let Some(listener) = listener {
        listener();
    }
}

/// The taskbar's buttons are not what they were: the cache is out of date and the islands are told to read again.
fn taskbar_changed() {
    invalidate();
    notify();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskbarEventArea {
    Root,
    List,
    Unrelated,
}

static TASKBAR_EVENT_WINDOWS: OnceLock<Mutex<HashMap<isize, TaskbarEventArea>>> = OnceLock::new();

fn remember_event_window(window: HWND, area: TaskbarEventArea) {
    TASKBAR_EVENT_WINDOWS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|poison| poison.into_inner()).insert(window.0 as isize, area);
}

fn take_destroyed_event_area(window: isize) -> Option<TaskbarEventArea> {
    TASKBAR_EVENT_WINDOWS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|poison| poison.into_inner()).remove(&window)
}

fn event_is_relevant(event: u32, area: TaskbarEventArea, object: i32, child: i32) -> bool {
    match area {
        TaskbarEventArea::Root => {
            object == OBJID_WINDOW_VALUE
                && child == CHILDID_SELF_VALUE
                && matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE | EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_SHOW)
        }
        TaskbarEventArea::List => {
            matches!(object, OBJID_WINDOW_VALUE | OBJID_CLIENT_VALUE)
                && matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE | EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_REORDER | EVENT_OBJECT_SHOW)
        }
        TaskbarEventArea::Unrelated => false,
    }
}

fn event_requires_tasklist_rebind(event: u32, area: TaskbarEventArea) -> bool {
    match area {
        TaskbarEventArea::Root => matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE | EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_SHOW),
        TaskbarEventArea::List => matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY),
        TaskbarEventArea::Unrelated => false,
    }
}

fn structure_change_can_affect_buttons(change: StructureChangeType) -> bool {
    matches!(
        change,
        StructureChangeType_ChildAdded
            | StructureChangeType_ChildRemoved
            | StructureChangeType_ChildrenInvalidated
            | StructureChangeType_ChildrenBulkAdded
            | StructureChangeType_ChildrenBulkRemoved
            | StructureChangeType_ChildrenReordered
    )
}

fn property_change_can_affect_button_order(property: UIA_PROPERTY_ID) -> bool {
    property == UIA_BoundingRectanglePropertyId
}

fn post_taskbar_signal(thread_id: u32) {
    if unsafe { PostThreadMessageW(thread_id, TASK_LIST_UIA_CHANGE_MESSAGE, WPARAM(0), LPARAM(0)) }.is_err() {
        taskbar_changed();
    }
}

#[implement(IUIAutomationStructureChangedEventHandler)]
struct TaskbarStructureSignal {
    thread_id: u32,
}

#[allow(non_snake_case)]
impl IUIAutomationStructureChangedEventHandler_Impl for TaskbarStructureSignal_Impl {
    fn HandleStructureChangedEvent(
        &self,
        _sender: Ref<IUIAutomationElement>,
        change: StructureChangeType,
        _runtime_id: *const windows::Win32::System::Com::SAFEARRAY,
    ) -> windows::core::Result<()> {
        if structure_change_can_affect_buttons(change) {
            post_taskbar_signal(self.thread_id);
        }
        Ok(())
    }
}

#[implement(IUIAutomationPropertyChangedEventHandler)]
struct TaskbarBoundsSignal {
    thread_id: u32,
}

#[allow(non_snake_case)]
impl IUIAutomationPropertyChangedEventHandler_Impl for TaskbarBoundsSignal_Impl {
    fn HandlePropertyChangedEvent(
        &self,
        _sender: Ref<IUIAutomationElement>,
        property: UIA_PROPERTY_ID,
        _value: &VARIANT,
    ) -> windows::core::Result<()> {
        if property_change_can_affect_button_order(property) {
            post_taskbar_signal(self.thread_id);
        }
        Ok(())
    }
}

struct TaskListUiaSubscription {
    root: IUIAutomationElement,
    structure_handler: IUIAutomationStructureChangedEventHandler,
    bounds_handler: IUIAutomationPropertyChangedEventHandler,
    structure_registered: bool,
    bounds_registered: bool,
}

struct TaskListUiaWatch {
    automation: IUIAutomation,
    subscriptions: Vec<TaskListUiaSubscription>,
}

impl Drop for TaskListUiaWatch {
    fn drop(&mut self) {
        for subscription in &self.subscriptions {
            unsafe {
                if subscription.structure_registered {
                    let _ = self.automation.RemoveStructureChangedEventHandler(&subscription.root, &subscription.structure_handler);
                }
                if subscription.bounds_registered {
                    let _ = self.automation.RemovePropertyChangedEventHandler(&subscription.root, &subscription.bounds_handler);
                }
            }
        }
    }
}

fn start_tasklist_uia_watch(thread_id: u32) -> Option<TaskListUiaWatch> {
    let automation: IUIAutomation = unsafe {
        CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
    }
    .ok()?;
    if let Ok(automation2) = automation.cast::<IUIAutomation2>() {
        unsafe {
            let _ = automation2.SetConnectionTimeout(UIA_CONNECTION_TIMEOUT_MS);
            let _ = automation2.SetTransactionTimeout(UIA_TRANSACTION_TIMEOUT_MS);
        }
    }
    let mut subscriptions = Vec::new();
    for taskbar in explorer_taskbars() {
        let Some(root) = taskbar_list_root(&automation, taskbar.window) else {
            continue;
        };
        let task_list_scope = TreeScope(TreeScope_Descendants.0 | TreeScope_Element.0);
        let structure_handler: IUIAutomationStructureChangedEventHandler = TaskbarStructureSignal { thread_id }.into();
        let bounds_handler: IUIAutomationPropertyChangedEventHandler = TaskbarBoundsSignal { thread_id }.into();
        let structure_registered = unsafe {
            automation.AddStructureChangedEventHandler(&root, task_list_scope, None::<&IUIAutomationCacheRequest>, &structure_handler)
        }
        .is_ok();
        let bounds_registered = unsafe {
            automation.AddPropertyChangedEventHandlerNativeArray(
                &root,
                task_list_scope,
                None::<&IUIAutomationCacheRequest>,
                &bounds_handler,
                &[UIA_BoundingRectanglePropertyId],
            )
        }
        .is_ok();
        if structure_registered || bounds_registered {
            subscriptions.push(TaskListUiaSubscription { root, structure_handler, bounds_handler, structure_registered, bounds_registered });
        }
    }
    if subscriptions.is_empty() {
        log::debug!("dock: Explorer's task lists did not accept UI Automation change handlers");
        return None;
    }
    Some(TaskListUiaWatch { automation, subscriptions })
}

fn start_watch(explorer_pid: u32) -> anyhow::Result<WatchThread> {
    use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent};
    let (thread_id_tx, thread_id_rx) = mpsc::channel();
    let thread = std::thread::Builder::new().name("rf-dock-taskbar-buttons".into()).spawn(move || {
        let thread_id = unsafe { GetCurrentThreadId() };
        let mut startup_message = MSG::default();
        unsafe {
            let _ = PeekMessageW(&mut startup_message, None, WM_NULL, WM_NULL, PM_NOREMOVE);
        }
        let _ = thread_id_tx.send(thread_id);
        let events = [EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_REORDER, EVENT_OBJECT_SHOW];
        let hooks: Vec<_> = events
            .into_iter()
            .map(|event| unsafe { SetWinEventHook(event, event, None, Some(on_taskbar_event), explorer_pid, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) })
            .collect();
        if hooks.iter().all(|hook| hook.is_invalid()) {
            log::warn!("dock: Explorer taskbar WinEvent hooks failed; UI Automation events remain enabled");
        } else if hooks.iter().any(|hook| hook.is_invalid()) {
            log::warn!("dock: some Explorer taskbar events could not be watched");
        }
        let com_initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        let _apartment = com_initialized.then_some(ComApartment);
        let mut uia_watch = if com_initialized {
            start_tasklist_uia_watch(thread_id)
        } else {
            log::debug!("dock: the taskbar event thread could not initialize COM for UI Automation");
            None
        };
        let mut rebind_tasklist_watch = false;
        let mut message = MSG::default();
        unsafe {
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                if message.message == WM_TIMER && consume_settle_timer(message.wParam.0) {
                    if std::mem::take(&mut rebind_tasklist_watch) && com_initialized {
                        drop(uia_watch.take());
                        uia_watch = start_tasklist_uia_watch(thread_id);
                    }
                    taskbar_changed();
                    continue;
                }
                if message.message == SYSTEM_LAYOUT_MESSAGE || message.message == TASKBAR_ROOT_CHANGED_MESSAGE {
                    rebind_tasklist_watch = true;
                    if arm_settle_timer() == 0 {
                        if std::mem::take(&mut rebind_tasklist_watch) && com_initialized {
                            drop(uia_watch.take());
                            uia_watch = start_tasklist_uia_watch(thread_id);
                        }
                        taskbar_changed();
                    }
                    continue;
                }
                if message.message == TASK_LIST_UIA_CHANGE_MESSAGE {
                    if arm_settle_timer() == 0 {
                        taskbar_changed();
                    }
                    continue;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            consume_settle_timer(SETTLE_TIMER.get());
            for hook in hooks {
                if !hook.is_invalid() {
                    let _ = UnhookWinEvent(hook);
                }
            }
        }
    })?;
    let thread_id = thread_id_rx.recv()?;
    Ok(WatchThread { explorer_pid, thread_id, thread })
}

unsafe extern "system" fn on_taskbar_event(_hook: HWINEVENTHOOK, event: u32, window: HWND, object: i32, child: i32, _thread: u32, _time: u32) {
    let area = event_area(window, event);
    if !event_is_relevant(event, area, object, child) {
        return;
    }
    if event_requires_tasklist_rebind(event, area) {
        if unsafe { PostThreadMessageW(GetCurrentThreadId(), TASKBAR_ROOT_CHANGED_MESSAGE, WPARAM(0), LPARAM(0)) }.is_ok() {
            return;
        }
    }
    if arm_settle_timer() == 0 {
        taskbar_changed();
    }
}

fn arm_settle_timer() -> usize {
    let active = SETTLE_TIMER.get();
    let timer = unsafe { SetTimer(None, active, SETTLE.as_millis() as u32, None) };
    if timer == 0 {
        consume_settle_timer(active);
    } else {
        SETTLE_TIMER.set(timer);
    }
    timer
}

fn consume_settle_timer(timer: usize) -> bool {
    if timer == 0 || timer != SETTLE_TIMER.get() {
        return false;
    }
    let _ = unsafe { KillTimer(None, timer) };
    SETTLE_TIMER.set(0);
    true
}

fn event_area(window: HWND, event: u32) -> TaskbarEventArea {
    static ROOT_NAMES: OnceLock<[Vec<u16>; 2]> = OnceLock::new();
    static LIST_NAME: OnceLock<Vec<u16>> = OnceLock::new();
    let root_names = ROOT_NAMES.get_or_init(|| ["Shell_TrayWnd".encode_utf16().collect(), "Shell_SecondaryTrayWnd".encode_utf16().collect()]);
    let list_name = LIST_NAME.get_or_init(|| "Windows.UI.Composition.DesktopWindowContentBridge".encode_utf16().collect());
    if event == EVENT_OBJECT_DESTROY && let Some(area) = take_destroyed_event_area(window.0 as isize) {
        return area;
    }
    if window.is_invalid() {
        return TaskbarEventArea::Unrelated;
    }
    let root = unsafe { GetAncestor(window, GA_ROOT) };
    if root.is_invalid() || !class_name_matches(root, root_names) {
        return TaskbarEventArea::Unrelated;
    }
    remember_event_window(root, TaskbarEventArea::Root);
    if window == root {
        return TaskbarEventArea::Root;
    }
    let mut current = window;
    while current != root {
        if class_name_matches(current, std::slice::from_ref(list_name)) {
            remember_event_window(window, TaskbarEventArea::List);
            return TaskbarEventArea::List;
        }
        let parent = unsafe { GetAncestor(current, GA_PARENT) };
        if parent.is_invalid() || parent == current {
            return TaskbarEventArea::Unrelated;
        }
        current = parent;
    }
    TaskbarEventArea::Unrelated
}

fn clear_event_windows() {
    TASKBAR_EVENT_WINDOWS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|poison| poison.into_inner()).clear();
}

fn class_name_matches(window: HWND, names: &[Vec<u16>]) -> bool {
    let mut buffer = [0u16; 128];
    let length = unsafe { GetClassNameW(window, &mut buffer) } as usize;
    names.iter().any(|name| name.len() == length && name[..] == buffer[..length])
}

fn read_pass(generation: u64) -> MonitorsRead {
    let monitor_count = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CMONITORS).max(0) as usize
    };
    let secondary_taskbars_enabled = secondary_taskbars_enabled();
    let explorer_taskbars = explorer_taskbars();
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return publish_unreadable_pass(generation, monitor_count, secondary_taskbars_enabled, explorer_taskbars);
    }
    let _apartment = ComApartment;
    let automation: IUIAutomation = match unsafe {
        CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
    } {
        Ok(automation) => automation,
        Err(_) => return publish_unreadable_pass(generation, monitor_count, secondary_taskbars_enabled, explorer_taskbars),
    };
    if let Ok(automation2) = automation.cast::<IUIAutomation2>() {
        unsafe {
            let _ = automation2.SetConnectionTimeout(UIA_CONNECTION_TIMEOUT_MS);
            let _ = automation2.SetTransactionTimeout(UIA_TRANSACTION_TIMEOUT_MS);
        }
    }
    let mut pass = TaskbarPass { monitor_count, secondary_taskbars_enabled, taskbars: Vec::with_capacity(explorer_taskbars.len()) };
    CACHE.lock().unwrap_or_else(|poison| poison.into_inner()).begin(generation);
    for taskbar in explorer_taskbars {
        let taskbar_read = TaskbarRead {
            monitor: taskbar.monitor,
            primary: taskbar.primary,
            buttons: taskbar_buttons(&automation, taskbar.window, taskbar.taskbar_bounds),
        };
        CACHE.lock().unwrap_or_else(|poison| poison.into_inner()).publish_monitor(generation, &taskbar_read);
        pass.taskbars.push(taskbar_read);
    }
    CACHE.lock().unwrap_or_else(|poison| poison.into_inner()).finish(generation, &pass)
}

fn publish_unreadable_pass(
    generation: u64,
    monitor_count: usize,
    secondary_taskbars_enabled: Option<bool>,
    explorer_taskbars: Vec<ExplorerTaskbar>,
) -> MonitorsRead {
    let pass = TaskbarPass {
        monitor_count,
        secondary_taskbars_enabled,
        taskbars: explorer_taskbars
            .into_iter()
            .map(|taskbar| TaskbarRead { monitor: taskbar.monitor, primary: taskbar.primary, buttons: None })
            .collect(),
    };
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    cache.begin(generation);
    for taskbar in &pass.taskbars {
        cache.publish_monitor(generation, taskbar);
    }
    cache.finish(generation, &pass)
}

fn secondary_taskbars_enabled() -> Option<bool> {
    if registry_dword(
        w!(r"Software\Policies\Microsoft\Windows\Explorer"),
        w!("TaskbarNoMultimon"),
    ) == Some(1)
    {
        return Some(false);
    }
    let advanced = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced");
    if let Some(enabled) = registry_dword(advanced, w!("MMTaskbarEnabled")) {
        return Some(enabled != 0);
    }
    registry_string(w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\MMTaskbarEnabled"), w!("SystemSettings_DesktopTaskbar_MultiMon"))
        .or_else(|| registry_string(w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\MMTaskbarEnabled"), w!("SystemSettings_Taskbar_MultiMon")))
        .and_then(|enabled| match enabled.as_str() {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        })
}

fn registry_dword(subkey: PCWSTR, value: PCWSTR) -> Option<u32> {
    let mut enabled = 0u32;
    let mut value_size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, subkey, value, RRF_RT_REG_DWORD, None, Some((&mut enabled as *mut u32).cast()), Some(&mut value_size))
    };
    (status == windows::Win32::Foundation::ERROR_SUCCESS).then_some(enabled)
}

fn registry_string(subkey: PCWSTR, value: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 8];
    let mut value_size = size_of::<[u16; 8]>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut value_size),
        )
    };
    if status != windows::Win32::Foundation::ERROR_SUCCESS {
        return None;
    }
    let character_count = (value_size as usize / size_of::<u16>()).min(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..character_count]).trim_end_matches('\0').to_owned())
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
                remember_event_window(window, TaskbarEventArea::Root);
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

fn taskbar_list_root(automation: &IUIAutomation, taskbar: HWND) -> Option<IUIAutomationElement> {
    unsafe {
        let bridge = FindWindowExW(Some(taskbar), None, w!("Windows.UI.Composition.DesktopWindowContentBridge"), PCWSTR::null()).ok()?;
        remember_event_window(bridge, TaskbarEventArea::List);
        automation.ElementFromHandle(bridge).ok()
    }
}

/// The buttons of one taskbar in their own order: `None` when the taskbar's element tree could not be read (the previous list is kept
/// for it). A single button that cannot be read is left out; the rest of the bar is still good.
fn taskbar_buttons(automation: &IUIAutomation, taskbar: HWND, bounds: RECT) -> Option<Vec<(String, Option<String>)>> {
    unsafe {
        let condition = automation.CreatePropertyCondition(UIA_ClassNamePropertyId, &VARIANT::from("Taskbar.TaskListButtonAutomationPeer")).ok()?;
        let cache = automation.CreateCacheRequest().ok()?;
        cache.AddProperty(UIA_AutomationIdPropertyId).ok()?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
        let names_cached = cache.AddProperty(UIA_NamePropertyId).is_ok();
        let root = taskbar_list_root(automation, taskbar)?;
        let buttons = root.FindAllBuildCache(TreeScope_Descendants, &condition, &cache).ok()?;
        let vertical = bounds.bottom - bounds.top > bounds.right - bounds.left;
        let mut entries = Vec::new();
        for index in 0..buttons.Length().ok()? {
            let button = buttons.GetElement(index).ok()?;
            let raw_id = button.CachedAutomationId().ok()?;
            let id = app_id(&raw_id.to_string())?;
            let button_bounds = button.CachedBoundingRectangle().ok()?;
            if button_bounds.right <= button_bounds.left || button_bounds.bottom <= button_bounds.top {
                return None;
            }
            let name = if names_cached { button.CachedName().ok().map(|caption| application_name(&caption.to_string())) } else { None };
            entries.push((if vertical { button_bounds.top } else { button_bounds.left }, id, name));
        }
        entries.sort_by_key(|(position, ..)| *position);
        let mut seen_ids = HashSet::new();
        Some(entries.into_iter().filter_map(|(_, id, name)| seen_ids.insert(id.to_lowercase()).then_some((id, name))).collect())
    }
}

fn app_id(raw: &str) -> Option<String> {
    let (prefix, id) = raw.trim().split_once(':')?;
    let id = id.trim();
    (prefix.eq_ignore_ascii_case("Appid") && !id.is_empty()).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_uses_one_timer_and_recognizes_the_id_windows_delivers() {
        use std::time::Instant;
        use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, PM_REMOVE};
        let timer = arm_settle_timer();
        assert_ne!(timer, 0);
        assert_eq!(arm_settle_timer(), timer);
        let until = Instant::now() + Duration::from_secs(3);
        let mut message = MSG::default();
        let mut delivered = false;
        while Instant::now() < until {
            if unsafe { PeekMessageW(&mut message, None, WM_TIMER, WM_TIMER, PM_REMOVE).as_bool() }
                && consume_settle_timer(message.wParam.0)
            {
                delivered = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        consume_settle_timer(timer);
        assert!(delivered);
        assert!(!consume_settle_timer(timer));
    }

    fn taskbar_pass(monitor_count: usize, taskbars: Vec<TaskbarRead>) -> TaskbarPass {
        TaskbarPass { monitor_count, secondary_taskbars_enabled: Some(true), taskbars }
    }

    fn taskbar_pass_with_secondary_setting(monitor_count: usize, secondary_taskbars_enabled: Option<bool>, taskbars: Vec<TaskbarRead>) -> TaskbarPass {
        TaskbarPass { monitor_count, secondary_taskbars_enabled, taskbars }
    }

    fn read_with(monitor: isize, ids: &[&str]) -> TaskbarRead {
        let buttons = ids.iter().map(|id| ((*id).to_owned(), Some(id.to_lowercase()))).collect();
        TaskbarRead { monitor, primary: monitor == 1, buttons: Some(buttons) }
    }

    fn unreadable(monitor: isize) -> TaskbarRead {
        TaskbarRead { monitor, primary: monitor == 1, buttons: None }
    }

    #[test]
    fn a_read_nothing_changed_does_not_walk_the_taskbars_again() {
        let mut cache = Cache::default();
        let passes = std::cell::Cell::new(0u32);
        let pass = || {
            passes.set(passes.get() + 1);
            Some(taskbar_pass(1, vec![read_with(1, &["a", "b"])]))
        };
        let first = cached_read(&mut cache, 7, &pass);
        assert!(first.complete);
        assert_eq!(first.monitors[0].ids, vec!["a", "b"]);
        let second = cached_read(&mut cache, 7, &pass);
        assert_eq!(passes.get(), 1, "nothing was seen: no second walk");
        assert_eq!(second.monitors, first.monitors);
    }

    #[test]
    fn a_change_makes_the_next_read_walk_again() {
        let mut cache = Cache::default();
        let passes = std::cell::Cell::new(0u32);
        let pass = || {
            let n = passes.get() + 1;
            passes.set(n);
            Some(taskbar_pass(1, vec![read_with(1, &[if n == 1 { "a" } else { "b" }])]))
        };
        cached_read(&mut cache, 7, &pass);
        let after = cached_read(&mut cache, 8, &pass);
        assert_eq!(passes.get(), 2, "the notification made the cache out of date");
        assert_eq!(after.monitors[0].ids, vec!["b"]);
    }

    #[test]
    fn a_timed_out_change_keeps_old_lists_marked_incomplete() {
        let mut cache = Cache::default();
        cached_read(&mut cache, 7, || Some(taskbar_pass(1, vec![read_with(1, &["a"])])));
        let stale = cache.snapshot_for(8);
        assert!(!stale.complete);
        assert_eq!(stale.monitors[0].ids, vec!["a"]);
    }

    #[test]
    fn a_partial_read_does_not_repeat_until_a_real_change() {
        let mut cache = Cache::default();
        let passes = std::cell::Cell::new(0u32);
        let pass = || {
            passes.set(passes.get() + 1);
            Some(taskbar_pass(1, vec![unreadable(1)]))
        };
        let partial = cached_read(&mut cache, 7, &pass);
        assert!(!partial.complete);
        let idle = cached_read(&mut cache, 7, &pass);
        assert!(!idle.complete);
        assert_eq!(passes.get(), 1, "an error alone does not start another UIA pass");
        cached_read(&mut cache, 8, &pass);
        assert_eq!(passes.get(), 2, "a taskbar change allows another pass");
    }

    #[test]
    fn a_taskbar_that_could_not_be_read_keeps_its_last_buttons() {
        let mut cache = Cache::default();
        cached_read(&mut cache, 1, || Some(taskbar_pass(2, vec![read_with(1, &["a"]), read_with(2, &["b"])])));
        let partial = cached_read(&mut cache, 2, || Some(taskbar_pass(2, vec![read_with(1, &["a", "c"]), unreadable(2)])));
        assert!(!partial.complete, "the pass is incomplete");
        assert_eq!(partial.monitors[0].ids, vec!["a", "c"], "the taskbar that was read is new");
        assert_eq!(partial.monitors[1].ids, vec!["b"], "the taskbar that failed keeps what was known");
        let retried = cached_read(&mut cache, 3, || Some(taskbar_pass(2, vec![read_with(1, &["a", "c"]), read_with(2, &["b", "d"])])));
        assert!(retried.complete);
        assert_eq!(retried.monitors[1].ids, vec!["b", "d"], "the retry replaces it");
    }

    #[test]
    fn a_pass_that_sees_no_taskbar_or_fails_keeps_the_last_lists() {
        let mut cache = Cache::default();
        cached_read(&mut cache, 1, || Some(taskbar_pass(2, vec![read_with(1, &["a"]), read_with(2, &["b"])])));
        let restarting = cached_read(&mut cache, 2, || Some(taskbar_pass(2, Vec::new())));
        assert!(!restarting.complete);
        assert_eq!(restarting.monitors.len(), 2, "Explorer is restarting: the dock keeps its order");
        let failed = cached_read(&mut cache, 3, || None);
        assert!(!failed.complete);
        assert_eq!(failed.monitors, restarting.monitors);
    }

    #[test]
    fn a_taskbar_never_read_has_no_buttons_and_does_not_lose_the_others() {
        let mut cache = Cache::default();
        let first = cached_read(&mut cache, 1, || Some(taskbar_pass(1, vec![unreadable(1)])));
        assert!(!first.complete);
        assert_eq!(first.monitors.len(), 1);
        assert!(first.monitors[0].ids.is_empty(), "a monitor whose taskbar was never read has no list, not another monitor's");
    }

    #[test]
    fn a_missing_taskbar_keeps_its_own_previous_monitor_order() {
        let mut cache = Cache::default();
        cached_read(&mut cache, 1, || Some(taskbar_pass(2, vec![read_with(1, &["a"]), read_with(2, &["b"])])));
        let restarting = cached_read(&mut cache, 2, || Some(taskbar_pass(2, vec![read_with(1, &["a", "c"])])));
        assert!(!restarting.complete);
        assert_eq!(restarting.monitors[0].ids, vec!["a", "c"]);
        assert_eq!(restarting.monitors[1].ids, vec!["b"]);
    }

    #[test]
    fn a_successful_monitor_is_visible_while_its_neighbor_is_still_being_read() {
        let mut cache = Cache::default();
        cached_read(&mut cache, 1, || Some(taskbar_pass(2, vec![read_with(1, &["a"]), read_with(2, &["b"])])));
        cache.begin(2);
        cache.publish_monitor(2, &read_with(1, &["a", "c"]));
        let partial = cache.snapshot_for(2);
        assert!(!partial.complete);
        assert_eq!(partial.monitors.iter().find(|monitor| monitor.monitor == 1).unwrap().ids, vec!["a", "c"]);
        assert_eq!(partial.monitors.iter().find(|monitor| monitor.monitor == 2).unwrap().ids, vec!["b"]);
    }

    #[test]
    fn a_disabled_secondary_taskbar_drops_its_old_order_even_if_the_primary_read_fails() {
        let mut cache = Cache::default();
        cached_read(&mut cache, 1, || Some(taskbar_pass(2, vec![read_with(1, &["a"]), read_with(2, &["b"])])));
        let disabled = cached_read(&mut cache, 2, || {
            Some(taskbar_pass_with_secondary_setting(2, Some(false), vec![unreadable(1)]))
        });
        assert!(!disabled.complete);
        assert_eq!(disabled.monitors.len(), 1);
        assert_eq!(disabled.monitors[0].monitor, 1);
        assert_eq!(disabled.monitors[0].ids, vec!["a"]);
    }

    #[test]
    fn a_cached_name_error_keeps_the_previous_name_for_the_same_button() {
        let mut cache = Cache::default();
        cached_read(&mut cache, 1, || {
            Some(taskbar_pass(
                1,
                vec![TaskbarRead { monitor: 1, primary: true, buttons: Some(vec![("AppId:portable".into(), Some("portable".into()))]) }],
            ))
        });
        let refresh = cached_read(&mut cache, 2, || {
            Some(taskbar_pass(
                1,
                vec![TaskbarRead { monitor: 1, primary: true, buttons: Some(vec![("AppId:portable".into(), None)]) }],
            ))
        });
        assert_eq!(refresh.monitors[0].names, vec!["portable"]);
    }

    #[test]
    fn a_destroy_event_uses_the_window_area_saved_before_the_hwnd_disappeared() {
        let taskbar_window = HWND(0x7a11usize as *mut _);
        remember_event_window(taskbar_window, TaskbarEventArea::List);
        assert_eq!(take_destroyed_event_area(taskbar_window.0 as isize), Some(TaskbarEventArea::List));
        assert_eq!(take_destroyed_event_area(taskbar_window.0 as isize), None);
    }

    #[test]
    fn taskbar_layout_and_list_changes_invalidate_the_explorer_order() {
        assert!(event_is_relevant(EVENT_OBJECT_LOCATIONCHANGE, TaskbarEventArea::List, OBJID_CLIENT_VALUE, 1));
        assert!(event_is_relevant(EVENT_OBJECT_REORDER, TaskbarEventArea::List, OBJID_CLIENT_VALUE, CHILDID_SELF_VALUE));
        assert!(event_is_relevant(EVENT_OBJECT_CREATE, TaskbarEventArea::Root, OBJID_WINDOW_VALUE, CHILDID_SELF_VALUE));
        assert!(event_is_relevant(EVENT_OBJECT_DESTROY, TaskbarEventArea::Root, OBJID_WINDOW_VALUE, CHILDID_SELF_VALUE));
        assert!(event_is_relevant(EVENT_OBJECT_LOCATIONCHANGE, TaskbarEventArea::Root, OBJID_WINDOW_VALUE, CHILDID_SELF_VALUE));
        assert!(event_is_relevant(EVENT_OBJECT_LOCATIONCHANGE, TaskbarEventArea::List, OBJID_CLIENT_VALUE, 1));
        assert!(!event_is_relevant(EVENT_OBJECT_LOCATIONCHANGE, TaskbarEventArea::Root, OBJID_CLIENT_VALUE, 1));
        assert!(!event_is_relevant(EVENT_OBJECT_LOCATIONCHANGE, TaskbarEventArea::Unrelated, OBJID_CLIENT_VALUE, 1));
        assert!(!event_is_relevant(EVENT_OBJECT_REORDER, TaskbarEventArea::Unrelated, OBJID_CLIENT_VALUE, CHILDID_SELF_VALUE));
        assert!(!event_is_relevant(windows::Win32::UI::WindowsAndMessaging::EVENT_OBJECT_NAMECHANGE, TaskbarEventArea::Root, OBJID_CLIENT_VALUE, 1));
        assert!(!event_is_relevant(windows::Win32::UI::WindowsAndMessaging::EVENT_SYSTEM_FOREGROUND, TaskbarEventArea::List, OBJID_CLIENT_VALUE, CHILDID_SELF_VALUE));
    }

    #[test]
    fn taskbar_button_cache_uia_events_cover_membership_and_reordering() {
        assert!(structure_change_can_affect_buttons(StructureChangeType_ChildAdded));
        assert!(structure_change_can_affect_buttons(StructureChangeType_ChildRemoved));
        assert!(structure_change_can_affect_buttons(StructureChangeType_ChildrenReordered));
        assert!(property_change_can_affect_button_order(UIA_BoundingRectanglePropertyId));
        assert!(!property_change_can_affect_button_order(UIA_NamePropertyId));
        assert!(event_requires_tasklist_rebind(EVENT_OBJECT_CREATE, TaskbarEventArea::Root));
        assert!(event_requires_tasklist_rebind(EVENT_OBJECT_DESTROY, TaskbarEventArea::List));
        assert!(!event_requires_tasklist_rebind(EVENT_OBJECT_LOCATIONCHANGE, TaskbarEventArea::List));
    }

    #[test]
    fn a_timed_out_read_does_not_allow_a_second_com_worker() {
        let gate = Arc::new(ReadGate::new());
        let (release_tx, release_rx) = mpsc::channel();
        let (started_tx, started_rx) = mpsc::channel();
        let worker_gate = gate.clone();
        let worker = std::thread::spawn(move || {
            let _permit = worker_gate.acquire().unwrap();
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();
        assert!(gate.acquire().is_none());
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        let next_worker = gate.acquire().unwrap();
        assert!(gate.acquire().is_none());
        drop(next_worker);
    }

    #[test]
    fn a_repeated_tray_settings_layout_keeps_the_same_display_signature() {
        let current = (vec![("DISPLAY1".to_owned(), 11, 0, 0, 1920, 1080, 96, true)], Some(true));
        assert!(!display_signatures_changed(Some(&current), &current));
        let moved = (vec![("DISPLAY1".to_owned(), 11, -1920, 0, 0, 1080, 96, true)], Some(true));
        assert!(display_signatures_changed(Some(&current), &moved));
        let taskbar_setting_changed = (current.0.clone(), Some(false));
        assert!(display_signatures_changed(Some(&current), &taskbar_setting_changed));
    }

    #[test]
    fn the_multimon_taskbar_setting_selects_one_primary_taskbar_when_disabled() {
        assert_eq!(expected_taskbar_count(2, Some(false)), 1);
        assert_eq!(expected_taskbar_count(2, Some(true)), 2);
        assert_eq!(expected_taskbar_count(2, None), 2);
    }

    #[test]
    fn a_worker_requests_an_extra_read_only_after_timeout_or_a_new_event() {
        assert!(!needs_worker_notification(false, false));
        assert!(needs_worker_notification(true, false));
        assert!(needs_worker_notification(false, true));
    }

    #[test]
    fn a_complete_monitor_change_drops_the_removed_monitor() {
        let mut cache = Cache::default();
        cached_read(&mut cache, 1, || Some(taskbar_pass(2, vec![read_with(1, &["a"]), read_with(2, &["b"])])));
        let changed = cached_read(&mut cache, 2, || Some(taskbar_pass(2, vec![read_with(1, &["a"]), read_with(3, &["c"])])));
        assert!(changed.complete);
        assert_eq!(changed.monitors.iter().map(|screen| screen.monitor).collect::<Vec<_>>(), vec![1, 3]);
    }
}
