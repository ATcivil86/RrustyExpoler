//! Which presses on the cover window may activate it. Pure.
//!
//! Explorer's desktop is activatable anywhere it is clicked (both icons and empty space), while staying directly above Explorer's
//! desktop in the z-order: keyboard shortcuts (Ctrl+A, Ctrl+V, F5, Delete, F2, arrows, type-to-select) and mouse capture belong to the
//! clicked desktop monitor immediately without bringing it in front of any open application window.

use crate::desktop::geom::Rect;

/// `WM_MOUSEACTIVATE` replies.
pub const MA_ACTIVATE: isize = 1;
pub const MA_NOACTIVATE: isize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    Activate,
    NoActivate,
}

impl Activation {
    /// The value the window procedure returns for `WM_MOUSEACTIVATE`.
    pub fn reply(self) -> isize {
        match self {
            Activation::Activate => MA_ACTIVATE,
            Activation::NoActivate => MA_NOACTIVATE,
        }
    }
}

/// Every press on a cover window activates it so the clicked monitor receives keyboard shortcuts (such as Ctrl+A) and reliable mouse
/// capture while z-order keeps it below normal windows.
pub fn on_mouse_activate(_cursor: (i32, i32), _hot: &[Rect], _known: bool) -> Activation {
    Activation::Activate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_on_an_icon_activates() {
        let hot = [Rect::new(10, 10, 90, 100), Rect::new(10, 110, 90, 200)];
        assert_eq!(on_mouse_activate((50, 50), &hot, true), Activation::Activate);
        assert_eq!(on_mouse_activate((50, 150), &hot, true), Activation::Activate);
        assert_eq!(on_mouse_activate((10, 10), &hot, true), Activation::Activate);
    }

    #[test]
    fn a_press_on_empty_space_or_empty_desktop_also_activates_for_keyboard_and_marquee() {
        let hot = [Rect::new(10, 10, 90, 100)];
        assert_eq!(on_mouse_activate((500, 500), &hot, true), Activation::Activate);
        assert_eq!(on_mouse_activate((5, 5), &[], true), Activation::Activate);
        assert_eq!(on_mouse_activate((5, 5), &[], false), Activation::Activate);
    }

    #[test]
    fn the_replies_are_the_win32_values() {
        assert_eq!(Activation::Activate.reply(), 1);
        assert_eq!(Activation::NoActivate.reply(), 3);
    }
}
