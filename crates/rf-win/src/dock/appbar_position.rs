use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rf_shellguard::cli::{APPBAR_POSITION_ARG, APPBAR_POSITION_REPLY};
use windows::Win32::Foundation::{HANDLE, HWND, RECT, WAIT_OBJECT_0};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetWindowThreadProcessId, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_QS_SENDMESSAGE,
    PeekMessageW, QS_SENDMESSAGE,
};
use windows::core::w;

thread_local! {
    static CLIENT: RefCell<Option<PositionClient>> = const { RefCell::new(None) };
}

pub(super) fn owns_first_tray() -> bool {
    unsafe {
        let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) else { return false };
        let mut pid = 0;
        GetWindowThreadProcessId(tray, Some(&mut pid));
        pid == std::process::id()
    }
}

pub(super) fn close() {
    CLIENT.with_borrow_mut(|slot| { slot.take(); });
}

pub(super) fn position(message: u32, hwnd: HWND, rc: RECT) -> Option<RECT> {
    CLIENT.with_borrow_mut(|slot| {
        if slot.is_none() {
            let guard = std::env::current_exe().ok()?.with_file_name(crate::taskbar_hide::GUARD_FILE);
            let child = Command::new(guard)
                .args(["--check", APPBAR_POSITION_ARG]).arg(std::process::id().to_string())
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()
                .inspect_err(|error| log::warn!("dock: could not start the AppBar position worker: {error}")).ok()?;
            *slot = Some(PositionClient(child));
        }
        match slot.as_mut()?.request(message, hwnd, rc) {
            Ok(rect) => Some(rect),
            Err(error) => {
                log::warn!("dock: AppBar position worker: {error}");
                slot.take();
                None
            }
        }
    })
}

struct PositionClient(Child);

impl PositionClient {
    fn request(&mut self, message: u32, hwnd: HWND, rect: RECT) -> io::Result<RECT> {
        let input = self.0.stdin.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        writeln!(input, "{} {} {} {} {} {}", message, hwnd.0 as usize, rect.left, rect.top, rect.right, rect.bottom)?;
        let output = self.0.stdout.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        let pipe = HANDLE(output.as_raw_handle());
        let mut reply = [0u8; 20];
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut available = 0;
            unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut available), None)?; }
            if available as usize >= reply.len() { break }
            if Instant::now() >= deadline { return Err(io::ErrorKind::TimedOut.into()) }
            unsafe {
                if MsgWaitForMultipleObjectsEx(None, 8, QS_SENDMESSAGE, MWMO_INPUTAVAILABLE) == WAIT_OBJECT_0 {
                    let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_QS_SENDMESSAGE);
                }
            }
        }
        output.read_exact(&mut reply)?;
        if reply[..4] != APPBAR_POSITION_REPLY { return Err(io::ErrorKind::InvalidData.into()) }
        let [left, top, right, bottom] = std::array::from_fn(|index| {
            let start = 4 + index * 4;
            i32::from_le_bytes(reply[start..start + 4].try_into().unwrap())
        });
        Ok(RECT { left, top, right, bottom })
    }
}

impl Drop for PositionClient {
    fn drop(&mut self) {
        self.0.stdin.take();
        if unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), 200) } != WAIT_OBJECT_0 {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}
