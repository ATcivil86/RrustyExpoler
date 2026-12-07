//! Commander mode's part of the file list (see `crate::commander`): the keyboard cursor moves apart from the marks
//! (Space marks, Esc clears), and a `[..]` row heads the list (↑ from the first row, Enter or a double click goes up). A child
//! module of `folder_view.rs`, so it reaches the view's private parts; `folder_view.rs` keeps the calls, and with the mode off
//! [`FolderView::uses_keyboard_marks`] and [`FolderView::has_parent_row`] are false, which leaves every call site as it was.

use super::*;

impl FolderView {
    /// Two panes, not a file dialog, and the mode on: the cursor moves apart from the marks.
    pub(super) fn uses_keyboard_marks(&self) -> bool {
        crate::commander::enabled() && self.dual && !self.picking
    }

    pub(super) fn point_at(&mut self, vi: usize) {
        self.parent_row_focused = false;
        if self.uses_keyboard_marks() {
            self.cursor = Some(vi);
            self.anchor = Some(vi);
        } else {
            self.select_only(vi);
        }
    }

    pub(super) fn toggle_cursor_selection(&mut self, cx: &mut Context<Self>) {
        if self.parent_row_focused {
            return;
        }
        if let Some(&ei) = self.cursor.and_then(|vi| self.visible.get(vi)) {
            if !self.selected.remove(&ei) {
                self.selected.insert(ei);
            }
            cx.notify();
        }
    }

    pub(super) fn shows_marking_cursor(&self, vi: usize, window: &Window) -> bool {
        !self.parent_row_focused && self.uses_keyboard_marks() && self.cursor == Some(vi) && self.focus.is_focused(window)
    }

    /// The `[..]` row heads the list: a real folder with a parent, not a file dialog, and the mode on.
    pub(super) fn has_parent_row(&self) -> bool {
        crate::commander::enabled() && !self.picking && matches!(self.location(), Location::Path(_)) && self.location().parent().is_some()
    }

    pub(super) fn focus_parent_row(&mut self, cx: &mut Context<Self>) {
        // Navigation has focus without becoming part of the file selection.
        self.parent_row_focused = true;
        self.focus_walk = false;
        self.cursor = None;
        self.anchor = None;
        cx.notify();
    }

    pub(super) fn move_vertical(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.renaming.is_some() {
            return;
        }
        let step = self.row_step();
        if self.parent_row_focused {
            if !down || self.visible.is_empty() {
                return;
            }
            self.cursor = None;
        } else if !down && self.has_parent_row() && self.cursor.is_none_or(|row| row < step as usize) {
            self.focus_parent_row(cx);
            return;
        } else if self.visible.is_empty() && self.has_parent_row() {
            self.focus_parent_row(cx);
            return;
        }
        self.move_cursor(if down { step } else { -step }, false, cx);
    }

    pub(super) fn render_parent_row(&self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("parent-directory")
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(self.row_h())
            .mx(px(6.))
            .px(px(4.))
            .gap(px(8.))
            .rounded(theme::RADIUS_SM)
            .cursor_pointer()
            .hover(|row| row.bg(p.hover))
            .when(self.parent_row_focused && self.focus.is_focused(window), |row| {
                row.child(div().absolute().inset_0().rounded(theme::RADIUS_SM).border_1().border_color(p.accent))
            })
            .child(Icon::new(L::ArrowUp).size(px(16.)).text_color(p.text))
            .child("[..]")
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                this.commit_rename_if_open(window, cx);
                window.focus(&this.focus, cx);
                this.focus_parent_row(cx);
                if is_second_click(ev.click_count) {
                    this.up(cx);
                }
                cx.stop_propagation();
            }))
            .into_any_element()
    }
}
