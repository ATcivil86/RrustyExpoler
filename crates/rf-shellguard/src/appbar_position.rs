use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use rf_shellguard::cli::{APPBAR_POSITION_ARG, APPBAR_POSITION_REPLY};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Shell::{ABE_BOTTOM, ABM_QUERYPOS, ABM_SETPOS, APPBARDATA, SHAppBarMessage};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId};

pub(super) fn run(arguments: &[OsString]) -> ExitCode {
    let [check, mode, owner] = arguments else { return ExitCode::from(2) };
    if check != "--check" || mode != APPBAR_POSITION_ARG { return ExitCode::from(2) }
    let Some(owner_pid) = owner.to_str().and_then(|pid| pid.parse::<u32>().ok()).filter(|pid| *pid != 0) else {
        return ExitCode::from(2);
    };
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
    match serve(owner_pid, io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn serve(owner_pid: u32, input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    for request in input.lines() {
        let rect = position(owner_pid, &request?).unwrap_or_default();
        let mut reply = [0; 20];
        reply[..4].copy_from_slice(&APPBAR_POSITION_REPLY);
        for (field, coordinate) in reply[4..].chunks_exact_mut(4).zip([rect.left, rect.top, rect.right, rect.bottom]) {
            field.copy_from_slice(&coordinate.to_le_bytes());
        }
        output.write_all(&reply)?;
        output.flush()?;
    }
    Ok(())
}

fn position(owner_pid: u32, request: &str) -> Option<RECT> {
    let mut fields = request.split_ascii_whitespace();
    let message = fields.next()?.parse().ok()?;
    if !matches!(message, ABM_QUERYPOS | ABM_SETPOS) { return None }
    let hwnd = HWND(fields.next()?.parse::<usize>().ok()? as *mut _);
    let mut coordinate = || fields.next()?.parse::<i32>().ok();
    let rc = RECT { left: coordinate()?, top: coordinate()?, right: coordinate()?, bottom: coordinate()? };
    if fields.next().is_some() || rc.left >= rc.right || rc.top >= rc.bottom { return None }
    let mut pid = 0;
    let mut class_name = [0u16; 64];
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let length = GetClassNameW(hwnd, &mut class_name) as usize;
        if pid != owner_pid || !class_name[..length].iter().copied().eq("RustyfilesDockAppBar".encode_utf16()) { return None }
        let mut bar = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: hwnd, uEdge: ABE_BOTTOM, rc, ..Default::default() };
        (SHAppBarMessage(message, &mut bar) != 0).then_some(bar.rc)
    }
}
