//! The folder verb's delegate: a folder opened from a program that refuses to start processes
//! still opens in rustyfiles (WPS Office, reported 2026-12-08).
//!
//! THE PROBLEM. WPS Office ships `ksandbox.dll` in its own process, which detours
//! `NtCreateUserProcess` and lets a child start only from `C:\Windows`, `C:\Program Files` and
//! WPS's own folder (or by one of a few system-tool names). rustyfiles is installed under
//! `%LOCALAPPDATA%`, so WPS's "Open file location" asks the shell to run our folder verb and the
//! child process is refused inside WPS before it exists: no window, no log, nothing.
//!
//! THE FIX. A verb with `DelegateExecute` is not started by the program that asks for it but
//! through COM, and an out-of-process class (LocalServer32) is started by the COM launcher
//! (RPCSS), a process the sandbox does not watch. So the folder verbs point at a class rustyfiles
//! serves in a process of its own (`--open-delegate`); the folder arrives in
//! `IObjectWithSelection::SetSelection`, and that process starts rustyfiles as a normal launch
//! (the running instance takes it through the single-instance pipe).
//!
//! The command line is left in place (it names the exe; `is_enabled` and `registered_exe` read
//! it), but Windows does not fall back to it when the class cannot be started: it reports the
//! class missing instead. So the registration has to stay valid, and `default_fm::heal` writes it
//! in again when it is missing. `DelegateExecute` used to be written empty to keep HKLM's own
//! delegate from answering the verb; that is now this class.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_FAIL, POINT};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoInitializeEx, CoRegisterClassObject, CoRevokeClassObject, CoTaskMemFree, CoUninitialize,
    IClassFactory, IClassFactory_Impl, REGCLS_MULTIPLEUSE,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{
    IExecuteCommand, IExecuteCommand_Impl, IObjectWithSelection, IObjectWithSelection_Impl, IShellItemArray, SIGDN_DESKTOPABSOLUTEPARSING,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage, WM_QUIT};
use windows::core::{BOOL, GUID, PCWSTR, Ref, Result, implement};
use windows_registry::CURRENT_USER;

/// The class of the folder-verb delegate (any GUID of our own; it is written nowhere else).
pub const CLSID_STR: &str = "{8b0f51bb-c2b9-4d09-a4a7-3e83c0b4a1d5}";
const CLSID: GUID = GUID::from_u128(0x8b0f51bb_c2b9_4d09_a4a7_3e83c0b4a1d5);
/// The command line the class is started with (`rustyfiles.exe --open-delegate`).
pub const SERVER_ARG: &str = "--open-delegate";

/// The verbs our folder open goes through.
const VERBS: [&str; 2] = [r"Folder\shell\open\command", r"Folder\shell\explore\command"];

fn delegate_of(classes_root: &str, verb: &str) -> Option<String> {
    CURRENT_USER.open(format!(r"{classes_root}\{verb}")).and_then(|k| k.get_string("DelegateExecute")).ok()
}

/// Points a verb's command at the delegate (the command itself is not touched: it is the fallback).
pub fn set_verb_delegate(classes_root: &str, verb: &str) -> anyhow::Result<()> {
    CURRENT_USER.create(format!(r"{classes_root}\{verb}"))?.set_string("DelegateExecute", CLSID_STR)?;
    Ok(())
}

/// Registers the class and points the folder verbs at it. `exe` is this rustyfiles.
pub fn register(exe: &str, classes_root: &str) -> anyhow::Result<()> {
    let base = CURRENT_USER.create(classes_root)?;
    base.create(format!(r"CLSID\{CLSID_STR}"))?.set_string("", "rustyfiles: open a folder")?;
    base.create(format!(r"CLSID\{CLSID_STR}\LocalServer32"))?
        .set_string("", &format!("\"{exe}\" {SERVER_ARG}"))?;
    for verb in VERBS {
        set_verb_delegate(classes_root, verb)?;
    }
    Ok(())
}

/// True when the class and both folder verbs are registered (a registration from before this
/// feature, or one whose class key was removed, is repaired at start).
pub fn is_registered(classes_root: &str) -> bool {
    let class = CURRENT_USER
        .open(format!(r"{classes_root}\CLSID\{CLSID_STR}\LocalServer32"))
        .and_then(|k| k.get_string(""))
        .is_ok_and(|v| v.to_lowercase().contains("rustyfiles"));
    class && VERBS.iter().all(|v| delegate_of(classes_root, v).is_some_and(|d| d.eq_ignore_ascii_case(CLSID_STR)))
}

/// Removes the class and the verbs' delegate values (the verbs themselves are `disable`'s).
pub fn unregister(classes_root: &str) {
    let _ = CURRENT_USER.remove_tree(format!(r"{classes_root}\CLSID\{CLSID_STR}"));
    for verb in VERBS {
        // (write access: a key opened for reading refuses the delete, and the value would stay)
        if let Ok(k) = CURRENT_USER.options().write().open(format!(r"{classes_root}\{verb}")) {
            let _ = k.remove_value("DelegateExecute");
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------------
// the server
// ---------------------------------------------------------------------------------------------------------------------------

/// What the main thread's message loop waits on, and how it is told to end.
struct Shared {
    main_tid: AtomicU32,
    last_execute: Mutex<Option<Instant>>,
    /// The message that selects a file in the folder that was just opened (the app's
    /// `workspace::SELECT_HERE_PREFIX`; rf-win does not depend on rf-app).
    select_prefix: &'static str,
}

impl Shared {
    /// Ends the message loop once no request has come for a moment: the shell may activate the
    /// class a second time while the first request is still being answered.
    fn schedule_quit(self: &Arc<Self>) {
        let at = Instant::now();
        *self.last_execute.lock().unwrap() = Some(at);
        let shared = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1_200));
            if shared.last_execute.lock().unwrap().is_some_and(|t| t == at) {
                post_quit(&shared);
            }
        });
    }

    /// A class object created and never executed (a caller that gave up) must not leave a
    /// process behind.
    fn watch_for_no_request(self: &Arc<Self>) {
        let shared = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(30));
            if shared.last_execute.lock().unwrap().is_none() {
                post_quit(&shared);
            }
        });
    }
}

fn post_quit(shared: &Shared) {
    unsafe {
        let _ = PostThreadMessageW(shared.main_tid.load(Ordering::Relaxed), WM_QUIT, Default::default(), Default::default());
    }
}

/// The folders the shell selected. Held for the thread that calls `Execute` (COM may deliver the
/// calls on different threads).
#[implement(IExecuteCommand, IObjectWithSelection)]
struct Delegate {
    shared: Arc<Shared>,
    selection: Mutex<Option<IShellItemArray>>,
    parameters: Mutex<Option<String>>,
}

fn item_paths(selection: &Option<IShellItemArray>) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(array) = selection {
        unsafe {
            let count = array.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(item) = array.GetItemAt(i) else { continue };
                // a filesystem folder first; a shell namespace (`::{...}`) parses as a path too,
                // and the app hands that back to Explorer (default_fm::should_forward_to_explorer)
                for sigdn in [SIGDN_FILESYSPATH, SIGDN_DESKTOPABSOLUTEPARSING] {
                    if let Ok(p) = item.GetDisplayName(sigdn) {
                        let s = p.to_string().ok().filter(|s| !s.is_empty());
                        CoTaskMemFree(Some(p.0 as _));
                        if let Some(s) = s {
                            paths.push(s);
                            break;
                        }
                    }
                }
            }
        }
    }
    paths
}

impl Delegate {
    fn chosen_path(&self) -> Option<String> {
        let selection = self.selection.lock().unwrap();
        let mut paths = item_paths(&selection);
        drop(selection);
        if paths.is_empty() {
            // some callers pass the command line (`"%1"`, filled in) and no selection
            if let Some(p) = self.parameters.lock().unwrap().as_ref() {
                let p = p.trim().trim_matches('"').to_string();
                if !p.is_empty() {
                    paths.push(p);
                }
            }
        }
        paths.into_iter().next()
    }
}

/// What became of the folder: the running instance took it, or this process started one.
enum Opened {
    Forwarded,
    Started,
}

/// The folder goes to the running instance through the single-instance pipe, as a second launch
/// does (that is the common case: the app is open); with none running, this process starts one and
/// ends. The forward is the cheap path on purpose: every folder opened through the shell comes
/// here now, not only the ones from a program with a sandbox.
fn open_folder(path: &str) -> Opened {
    match crate::handover::acquire(path) {
        crate::single_instance::Role::Forwarded => Opened::Forwarded,
        crate::single_instance::Role::Primary(guard) => {
            // (the mutex is let go first: the new process is to become the first instance itself)
            drop(guard);
            let Ok(exe) = std::env::current_exe() else { return Opened::Started };
            match std::process::Command::new(exe).arg(path).spawn() {
                Ok(child) => {
                    log::info!(target: "rustyfiles::open_delegate", "open delegate: started {} for {path}", child.id());
                }
                Err(e) => {
                    log::warn!(target: "rustyfiles::open_delegate", "open delegate: could not start rustyfiles for {path}: {e}");
                }
            }
            Opened::Started
        }
    }
}

/// How long the shell is given to name the file it wants selected in the folder it just had opened.
const SELECT_WAIT: Duration = Duration::from_secs(4);

/// "Show in folder" (`SHOpenFolderAndSelectItems`, a browser's or a chat program's): the shell
/// opens the folder through this verb and then asks the shell window registered for that folder to
/// select the item (see `crate::shell_window`). The process started for the verb is that window,
/// as the second process of the command line was before this class. With no running instance the
/// started app registers its own, and answers there.
fn start_select_wait(path: &str) -> Option<std::thread::JoinHandle<Option<PathBuf>>> {
    let folder = PathBuf::from(path);
    if !crate::default_fm::is_enabled(crate::default_fm::CLASSES) || !folder.is_dir() {
        return None;
    }
    Some(std::thread::spawn(move || crate::shell_window::wait_for_select(&folder, SELECT_WAIT)))
}

impl IObjectWithSelection_Impl for Delegate_Impl {
    fn SetSelection(&self, psia: Ref<'_, IShellItemArray>) -> Result<()> {
        *self.selection.lock().unwrap() = psia.cloned();
        Ok(())
    }

    fn GetSelection(&self, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> Result<()> {
        match self.selection.lock().unwrap().as_ref() {
            Some(array) => unsafe { windows::core::Interface::query(array, riid, ppv) }.ok(),
            None => Err(windows::core::Error::from(E_FAIL)),
        }
    }
}

impl IExecuteCommand_Impl for Delegate_Impl {
    fn SetKeyState(&self, _grfkeystate: u32) -> Result<()> {
        Ok(())
    }

    fn SetParameters(&self, pszparameters: &PCWSTR) -> Result<()> {
        *self.parameters.lock().unwrap() = unsafe { pszparameters.to_string() }.ok();
        Ok(())
    }

    fn SetPosition(&self, _pt: &POINT) -> Result<()> {
        Ok(())
    }

    fn SetShowWindow(&self, _nshow: i32) -> Result<()> {
        Ok(())
    }

    fn SetNoShowUI(&self, _fnoshowui: BOOL) -> Result<()> {
        Ok(())
    }

    fn SetDirectory(&self, _pszdirectory: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn Execute(&self) -> Result<()> {
        match self.chosen_path() {
            Some(path) => {
                if let Opened::Forwarded = open_folder(&path)
                    && let Some(wait) = start_select_wait(&path)
                {
                    // The shell asks this window for the file to select after Execute returns, so
                    // the process has to stay until that is answered (or the wait is over); only
                    // then is the end scheduled.
                    let shared = self.shared.clone();
                    let prefix = shared.select_prefix;
                    std::thread::spawn(move || {
                        if let Ok(Some(file)) = wait.join() {
                            let _ = crate::handover::send_followup(&format!("{prefix}{}", file.display()));
                        }
                        shared.schedule_quit();
                    });
                    return Ok(());
                }
            }
            None => log::warn!(target: "rustyfiles::open_delegate", "open delegate: a request came with no folder"),
        }
        self.shared.schedule_quit();
        Ok(())
    }
}

#[implement(IClassFactory)]
struct Factory {
    shared: Arc<Shared>,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, punkouter: Ref<'_, windows::core::IUnknown>, riid: *const GUID, ppvobject: *mut *mut core::ffi::c_void) -> Result<()> {
        if !punkouter.is_null() {
            return Err(windows::core::Error::from(CLASS_E_NOAGGREGATION));
        }
        let delegate: IExecuteCommand = Delegate {
            shared: self.shared.clone(),
            selection: Mutex::new(None),
            parameters: Mutex::new(None),
        }
        .into();
        unsafe { windows::core::Interface::query(&delegate, riid, ppvobject) }.ok()
    }

    fn LockServer(&self, _flock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// Serves the class until a request has been answered (the process is started by the COM
/// launcher, see the module comment). The exit code is for the process: 0 when the class was
/// served, 1 when COM could not be set up.
pub fn serve(select_prefix: &'static str) -> i32 {
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            log::warn!(target: "rustyfiles::open_delegate", "open delegate: COM could not be initialized");
            return 1;
        }
        let shared = Arc::new(Shared { main_tid: AtomicU32::new(GetCurrentThreadId()), last_execute: Mutex::new(None), select_prefix });
        shared.watch_for_no_request();
        let factory: IClassFactory = Factory { shared }.into();
        let cookie = match CoRegisterClassObject(&CLSID, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) {
            Ok(cookie) => cookie,
            Err(e) => {
                log::warn!(target: "rustyfiles::open_delegate", "open delegate: class could not be registered: {e}");
                CoUninitialize();
                return 1;
            }
        };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = CoRevokeClassObject(cookie);
        CoUninitialize();
    }
    0
}

/// The exe a registration starts (None when there is none or it names no program).
pub fn registered_server(classes_root: &str) -> Option<PathBuf> {
    let v = CURRENT_USER.open(format!(r"{classes_root}\CLSID\{CLSID_STR}\LocalServer32")).and_then(|k| k.get_string("")).ok()?;
    let v = v.trim();
    let p = match v.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => v.split(' ').next()?,
    };
    (!p.is_empty()).then(|| p.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_and_removes_the_delegate() {
        let root = format!(r"Software\rustyfiles-test-open-delegate-{}\Classes", std::process::id());
        assert!(!is_registered(&root));
        register(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert!(is_registered(&root));
        let server = CURRENT_USER.open(format!(r"{root}\CLSID\{CLSID_STR}\LocalServer32")).unwrap().get_string("").unwrap();
        assert_eq!(server, format!("\"C:\\x\\rustyfiles.exe\" {SERVER_ARG}"));
        assert_eq!(registered_server(&root), Some(PathBuf::from(r"C:\x\rustyfiles.exe")));
        assert_eq!(delegate_of(&root, VERBS[0]).as_deref(), Some(CLSID_STR));
        assert_eq!(delegate_of(&root, VERBS[1]).as_deref(), Some(CLSID_STR));
        unregister(&root);
        assert!(!is_registered(&root));
        assert!(delegate_of(&root, VERBS[0]).is_none());
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }
}
