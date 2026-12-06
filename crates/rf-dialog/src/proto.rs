//! What the DLL asks rustyfiles and what it gets back, over a named pipe: a little-endian u32
//! length, then that many bytes of JSON.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

pub const PICKER_PROTOCOL_VERSION: u32 = 3;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Open,
    Save,
    /// Pick a folder (FOS_PICKFOLDERS).
    Folder,
}

/// One entry of the "file type" list: "Text files" and "*.txt;*.md".
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    pub name: String,
    pub spec: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Request {
    pub protocol_version: u32,
    pub mode: Mode,
    /// Several files may be picked (open only).
    pub multi: bool,
    pub title: String,
    pub ok_label: String,
    pub folder: Option<String>,
    pub explicit_folder: Option<String>,
    pub default_folder: Option<String>,
    pub file_name_folder: Option<String>,
    pub remembered_folder: Option<String>,
    pub system_folder: Option<String>,
    pub clear_client_data: bool,
    pub clear_client_guid: Option<String>,
    pub file_name: String,
    pub filters: Vec<Filter>,
    /// 1-based, like the COM API.
    pub filter_index: u32,
    /// Without the dot ("txt"); added on save when the name has no extension.
    pub default_ext: String,
    pub overwrite_prompt: bool,
    /// The calling app's window (the picker stays above it).
    pub owner: isize,
    /// The calling app's exe name, for the window title.
    pub app: String,
    pub app_id: String,
    pub client_guid: Option<String>,
    /// Open only: the app takes a FOLDER as the answer too, and this is what its OK button says while a folder is the choice
    /// ("Select Folder"). Empty: files only, as an Open dialog is. See [`folder_label_from`]. (A DLL older than this field does not
    /// send it.)
    #[serde(default)]
    pub folder_label: String,
    /// Whether `folder` is the app's own choice (it called SetFolder, or named a file with its path), or only a default (its
    /// SetDefaultFolder, Windows' memory of the last folder, nothing). `None` from a DLL older than this field. A default gives way
    /// to the folder last picked in for this app, as Windows' own dialog does with its memory (HANO on Discord, 2026-12-05).
    #[serde(default)]
    pub folder_from_app: Option<bool>,
}

const DIALOG_FOLDER_MRU_FILE: &str = "dialog-folder-mru.json";
const DIALOG_FOLDER_MRU_VERSION: u32 = 1;
const DIALOG_FOLDER_MRU_LIMIT: usize = 256;
static DIALOG_FOLDER_MRU_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
struct DialogFolderMruEntry {
    app_id: String,
    client_guid: Option<String>,
    folder: String,
}

#[derive(Serialize, Deserialize, Debug, Default)]
#[serde(default)]
struct DialogFolderMru {
    version: u32,
    entries: Vec<DialogFolderMruEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    legacy_app_folders: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    cleared_before_import: BTreeSet<String>,
}

pub fn dialog_folder_mru_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RUSTYFILES_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join(DIALOG_FOLDER_MRU_FILE));
    }
    std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("rustyfiles").join(DIALOG_FOLDER_MRU_FILE))
}

pub fn remembered_dialog_folder(app_id: &str, client_guid: Option<&str>) -> std::io::Result<Option<String>> {
    let Some(path) = dialog_folder_mru_path() else { return Ok(None) };
    remembered_dialog_folder_at(&path, app_id, client_guid)
}

pub fn remember_dialog_folder(app_id: &str, client_guid: Option<&str>, folder: &str) -> std::io::Result<()> {
    let Some(path) = dialog_folder_mru_path() else { return Ok(()) };
    remember_dialog_folder_at(&path, app_id, client_guid, folder)
}

pub fn clear_dialog_folder(app_id: &str, client_guid: Option<&str>) -> std::io::Result<()> {
    let Some(path) = dialog_folder_mru_path() else { return Ok(()) };
    clear_dialog_folder_at(&path, app_id, client_guid)
}

pub fn folder_for_accepted_response(request: &Request, response: &Response) -> Option<String> {
    if !response.ok {
        return None;
    }
    let selected = Path::new(response.paths.first()?);
    let selected_is_folder = request.mode == Mode::Folder
        || (request.mode == Mode::Open && !request.folder_label.trim().is_empty() && selected.is_dir());
    let folder = if selected_is_folder { selected } else { selected.parent()? };
    Some(folder.to_string_lossy().into_owned())
}

pub fn folder_for_confirmed_response(request: &Request, response: &Response, confirmation: SelectionConfirmation) -> Option<String> {
    if !confirmation.accepted {
        return None;
    }
    folder_for_accepted_response(request, response)
}

pub fn import_legacy_dialog_folders(folders: &BTreeMap<String, String>) -> std::io::Result<bool> {
    let Some(path) = dialog_folder_mru_path() else { return Ok(false) };
    import_legacy_dialog_folders_at(&path, folders)?;
    Ok(true)
}

fn app_basename(app_id: &str) -> &str {
    app_id.trim().rsplit(['/', '\\']).next().unwrap_or_default()
}

fn import_legacy_dialog_folders_at(path: &Path, folders: &BTreeMap<String, String>) -> std::io::Result<()> {
    if read_dialog_folder_mru(path)?.legacy_app_folders.is_some() {
        return Ok(());
    }
    with_dialog_folder_mru_lock(|| {
        let mut store = read_dialog_folder_mru(path)?;
        if store.legacy_app_folders.is_some() {
            return Ok(());
        }
        let mut legacy = folders.clone();
        for app in std::mem::take(&mut store.cleared_before_import) {
            legacy.remove(&app);
        }
        store.legacy_app_folders = Some(legacy);
        write_dialog_folder_mru(path, store)
    })
}

fn remembered_dialog_folder_at(path: &Path, app_id: &str, client_guid: Option<&str>) -> std::io::Result<Option<String>> {
    let store = read_dialog_folder_mru(path)?;
    if let Some(entry) = store.entries.iter().rev().find(|entry| same_dialog_folder_identity(entry, app_id, client_guid)) {
        return Ok(Some(entry.folder.clone()));
    }
    Ok(store.legacy_app_folders.as_ref().filter(|_| client_guid.is_none())
        .and_then(|folders| folders.get(&app_basename(app_id).to_lowercase())).cloned())
}

fn remember_dialog_folder_at(path: &Path, app_id: &str, client_guid: Option<&str>, folder: &str) -> std::io::Result<()> {
    if app_id.trim().is_empty() || folder.trim().is_empty() {
        return Ok(());
    }
    with_dialog_folder_mru_lock(|| {
        let mut store = read_dialog_folder_mru(path)?;
        forget_dialog_folder_entries(&mut store, app_id, client_guid);
        store.entries.push(DialogFolderMruEntry {
            app_id: app_id.trim().to_lowercase(),
            client_guid: client_guid.map(|guid| guid.trim().to_lowercase()).filter(|guid| !guid.is_empty()),
            folder: folder.to_string(),
        });
        write_dialog_folder_mru(path, store)
    })
}

fn clear_dialog_folder_at(path: &Path, app_id: &str, client_guid: Option<&str>) -> std::io::Result<()> {
    if app_id.trim().is_empty() {
        return Ok(());
    }
    with_dialog_folder_mru_lock(|| {
        let mut store = read_dialog_folder_mru(path)?;
        forget_dialog_folder_entries(&mut store, app_id, client_guid);
        if store.legacy_app_folders.is_none() && client_guid.is_none() {
            store.cleared_before_import.insert(app_basename(app_id).to_lowercase());
        }
        write_dialog_folder_mru(path, store)
    })
}

fn forget_dialog_folder_entries(store: &mut DialogFolderMru, app_id: &str, client_guid: Option<&str>) {
    store.entries.retain(|entry| !same_dialog_folder_identity(entry, app_id, client_guid));
    if client_guid.is_none() && let Some(folders) = &mut store.legacy_app_folders {
        folders.remove(&app_basename(app_id).to_lowercase());
    }
}

fn same_dialog_folder_identity(entry: &DialogFolderMruEntry, app_id: &str, client_guid: Option<&str>) -> bool {
    entry.app_id.eq_ignore_ascii_case(app_id.trim())
        && match (&entry.client_guid, client_guid.map(str::trim).filter(|guid| !guid.is_empty())) {
            (None, None) => true,
            (Some(stored), Some(current)) => stored.eq_ignore_ascii_case(current),
            _ => false,
        }
}

fn read_dialog_folder_mru(path: &Path) -> std::io::Result<DialogFolderMru> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(DialogFolderMru::default()),
        Err(error) => return Err(error),
    };
    let store: DialogFolderMru = match serde_json::from_slice(&bytes) {
        Ok(store) => store,
        Err(_) => return Ok(DialogFolderMru::default()),
    };
    if store.version != DIALOG_FOLDER_MRU_VERSION {
        return Ok(DialogFolderMru::default());
    }
    Ok(store)
}

fn write_dialog_folder_mru(path: &Path, mut store: DialogFolderMru) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "dialog folder MRU path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let sequence = DIALOG_FOLDER_MRU_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary = parent.join(format!("dialog-folder-mru-{}-{sequence}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    store.version = DIALOG_FOLDER_MRU_VERSION;
    let excess = store.entries.len().saturating_sub(DIALOG_FOLDER_MRU_LIMIT);
    store.entries.drain(..excess);
    let result = (|| {
        serde_json::to_writer(&mut file, &store).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        file.sync_all()?;
        replace_dialog_folder_mru(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

#[cfg(windows)]
fn replace_dialog_folder_mru(temporary: &Path, path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    use windows::core::PCWSTR;
    let temporary_wide: Vec<u16> = temporary.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let path_wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe { MoveFileExW(PCWSTR(temporary_wide.as_ptr()), PCWSTR(path_wide.as_ptr()), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) }
        .map_err(std::io::Error::other)
}

#[cfg(not(windows))]
fn replace_dialog_folder_mru(temporary: &Path, path: &Path) -> std::io::Result<()> {
    std::fs::rename(temporary, path)
}

#[cfg(windows)]
fn with_dialog_folder_mru_lock<T>(operation: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
    use windows::core::PCWSTR;

    struct MutexHandle(HANDLE);
    impl Drop for MutexHandle {
        fn drop(&mut self) { unsafe { let _ = CloseHandle(self.0); } }
    }

    struct HeldMutex(HANDLE);
    impl Drop for HeldMutex {
        fn drop(&mut self) { unsafe { let _ = ReleaseMutex(self.0); } }
    }
    const WRITE_LOCK_TIMEOUT_MS: u32 = 350;
    let name: Vec<u16> = std::ffi::OsStr::new(r"Local\rustyfiles-dialog-folder-mru-v1").encode_wide().chain(std::iter::once(0)).collect();
    let mutex = MutexHandle(unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }.map_err(std::io::Error::other)?);
    match unsafe { WaitForSingleObject(mutex.0, WRITE_LOCK_TIMEOUT_MS) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => {
            let _lock = HeldMutex(mutex.0);
            operation()
        }
        WAIT_TIMEOUT => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "dialog folder state is busy")),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(not(windows))]
fn with_dialog_folder_mru_lock<T>(operation: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().map_err(|_| std::io::Error::other("dialog folder MRU lock poisoned"))?;
    operation()
}

/// Whether an app that showed an Open dialog also takes a folder from it, from what its OK button says for each kind of selection.
///
/// Windows' Open dialog never answers with a folder: OK on a folder goes into it. Some programs make it answer with one anyway, by
/// hooking the dialog's window: the JetBrains runtime does (IntelliJ IDEA's "Open File or Project": a project is a folder), and it
/// renames the OK button to "Select Folder" while a folder is selected and back to "Open" for a file. The hook cannot work on our
/// window, but the renaming goes through the dialog object, which is ours: an app that gives the button ANOTHER label for a folder
/// than for a file means that OK chooses that folder. The result is the folder's label, or nothing when the app makes no difference
/// (it names the button once, or not at all). Pure.
pub fn folder_label_from(for_folder: &str, for_file: &str) -> String {
    let (folder, file) = (for_folder.trim(), for_file.trim());
    if folder.is_empty() || folder == file { String::new() } else { folder.to_string() }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Response {
    pub ok: bool,
    pub paths: Vec<String>,
    pub filter_index: u32,
    /// The user chose Windows' own dialog for this app ("Use Windows' dialog for this app", issue 371): the DLL shows it now, set
    /// up as the app asked. (A rustyfiles older than this field does not send it.)
    #[serde(default)]
    pub windows: bool,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct PickerReply {
    #[serde(flatten)]
    pub response: Response,
    #[serde(default)]
    pub requires_confirmation: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SelectionConfirmation {
    pub accepted: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SelectionCommit {
    pub committed: bool,
}

impl Request {
    pub fn forced_start_folder(&self) -> Option<&String> {
        if self.protocol_version == PICKER_PROTOCOL_VERSION { self.explicit_folder.as_ref() } else { self.folder.as_ref() }
    }
}

/// Whether the picker needs Windows' own dialog. True for an unknown protocol and for protocol 2: its answer carries no
/// `requires_confirmation`, so whether the picker ran `OnFileOk` never reaches the app.
pub fn requires_legacy_picker_fallback(request: &Request) -> bool {
    request.protocol_version != PICKER_PROTOCOL_VERSION
}

/// The programs whose Open / Save windows stay Windows' own (issue 371: "a per-app blacklist ... One incompatible app wouldn't
/// force the feature off for everyone"): one program name per line ("myapp.exe"), in `%LOCALAPPDATA%\rustyfiles`. rustyfiles
/// writes it from its settings (`Settings::dialog_windows_apps`); the DLL, loaded in the app that asks, only reads it. A test
/// copy (`RUSTYFILES_CONFIG_DIR`) keeps its own.
pub fn windows_apps_path() -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os("RUSTYFILES_CONFIG_DIR") {
        return Some(std::path::PathBuf::from(dir).join(WINDOWS_APPS_FILE));
    }
    std::env::var_os("LOCALAPPDATA").map(|base| std::path::PathBuf::from(base).join("rustyfiles").join(WINDOWS_APPS_FILE))
}

pub const WINDOWS_APPS_FILE: &str = "dialog-windows-apps.txt";

/// Whether the list file's text names `exe` (any case; blank lines and lines starting with '#' are not names). Pure.
pub fn windows_app_listed(text: &str, exe: &str) -> bool {
    let exe = exe.trim();
    !exe.is_empty() && text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).any(|l| l.eq_ignore_ascii_case(exe))
}

/// The list file's text for these programs.
pub fn windows_apps_text(apps: &[String]) -> String {
    let mut out = String::from("# Programs whose Open / Save windows stay Windows' own. Written by rustyfiles from Settings > Advanced.\n");
    for a in apps {
        out.push_str(a.trim());
        out.push('\n');
    }
    out
}

pub fn write_msg<T: Serialize>(w: &mut impl Write, msg: &T) -> std::io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    w.write_all(&(body.len() as u32).to_le_bytes())?;
    w.write_all(&body)?;
    w.flush()
}

pub fn read_msg<T: for<'a> Deserialize<'a>>(r: &mut impl Read) -> std::io::Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > 16 << 20 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "message too large"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Does `name` match one of the patterns of `spec` ("*.txt;*.md", "*.*", "*")?
pub fn matches(spec: &str, name: &str) -> bool {
    let name = name.to_lowercase();
    spec.split(';').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).any(|p| glob(&p, &name))
}

fn glob(p: &str, s: &str) -> bool {
    if p == "*" || p == "*.*" {
        return true;
    }
    // '*' any run, '?' one char
    let (p, s): (Vec<char>, Vec<char>) = (p.chars().collect(), s.chars().collect());
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// The first concrete extension of a spec ("*.txt;*.md" -> "txt"), for adding to saved names.
pub fn first_ext(spec: &str) -> Option<String> {
    spec.split(';').map(str::trim).find_map(|p| p.strip_prefix("*.").filter(|e| !e.is_empty() && !e.contains(['*', '?'])).map(str::to_string))
}

#[cfg(test)]
mod tests {
    /// Issue 371: the per-app list, as the DLL reads it.
    #[test]
    fn the_windows_dialog_list_names_programs_in_any_case() {
        let text = super::windows_apps_text(&["MyApp.exe".into(), "other.exe".into()]);
        assert!(super::windows_app_listed(&text, "myapp.exe"));
        assert!(super::windows_app_listed(&text, "OTHER.EXE"));
        assert!(!super::windows_app_listed(&text, "notepad.exe"));
        assert!(!super::windows_app_listed(&text, ""), "an app that did not say its name is never listed");
        assert!(!super::windows_app_listed("# myapp.exe\n", "myapp.exe"), "a comment is not a name");
    }

    use super::*;

    #[test]
    fn an_app_takes_folders_when_its_button_says_something_else_for_a_folder() {
        // the JetBrains runtime: "Select Folder" while a folder is selected, "Open" for a file
        assert_eq!(folder_label_from("Select Folder", "Open"), "Select Folder");
        assert_eq!(folder_label_from(" Klasör Seç ", "Aç"), "Klasör Seç");
        // only the folder gets a label
        assert_eq!(folder_label_from("Choose", ""), "Choose");
        // no difference, or no label at all: an ordinary Open dialog
        assert_eq!(folder_label_from("Open", "Open"), "");
        assert_eq!(folder_label_from("", ""), "");
        assert_eq!(folder_label_from("", "Open"), "");
        assert_eq!(folder_label_from("Import", " Import "), "");
    }

    #[test]
    fn a_request_from_an_older_dll_has_no_folder_label() {
        let mut v = serde_json::to_value(Request::default()).unwrap();
        v.as_object_mut().unwrap().remove("folder_label");
        let r: Request = serde_json::from_value(v).unwrap();
        assert_eq!(r.folder_label, "");
    }

    /// The DLL lives inside other programs, where a panic ends the program: whatever comes down the pipe (cut short, a wild length,
    /// bytes that are not JSON, JSON of the wrong shape) is an error, never a panic.
    #[test]
    fn garbage_on_the_pipe_is_an_error_not_a_panic() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..2000 {
            let n = (next() % 64) as usize;
            let mut bytes: Vec<u8> = (0..n).map(|_| next() as u8).collect();
            if round % 3 == 0 && bytes.len() >= 4 {
                // a believable length in front of the garbage
                let len = (bytes.len() - 4) as u32;
                bytes[..4].copy_from_slice(&len.to_le_bytes());
            }
            let _ = super::read_msg::<Request>(&mut bytes.as_slice());
            let _ = super::read_msg::<Response>(&mut bytes.as_slice());
        }
        let mut wrong_shape = Vec::new();
        super::write_msg(&mut wrong_shape, &serde_json::json!({ "mode": 7, "paths": "x" })).unwrap();
        assert!(super::read_msg::<Response>(&mut wrong_shape.as_slice()).is_err());
        let huge = (u32::MAX).to_le_bytes();
        assert!(super::read_msg::<Request>(&mut huge.as_slice()).is_err());
    }

    #[test]
    fn round_trip() {
        let r = Request { mode: Mode::Save, title: "Kaydet".into(), filters: vec![Filter { name: "Metin".into(), spec: "*.txt".into() }], filter_index: 1, ..Default::default() };
        let mut buf = Vec::new();
        write_msg(&mut buf, &r).unwrap();
        assert_eq!(read_msg::<Request>(&mut buf.as_slice()).unwrap(), r);
    }

    #[test]
    fn patterns() {
        assert!(matches("*.txt;*.md", "Notlar.MD"));
        assert!(!matches("*.txt;*.md", "a.rs"));
        assert!(matches("*.*", "README"));
        assert!(matches("rapor-??.pdf", "rapor-01.pdf"));
        assert!(!matches("rapor-??.pdf", "rapor-1.pdf"));
        assert_eq!(first_ext("*.jpg;*.jpeg"), Some("jpg".into()));
        assert_eq!(first_ext("*.*"), None);
    }

    fn mru_test_path() -> PathBuf {
        let sequence = DIALOG_FOLDER_MRU_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("rf-dialog-folder-mru-test-{}-{sequence}.json", std::process::id()))
    }

    #[test]
    fn request_from_an_older_dll_defaults_new_folder_fields() {
        let mut value = serde_json::to_value(Request::default()).unwrap();
        for field in ["protocol_version", "app_id", "client_guid", "explicit_folder", "default_folder", "file_name_folder", "remembered_folder", "system_folder", "clear_client_data", "clear_client_guid", "folder_label"] {
            value.as_object_mut().unwrap().remove(field);
        }
        let request: Request = serde_json::from_value(value).unwrap();
        assert_eq!(request.protocol_version, 0);
        assert_eq!(request.app_id, "");
        assert_eq!(request.client_guid, None);
        assert_eq!(request.default_folder, None);
        assert_eq!(request.remembered_folder, None);
        assert_eq!(request.system_folder, None);
        assert!(!request.clear_client_data);
        assert_eq!(request.clear_client_guid, None);
        assert_eq!(request.folder_label, "");
    }

    #[test]
    fn accepted_open_and_save_results_remember_the_containing_folder() {
        let folder = std::env::temp_dir().join("rf-dialog-mru-selected");
        let open_request = Request { mode: Mode::Open, ..Default::default() };
        let open_response = Response { ok: true, paths: vec![folder.join("picked.png").to_string_lossy().into_owned()], ..Default::default() };
        let save_request = Request { mode: Mode::Save, ..Default::default() };
        let save_response = Response { ok: true, paths: vec![folder.join("new-file.png").to_string_lossy().into_owned()], ..Default::default() };
        assert_eq!(folder_for_accepted_response(&open_request, &open_response), Some(folder.to_string_lossy().into_owned()));
        assert_eq!(folder_for_accepted_response(&save_request, &save_response), Some(folder.to_string_lossy().into_owned()));
    }

    #[test]
    fn accepted_confirmation_commits_the_selected_folder() {
        let request = Request { mode: Mode::Open, ..Default::default() };
        let folder = std::env::temp_dir().join("rf-dialog-confirmed-selection");
        let response = Response { ok: true, paths: vec![folder.join("picked.png").to_string_lossy().into_owned()], ..Default::default() };
        let confirmation = SelectionConfirmation { accepted: true };
        assert_eq!(folder_for_confirmed_response(&request, &response, confirmation), Some(folder.to_string_lossy().into_owned()));
    }

    #[test]
    fn rejected_confirmation_does_not_commit_the_selected_folder() {
        let request = Request { mode: Mode::Open, ..Default::default() };
        let folder = std::env::temp_dir().join("rf-dialog-rejected-selection");
        let response = Response { ok: true, paths: vec![folder.join("picked.png").to_string_lossy().into_owned()], ..Default::default() };
        let confirmation = SelectionConfirmation { accepted: false };
        assert_eq!(folder_for_confirmed_response(&request, &response, confirmation), None);
    }

    #[test]
    fn old_picker_protocol_uses_one_time_native_fallback() {
        let old_request = Request::default();
        let new_request = Request { protocol_version: PICKER_PROTOCOL_VERSION, ..Default::default() };
        assert!(requires_legacy_picker_fallback(&old_request));
        assert!(!requires_legacy_picker_fallback(&new_request));
    }

    #[test]
    fn cancel_does_not_produce_a_folder_to_remember() {
        let request = Request { mode: Mode::Open, ..Default::default() };
        let response = Response { ok: false, paths: vec![r"C:\picked\file.png".into()], ..Default::default() };
        assert_eq!(folder_for_accepted_response(&request, &response), None);
    }

    #[test]
    fn folder_selection_remembers_the_selected_folder() {
        let folder = std::env::temp_dir().join("rf-dialog-mru-folder-pick");
        let request = Request { mode: Mode::Folder, ..Default::default() };
        let response = Response { ok: true, paths: vec![folder.to_string_lossy().into_owned()], ..Default::default() };
        assert_eq!(folder_for_accepted_response(&request, &response), Some(folder.to_string_lossy().into_owned()));
    }

    #[test]
    fn open_dialog_that_accepts_folders_remembers_the_selected_directory() {
        let folder = mru_test_path().with_extension("directory");
        std::fs::create_dir_all(&folder).unwrap();
        let request = Request { mode: Mode::Open, folder_label: "Select Folder".into(), ..Default::default() };
        let response = Response { ok: true, paths: vec![folder.to_string_lossy().into_owned()], ..Default::default() };
        assert_eq!(folder_for_accepted_response(&request, &response), Some(folder.to_string_lossy().into_owned()));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn dialog_folder_state_is_scoped_by_application_and_client_guid() {
        let path = mru_test_path();
        remember_dialog_folder_at(&path, r"C:\Apps\one.exe", Some("{A}"), r"C:\one").unwrap();
        remember_dialog_folder_at(&path, r"C:\Apps\two.exe", Some("{A}"), r"C:\two").unwrap();
        remember_dialog_folder_at(&path, r"C:\Apps\one.exe", Some("{B}"), r"C:\three").unwrap();
        assert_eq!(remembered_dialog_folder_at(&path, r"c:\apps\one.exe", Some("{a}")).unwrap().as_deref(), Some(r"C:\one"));
        assert_eq!(remembered_dialog_folder_at(&path, r"C:\Apps\two.exe", Some("{a}")).unwrap().as_deref(), Some(r"C:\two"));
        assert_eq!(remembered_dialog_folder_at(&path, r"C:\Apps\one.exe", Some("{b}")).unwrap().as_deref(), Some(r"C:\three"));
        clear_dialog_folder_at(&path, r"C:\Apps\one.exe", Some("{A}")).unwrap();
        assert_eq!(remembered_dialog_folder_at(&path, r"C:\Apps\one.exe", Some("{A}")).unwrap(), None);
        assert_eq!(remembered_dialog_folder_at(&path, r"C:\Apps\one.exe", Some("{B}")).unwrap().as_deref(), Some(r"C:\three"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_damaged_folder_memory_reads_as_empty_and_the_next_write_replaces_it() {
        let path = mru_test_path();
        std::fs::write(&path, br#"{"version":1,"entries":[{"app_id":"app.exe","client_guid":null,"folder":"C:\\kept"}"#).unwrap();
        assert_eq!(remembered_dialog_folder_at(&path, "app.exe", None).unwrap(), None);
        remember_dialog_folder_at(&path, "app.exe", None, r"C:\rebuilt").unwrap();
        assert_eq!(remembered_dialog_folder_at(&path, "app.exe", None).unwrap().as_deref(), Some(r"C:\rebuilt"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_folder_memory_from_an_unknown_version_reads_as_empty_and_the_next_write_replaces_it() {
        let path = mru_test_path();
        std::fs::write(&path, r#"{"version":2,"entries":[{"app_id":"app.exe","client_guid":null,"folder":"C:\\kept"}]}"#).unwrap();
        assert_eq!(remembered_dialog_folder_at(&path, "app.exe", None).unwrap(), None);
        remember_dialog_folder_at(&path, "app.exe", None, r"C:\rebuilt").unwrap();
        assert_eq!(remembered_dialog_folder_at(&path, "app.exe", None).unwrap().as_deref(), Some(r"C:\rebuilt"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_folder_memory_that_cannot_be_read_still_reports_the_error() {
        let path = mru_test_path().with_extension("directory");
        std::fs::create_dir_all(&path).unwrap();
        let error = remembered_dialog_folder_at(&path, "app.exe", None).unwrap_err();
        assert_ne!(error.kind(), std::io::ErrorKind::InvalidData);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn imports_existing_app_folders_without_reviving_clear_or_crossing_client_ids() {
        let path = mru_test_path();
        let legacy = BTreeMap::from([("one.exe".into(), "first".into()), ("two.exe".into(), "second".into())]);
        let one = r"C:\Apps\One.exe";
        let two = r"C:\Apps\Two.exe";
        clear_dialog_folder_at(&path, one, None).unwrap();
        import_legacy_dialog_folders_at(&path, &legacy).unwrap();
        assert_eq!(remembered_dialog_folder_at(&path, one, None).unwrap(), None);
        assert_eq!(remembered_dialog_folder_at(&path, two, Some("scope")).unwrap(), None);
        assert_eq!(remembered_dialog_folder_at(&path, two, None).unwrap().as_deref(), Some("second"));
        clear_dialog_folder_at(&path, two, None).unwrap();
        import_legacy_dialog_folders_at(&path, &legacy).unwrap();
        assert_eq!(remembered_dialog_folder_at(&path, two, None).unwrap(), None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn current_requests_keep_a_legacy_hint_distinct_from_an_explicit_folder() {
        let mut req = Request { protocol_version: PICKER_PROTOCOL_VERSION, folder: Some("legacy-hint".into()), ..Default::default() };
        assert!(req.forced_start_folder().is_none());
        req.explicit_folder = Some("explicit".into());
        assert_eq!(req.forced_start_folder().map(String::as_str), Some("explicit"));
        req.protocol_version = 2;
        assert_eq!(req.forced_start_folder().map(String::as_str), Some("legacy-hint"));
    }

    #[test]
    fn legacy_answers_are_final_and_new_offers_are_acknowledged() {
        let response = Response { ok: true, paths: vec!["document.txt".into()], filter_index: 1, windows: false };
        let legacy: PickerReply = serde_json::from_value(serde_json::to_value(&response).unwrap()).unwrap();
        assert!(!legacy.requires_confirmation);
        assert_eq!(legacy.response, response);
        let offer = PickerReply { response: response.clone(), requires_confirmation: true };
        let wire = serde_json::to_value(&offer).unwrap();
        assert_eq!(serde_json::from_value::<Response>(wire.clone()).unwrap(), response);
        assert_eq!(serde_json::from_value::<PickerReply>(wire).unwrap(), offer);
    }

    #[test]
    fn a_protocol_two_picker_gets_windows_own_dialog() {
        let protocol_two = Request { protocol_version: 2, ..Request::default() };
        let current = Request { protocol_version: PICKER_PROTOCOL_VERSION, ..Request::default() };
        assert!(requires_legacy_picker_fallback(&protocol_two));
        assert!(!requires_legacy_picker_fallback(&current));
    }

    #[test]
    fn old_client_without_a_guid_keeps_its_own_folder() {
        let path = mru_test_path();
        remember_dialog_folder_at(&path, r"C:\Example\Client.exe", None, r"C:\Example\Attachments").unwrap();
        assert_eq!(remembered_dialog_folder_at(&path, r"c:\example\client.exe", None).unwrap().as_deref(), Some(r"C:\Example\Attachments"));
        assert_eq!(remembered_dialog_folder_at(&path, r"C:\Example\Client.exe", Some("{new-client-guid}")).unwrap(), None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn concurrent_dialog_updates_keep_every_client_entry() {
        let path = mru_test_path();
        std::thread::scope(|scope| {
            for index in 0..20 {
                let path = path.clone();
                scope.spawn(move || {
                    let app_id = format!("app-{index}.exe");
                    let folder = format!(r"C:\folder-{index}");
                    remember_dialog_folder_at(&path, &app_id, None, &folder).unwrap();
                });
            }
        });
        for index in 0..20 {
            let app_id = format!("app-{index}.exe");
            let folder = format!(r"C:\folder-{index}");
            assert_eq!(remembered_dialog_folder_at(&path, &app_id, None).unwrap().as_deref(), Some(folder.as_str()));
        }
        let _ = std::fs::remove_file(path);
    }
}
