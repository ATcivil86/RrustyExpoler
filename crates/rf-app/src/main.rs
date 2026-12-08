#![windows_subsystem = "windows"]

fn main() {
    // A window program in every build, debug included: the COM launcher starts this exe for a folder verb's delegate
    // (rf_win::open_delegate) with no terminal, and a console program would flash a console window on every folder open.
    // A debug build started from a terminal attaches to it instead, so the log still shows there.
    #[cfg(debug_assertions)]
    attach_parent_console();
    rf_app::main();
}

/// For a debug build started from a terminal: shows stdout/stderr there, as the console program it used to be did.
/// Nothing happens when it was started by the COM launcher or Explorer (there is no console to attach to), or when the
/// output is redirected already.
#[cfg(debug_assertions)]
fn attach_parent_console() {
    use std::os::windows::io::AsRawHandle;

    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> isize;
        fn AttachConsole(pid: u32) -> i32;
        fn SetStdHandle(which: u32, handle: isize) -> i32;
    }
    const STD_OUTPUT: u32 = -11i32 as u32;
    const STD_ERROR: u32 = -12i32 as u32;
    const PARENT: u32 = u32::MAX;
    unsafe {
        // a redirected handle (a pipe, a file) is already usable and is left alone
        let err = GetStdHandle(STD_ERROR);
        if err != 0 && err != -1 {
            return;
        }
        if AttachConsole(PARENT) == 0 {
            return;
        }
        if let Ok(con) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            let handle = con.as_raw_handle() as isize;
            let _ = SetStdHandle(STD_ERROR, handle);
            let _ = SetStdHandle(STD_OUTPUT, handle);
            // (the standard handles point into this file; it stays open for the life of the process)
            std::mem::forget(con);
        }
    }
}
