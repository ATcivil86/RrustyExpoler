//! End-to-end semantics of the dialog wrapper's live session, without rustyfiles' UI: the
//! in-process DLL serves FileOpenDialog and this same binary, re-run with `--pick`, plays the
//! stand-in picker. The app's opening events and live getters are asserted.
//!
//! `cargo test -p rf-dialog --test semantics`

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use windows::Win32::Foundation::{ERROR_CANCELLED, S_FALSE};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, IClassFactory};
use windows::Win32::System::Ole::IOleWindow;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileDialog, IFileDialogEvents, IFileDialogEvents_Impl, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
    SIGDN_FILESYSPATH,
};
use windows::core::{GUID, Interface, PCWSTR, PWSTR, Ref, Result, w};
use windows_core::implement;

#[path = "support/mock_picker.rs"]
mod mock_picker;

fn text(p: PWSTR) -> String {
    unsafe { p.to_string() }.unwrap_or_default()
}

/// The item's file-system path (the tests use file-system items only).
fn item_path(item: &IShellItem) -> String {
    unsafe {
        match item.GetDisplayName(SIGDN_FILESYSPATH) {
            Ok(p) => {
                let s = text(p);
                CoTaskMemFree(Some(p.0 as *const c_void));
                s
            }
            Err(_) => String::new(),
        }
    }
}

#[implement(IFileDialogEvents)]
struct Sink {
    log: Rc<RefCell<Vec<String>>>,
    /// Say no to the folder the dialog is about to open (the opening `OnFolderChanging`).
    deny_start: bool,
    /// Call `Close(ERROR_CANCELLED)` from the opening `OnFolderChange`.
    close_start: bool,
}

impl Sink_Impl {
    fn push(&self, line: String) {
        self.log.borrow_mut().push(line);
    }
}

impl IFileDialogEvents_Impl for Sink_Impl {
    fn OnFileOk(&self, dialog: Ref<IFileDialog>) -> Result<()> {
        let mut line = "OnFileOk".to_string();
        if let Ok(dialog) = dialog.ok() {
            if let Ok(item) = unsafe { dialog.GetResult() } {
                line += &format!(" result={}", item_path(&item));
            }
            if let Ok(window) = dialog.cast::<IOleWindow>().and_then(|w| unsafe { w.GetWindow() }) {
                line += &format!(" window={:#x}", window.0 as isize);
            }
        }
        self.push(line);
        Ok(())
    }

    fn OnFolderChanging(&self, _: Ref<IFileDialog>, folder: Ref<IShellItem>) -> Result<()> {
        let mut line = "OnFolderChanging".to_string();
        if let Ok(folder) = folder.ok() {
            line += &format!(" folder={}", item_path(folder));
        }
        self.push(line);
        if self.deny_start {
            Err(windows::core::Error::from_hresult(S_FALSE))
        } else {
            Ok(())
        }
    }

    fn OnFolderChange(&self, dialog: Ref<IFileDialog>) -> Result<()> {
        let mut line = "OnFolderChange".to_string();
        if let Ok(dialog) = dialog.ok() {
            if let Ok(folder) = unsafe { dialog.GetFolder() } {
                line += &format!(" folder={}", item_path(&folder));
            }
            if self.close_start {
                let _ = unsafe { dialog.Close(ERROR_CANCELLED.to_hresult()) };
            }
        }
        self.push(line);
        Ok(())
    }

    fn OnSelectionChange(&self, dialog: Ref<IFileDialog>) -> Result<()> {
        let mut line = "OnSelectionChange".to_string();
        if let Ok(dialog) = dialog.ok() {
            if let Ok(name) = unsafe { dialog.GetFileName() } {
                line += &format!(" name={}", text(name));
            }
            if let Ok(open) = dialog.cast::<IFileOpenDialog>() {
                if let Ok(items) = unsafe { open.GetResults() }
                    && let Ok(n) = unsafe { items.GetCount() }
                {
                    line += &format!(" results={n}");
                }
                if let Ok(items) = unsafe { open.GetSelectedItems() }
                    && let Ok(n) = unsafe { items.GetCount() }
                {
                    line += &format!(" selected={n}");
                    if let Ok(item) = unsafe { items.GetItemAt(0) } {
                        line += &format!(" selected_path={}", item_path(&item));
                    }
                }
            }
            if let Ok(item) = unsafe { dialog.GetCurrentSelection() } {
                let path = item_path(&item);
                if !path.is_empty() {
                    line += &format!(" current={path}");
                }
            }
            if let Ok(folder) = unsafe { dialog.GetFolder() } {
                let path = item_path(&folder);
                if !path.is_empty() {
                    line += &format!(" folder={path}");
                }
            }
        }
        self.push(line);
        Ok(())
    }

    fn OnShareViolation(
        &self,
        _: Ref<IFileDialog>,
        _: Ref<IShellItem>,
    ) -> Result<windows::Win32::UI::Shell::FDE_SHAREVIOLATION_RESPONSE> {
        Ok(Default::default())
    }

    fn OnTypeChange(&self, dialog: Ref<IFileDialog>) -> Result<()> {
        let mut line = "OnTypeChange".to_string();
        if let Ok(dialog) = dialog.ok() {
            if let Ok(index) = unsafe { dialog.GetFileTypeIndex() } {
                line += &format!(" index={index}");
            }
            if let Ok(name) = unsafe { dialog.GetFileName() } {
                line += &format!(" name={}", text(name));
            }
        }
        self.push(line);
        Ok(())
    }

    fn OnOverwrite(
        &self,
        _: Ref<IFileDialog>,
        _: Ref<IShellItem>,
    ) -> Result<windows::Win32::UI::Shell::FDE_OVERWRITE_RESPONSE> {
        Ok(Default::default())
    }
}

fn main() {
    // The DLL starts the "picker" by running this binary with `--pick <pipe>`.
    if std::env::args().any(|a| a == "--pick") {
        mock_picker::run();
        return;
    }
    match run_checks() {
        Ok(()) => println!("semantics: PASS"),
        Err(e) => {
            eprintln!("semantics: FAIL: {e:?}");
            std::process::exit(1);
        }
    }
}

fn run_checks() -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let dir = std::env::temp_dir().join(format!("rf-foundation-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let dir = std::fs::canonicalize(&dir)
        .map(|p| std::path::PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\").to_string()))
        .unwrap_or(dir);
    let picked = dir.join("picked.txt");
    std::fs::write(&picked, b"picked").unwrap();
    let dir_text = dir.to_string_lossy().into_owned();
    let picked_text = picked.to_string_lossy().into_owned();
    unsafe {
        std::env::set_var("RF_TEST_SELECTED", &picked_text);
        std::env::set_var("RF_TEST_FOLDER", &dir_text);
    }

    // The DLL starts the picker beside this exe, named by the sidecar. This binary is both the
    // app and (re-run with `--pick`) the stand-in picker.
    let exe = std::env::current_exe()?;
    let exe_dir = exe.parent().expect("the test binary's folder");
    std::fs::write(exe_dir.join("rustyfiles-exe.txt"), exe.display().to_string())?;

    let dialog = new_dialog(&dir_text)?;

    let log = Rc::new(RefCell::new(Vec::new()));
    let sink: IFileDialogEvents = Sink { log: log.clone(), deny_start: false, close_start: false }.into();
    let cookie = unsafe { dialog.Advise(&sink)? };
    let shown = unsafe { dialog.Show(None) };
    unadvise(&dialog, cookie);
    shown?;

    let lines = log.borrow();
    println!("events:\n{}", lines.join("\n"));
    let expected = [
        "OnTypeChange index=1",
        &format!("OnFolderChanging folder={dir_text}"),
        &format!("OnFolderChange folder={dir_text}"),
        "OnSelectionChange name=start.txt results=0 selected=0",
    ];
    for (i, want) in expected.iter().enumerate() {
        let line = lines.get(i).unwrap_or_else(|| panic!("event {i} missing; log: {lines:?}"));
        assert!(line.starts_with(want), "event {i}: expected {want:?}, got {line:?}");
    }
    let all = lines.join("\n");
    assert!(
        all.contains(&format!("OnSelectionChange name=picked.txt results=1 selected=1 selected_path={picked_text} current={picked_text} folder={dir_text}")),
        "the live selection; log: {all}"
    );
    assert!(all.contains(&format!("OnFolderChange folder={dir_text}")), "the live folder; log: {all}");
    assert!(all.contains("OnTypeChange index=2"), "the live type; log: {all}");
    assert!(all.contains("OnTypeChange index=2 name=typed.txt"), "the live name; log: {all}");
    assert!(all.contains(&format!("OnFileOk result={picked_text} window=0x1234")), "the answer and window; log: {all}");

    // The opening `OnFolderChanging` may refuse the starting folder: Show answers
    // ERROR_CANCELLED and no picker request is sent.
    let dialog = new_dialog(&dir_text)?;
    let log = Rc::new(RefCell::new(Vec::new()));
    let sink: IFileDialogEvents = Sink { log: log.clone(), deny_start: true, close_start: false }.into();
    let cookie = unsafe { dialog.Advise(&sink)? };
    let shown = unsafe { dialog.Show(None) };
    unadvise(&dialog, cookie);
    let e = shown.expect_err("the start folder is refused");
    assert_eq!(e.code(), ERROR_CANCELLED.to_hresult(), "{e:?}");
    assert!(log.borrow().iter().any(|l| l.starts_with("OnFolderChanging")), "the veto was asked; log: {:?}", log.borrow());

    // `Close` from an opening handler ends the dialog with the app's HRESULT.
    let dialog = new_dialog(&dir_text)?;
    let log = Rc::new(RefCell::new(Vec::new()));
    let sink: IFileDialogEvents = Sink { log: log.clone(), deny_start: false, close_start: true }.into();
    let cookie = unsafe { dialog.Advise(&sink)? };
    let shown = unsafe { dialog.Show(None) };
    unadvise(&dialog, cookie);
    let e = shown.expect_err("the app closed the dialog while opening");
    assert_eq!(e.code(), ERROR_CANCELLED.to_hresult(), "{e:?}");
    assert!(log.borrow().iter().any(|l| l.starts_with("OnFolderChange")), "the opening round ran; log: {:?}", log.borrow());
    Ok(())
}

/// A dialog set up like the app asks: two file types, the test folder, a starting name.
fn new_dialog(dir_text: &str) -> Result<IFileDialog> {
    let mut f: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { rustyfiles_dialog::DllGetClassObject(&FileOpenDialog as *const GUID, &IClassFactory::IID, &mut f) };
    assert!(hr.is_ok(), "class object: {hr:?}");
    let factory = unsafe { IClassFactory::from_raw(f) };
    let dialog: IFileDialog = unsafe { factory.CreateInstance::<Option<&windows::core::IUnknown>, IFileDialog>(None)? };
    unsafe {
        dialog.SetTitle(w!("semantics"))?;
        let filters = [
            COMDLG_FILTERSPEC { pszName: w!("All"), pszSpec: w!("*.*") },
            COMDLG_FILTERSPEC { pszName: w!("Text"), pszSpec: w!("*.txt") },
        ];
        dialog.SetFileTypes(&filters)?;
        dialog.SetFileTypeIndex(1)?;
        let folder: IShellItem = SHCreateItemFromParsingName(PCWSTR(utf16(dir_text).as_ptr()), None)?;
        dialog.SetFolder(&folder)?;
        dialog.SetFileName(w!("start.txt"))?;
    }
    Ok(dialog)
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `IFileDialog::Unadvise`, kept out of the `unsafe` block above for readability.
fn unadvise(dialog: &IFileDialog, cookie: u32) {
    unsafe {
        let _ = dialog.Unadvise(cookie);
    }
}
