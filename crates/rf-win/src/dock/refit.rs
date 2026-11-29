//! After the work area changes, the maximised windows that laid themselves out for the old one are asked to measure their frame again.
//!
//! WHY. The dock changes the work area: it hides Windows' taskbar when it starts, reserves its band or none (auto-hide, the mini
//! dock), and gives the taskbar back when it stops. Windows then resizes every maximised window to the new work area, and most programs
//! follow. Some that draw their own title bar do not: they answer the resize with the frame they computed for the OLD work area and lay
//! their contents under the window's invisible borders, cut off at every edge, until they are maximised again. Seen on a user's PC
//! with Telegram (Qt): a client area of 2576 x 1456 in a visible frame of 2560 x 1440, after the dock started. One
//! `SWP_FRAMECHANGED` (the program is asked for `WM_NCCALCSIZE` again, nothing is moved or resized) set it right, without the flicker of
//! maximising it again; the same was measured right after a work area change.
//!
//! WHAT IS TOUCHED. Only a visible maximised window of another process whose client area is bigger than its visible frame
//! ([`overflows`]): a window that is right is left alone. The call is asynchronous (`SWP_ASYNCWINDOWPOS`), so a program that hangs does
//! not hold the dock, and it neither activates the window nor changes its place, size or order. A program whose own frame is always
//! wider than the window (one that is cut whatever the work area is) is asked once per change and stays as it is.

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindowVisible, IsZoomed, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
};
use windows::core::BOOL;

/// How long after a work area change the windows are looked at: the programs have had the change and resized by then.
pub const AFTER_MS: u64 = 600;

/// Whether a maximised window's client area (`client`: its width and height) is bigger than its visible frame (`frame`, the extended
/// frame bounds): its contents lie under the invisible borders.
pub fn overflows(client: (i32, i32), frame: (i32, i32)) -> bool {
    frame.0 > 0 && frame.1 > 0 && (client.0 > frame.0 || client.1 > frame.1)
}

/// Looks at every visible maximised window of another process and asks those whose contents overflow their frame to measure it again.
/// Returns how many were asked. Read-only for every other window; quick (a few calls a window); safe on any thread.
pub fn refit_maximized() -> usize {
    let mut found: Vec<isize> = Vec::new();
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the Vec the caller passed, alive for the call.
        let found = unsafe { &mut *(lp.0 as *mut Vec<isize>) };
        if unsafe { IsWindowVisible(h).as_bool() && IsZoomed(h).as_bool() } {
            found.push(h.0 as isize);
        }
        BOOL(1)
    }
    // SAFETY: the callback only reads window state and writes into the Vec behind lp.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut Vec<isize> as isize));
    }
    let me = unsafe { GetCurrentProcessId() };
    let mut asked = 0;
    for hwnd in found {
        let h = HWND(hwnd as *mut _);
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        if pid == me {
            continue;
        }
        let (mut c, mut f) = (RECT::default(), RECT::default());
        // SAFETY: plain reads; a window that went meanwhile fails and is skipped.
        let read = unsafe {
            GetClientRect(h, &mut c).is_ok()
                && DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut RECT as *mut _, size_of::<RECT>() as u32).is_ok()
        };
        if !read || !overflows((c.right - c.left, c.bottom - c.top), (f.right - f.left, f.bottom - f.top)) {
            continue;
        }
        // SAFETY: asks for a new frame only: no move, size, order or activation, and without waiting for the window's thread.
        let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        if unsafe { SetWindowPos(h, None, 0, 0, 0, 0, flags) }.is_ok() {
            asked += 1;
        }
    }
    asked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_bigger_than_the_frame_overflows() {
        // (Telegram on a 2560 x 1440 monitor after the work area grew: its contents under the 8 px borders)
        assert!(overflows((2576, 1456), (2560, 1440)));
        assert!(overflows((2576, 1440), (2560, 1440)), "wider only");
        assert!(overflows((2560, 1441), (2560, 1440)), "taller only");
    }

    #[test]
    fn a_client_that_fits_its_frame_is_left_alone() {
        assert!(!overflows((2560, 1440), (2560, 1440)));
        // (a window with its own title bar: the client is smaller than the frame)
        assert!(!overflows((2544, 1392), (2560, 1440)));
        // a frame that could not be measured is no reason to touch the window
        assert!(!overflows((2576, 1456), (0, 0)));
    }
}
