//! Commander mode's part of the window (see `commander.rs`): Tab / Ctrl+Tab round the sidebar and both panes, the
//! sidebar's own keyboard cursor, the F3–F8 bar, F3 / F4 / F6 on the pointed row, the question before F5 / F6 copy or move, and a
//! folder asked for from outside brought to the tab that shows it. A child module of `workspace.rs`, so it reaches the window's
//! private parts; `workspace.rs` only calls in here, each call behind `crate::commander::enabled()`.

use std::cell::RefCell;

use super::*;
use crate::commander::{FocusFolderTree, MoveOrRename, SIDEBAR_CTX, ViewFile};

/// The window's Commander state: one field of `Workspace`, so a merge touches one line of its struct.
pub(super) struct CommanderState {
    /// The copy question's keyboard (←/→ + Enter), see `transfer_view::QuestionKeyboard`.
    pub(super) transfer_keyboard: crate::transfer_view::QuestionKeyboard,
    sidebar_focus: FocusHandle,
    sidebar_key_active: bool,
    sidebar_cursor: Option<ElementId>,
    /// The sidebar's rows in their order, gathered while it is drawn: what ↑ / ↓ walk.
    sidebar_items: RefCell<Vec<(ElementId, Location)>>,
}

impl CommanderState {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            transfer_keyboard: crate::transfer_view::QuestionKeyboard::new(cx),
            sidebar_focus: cx.focus_handle(),
            sidebar_key_active: false,
            sidebar_cursor: None,
            sidebar_items: RefCell::new(Vec::new()),
        }
    }
}

/// A folder asked for from outside (a link, another program) that a tab already shows, in either pane of any window: that tab and
/// pane come to the front instead of a new tab. `true` when one was found.
pub(super) fn focus_open_folder(loc: &Location, select: bool, cx: &mut App) -> bool {
    let Location::Path(path) = loc else { return false };
    if select {
        return false;
    }
    let list = cx.try_global::<OpenWorkspaces>().map(|g| g.0.clone()).unwrap_or_default();
    for (handle, ws) in list.iter().rev() {
        let Some(ws) = ws.upgrade() else { continue };
        let Some((ix, right)) = ws.read(cx).open_folder_pane(path, cx) else { continue };
        if handle
            .update(cx, |_, window, cx| {
                ws.update(cx, |w, cx| {
                    // Set the pane before activating so the address and filter follow it.
                    w.tabs[ix].right_active = right;
                    w.activate(ix, window, cx);
                    w.focus_file_pane(right, window, cx);
                });
                bring_forward(window);
            })
            .is_ok()
        {
            crate::shell::desktop::open::mark("main: focused the already open folder tab");
            return true;
        }
    }
    false
}

/// Compare folder paths without touching the filesystem or waking an offline drive.
fn same_launch_folder(left: &Path, right: &Path) -> bool {
    if rf_win::ftp::is_ftp(left) || rf_win::ftp::is_ftp(right) {
        return left == right;
    }
    #[cfg(target_os = "windows")]
    {
        let mut right = right.components();
        left.components().all(|part| right.next().is_some_and(|other| part.as_os_str().eq_ignore_ascii_case(other.as_os_str())))
            && right.next().is_none()
    }
    #[cfg(not(target_os = "windows"))]
    {
        left == right
    }
}

fn bring_forward(window: &mut Window) {
    // A request from another program can be denied foreground activation by Windows (as `route_ipc_shown` does).
    let hwnd = crate::look::window::hwnd_of(window);
    if hwnd == 0 || rf_win::switcher::activate::activate(&mut rf_win::switcher::activate::Win32Ops, hwnd) == rf_win::switcher::activate::Outcome::Gone {
        window.activate_window();
    }
}

impl Workspace {
    fn open_folder_pane(&self, path: &Path, cx: &App) -> Option<(usize, bool)> {
        if self.picker.is_some() {
            return None;
        }
        let find = |(ix, tab): (usize, &Tab)| {
            let matches = |right| {
                let view = if right { tab.right.as_ref() } else { Some(&tab.left) };
                view.is_some_and(|v| matches!(v.read(cx).location(), Location::Path(p) if same_launch_folder(p, path)))
            };
            [tab.right_active, !tab.right_active].into_iter().find(|&right| matches(right)).map(|right| (ix, right))
        };
        self.tabs.get(self.active).and_then(|tab| find((self.active, tab))).or_else(|| self.tabs.iter().enumerate().find_map(find))
    }

    /// Tab / Shift+Tab with two panes: sidebar → left pane → right pane, and back. `false`: not handled, the usual walk goes on.
    pub(super) fn commander_cycle(&mut self, in_tree: bool, in_address: bool, forward: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if in_address || self.picker.is_some() || self.tabs[self.active].right.is_none() {
            return false;
        }
        let in_sidebar = in_tree || self.commander.sidebar_focus.is_focused(window);
        let right = self.tabs[self.active].right_active;
        if in_sidebar {
            self.focus_file_pane(!forward, window, cx);
        } else if self.sidebar_visible() && right == forward {
            self.focus_sidebar(window, cx);
        } else {
            self.focus_file_pane(!right, window, cx);
        }
        true
    }

    /// Ctrl+F6 (F6 with the mode off): the other pane, with its keyboard cursor shown.
    pub(super) fn focus_other_file_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_file_pane(!self.tabs[self.active].right_active, window, cx);
    }

    fn focus_file_pane(&mut self, right: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.set_active_pane(right, cx);
        self.focus_active(window, cx);
        if self.tabs[self.active].right.is_some() {
            self.active_tab().clone().update(cx, |view, cx| view.keyboard_entered(cx));
        }
    }

    /// The same rule as `show_sidebar` in `render`.
    fn sidebar_visible(&self) -> bool {
        let width = if self.sidebar_rail { RAIL_W } else { self.sidebar_w };
        self.sidebar_open && self.compact.is_none() && self.viewport_w >= width + 380.0
    }

    fn focus_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.commander.sidebar_cursor.is_none() {
            self.commander.sidebar_cursor = self.commander.sidebar_items.borrow().first().map(|(id, _)| id.clone());
        }
        window.focus(&self.commander.sidebar_focus, cx);
        cx.notify();
    }

    fn sidebar_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.commander.sidebar_focus.is_focused(window) || event.keystroke.modifiers.modified() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let target = {
            let items = self.commander.sidebar_items.borrow();
            if items.is_empty() {
                return;
            }
            let current = self.commander.sidebar_cursor.as_ref().and_then(|cursor| items.iter().position(|(id, _)| id == cursor));
            match key {
                "up" | "down" => {
                    let next = match (current, key) {
                        (Some(i), "up") => i.saturating_sub(1),
                        (Some(i), _) => (i + 1).min(items.len() - 1),
                        (None, "up") => items.len() - 1,
                        (None, _) => 0,
                    };
                    self.commander.sidebar_cursor = Some(items[next].0.clone());
                    None
                }
                "enter" if !event.is_held => Some(items[current.unwrap_or(0)].1.clone()),
                "enter" => None,
                _ => return,
            }
        };
        if let Some(target) = target {
            self.navigate(target, window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The sidebar is drawn anew: its rows are gathered again (see `commander_sidebar_row`).
    pub(super) fn commander_sidebar_begin(&mut self) {
        self.commander.sidebar_items.get_mut().clear();
    }

    /// A sidebar row being drawn: remembered for ↑ / ↓, and `true` when the keyboard cursor is on it.
    pub(super) fn commander_sidebar_row(&self, id: &ElementId, target: &Location) -> bool {
        self.commander.sidebar_items.borrow_mut().push((id.clone(), target.clone()));
        self.commander.sidebar_key_active && self.commander.sidebar_cursor.as_ref() == Some(id)
    }

    /// The sidebar takes the keyboard (Tab reaches it, ↑ / ↓ / Enter walk and open its rows).
    pub(super) fn commander_sidebar_keys(&self, d: Div, cx: &mut Context<Self>) -> Div {
        d.track_focus(&self.commander.sidebar_focus)
            .key_context(SIDEBAR_CTX)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.sidebar_key(event, window, cx)))
    }

    /// Each frame: whether the sidebar's cursor is shown, and the keyboard back to the list when the sidebar went away.
    pub(super) fn commander_sidebar_shown(&mut self, shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.commander.sidebar_key_active = shown && self.commander.sidebar_focus.is_focused(window);
        if !shown && self.commander.sidebar_focus.is_focused(window) {
            self.focus_active(window, cx);
        }
    }

    /// F5 / F6 to the other pane: a question first, as in Total Commander.
    pub(super) fn commander_confirm_transfer(&mut self, kind: rf_win::fileops::Transfer, paths: Vec<PathBuf>, dest: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let title = match kind {
            rf_win::fileops::Transfer::Copy => t!("Diğer panele kopyala"),
            rf_win::fileops::Transfer::Move => t!("Diğer panele taşı"),
        };
        let message = format!("{} ({})\n\n{}: {}", title, paths.len(), t!("Hedef"), dest.display());
        let answer = crate::prompt::ask(title, message, window, cx);
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            if answer.await.unwrap_or(false) {
                let _ = handle.update(cx, |_, _, cx| crate::status_center::transfer(cx, kind, paths, dest));
            }
        })
        .detach();
    }

    /// F4 with two panes: the pointed file, not the marks. `None`: the usual choice (the selection).
    pub(super) fn commander_edit_paths(&self, cx: &App) -> Option<Vec<PathBuf>> {
        if self.picker.is_some() || self.tabs[self.active].right.is_none() {
            return None;
        }
        let view = self.active_tab().read(cx);
        Some(view.preview_target().filter(|(_, entry)| !entry.is_dir()).map(|(path, _)| vec![path]).unwrap_or_default())
    }

    /// The mode's own actions, on the window's root element.
    pub(super) fn commander_actions<E: InteractiveElement>(d: E, cx: &mut Context<Self>) -> E {
        d.on_action(cx.listener(|this, _: &FocusFolderTree, window, cx| {
            if this.picker.is_none() && this.sidebar_visible() && this.active_tab().read(cx).focus.is_focused(window) && !this.focus_tree_for_active_folder(window, cx) {
                this.focus_sidebar(window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &ViewFile, _, cx| this.view_file(cx)))
        .on_action(cx.listener(|this, _: &MoveOrRename, window, cx| {
            if this.picker.is_none() {
                if this.tabs[this.active].right.is_some() {
                    window.dispatch_action(Box::new(MoveToOtherPane), cx);
                } else {
                    window.dispatch_action(Box::new(RenameItem), cx);
                }
            }
        }))
    }

    /// F3: the app picked with Open with › Always for the file's type, Quick Look when there is none (or for a folder).
    fn view_file(&mut self, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            return;
        }
        let Some((path, entry)) = self.active_tab().read(cx).preview_target() else { return };
        #[cfg(target_os = "windows")]
        if !entry.is_dir() && !rf_win::ftp::is_ftp(&path) {
            let check = path.clone();
            // (the registry and the shell may block: off the interface thread)
            let work = cx.background_spawn(async move {
                if !rf_win::shell::has_user_open_choice(&check) || !check.is_file() {
                    return false;
                }
                if let Err(error) = rf_win::shell::open(&check) {
                    log::warn!("F3: could not open {check:?}: {error:#}");
                }
                true
            });
            cx.spawn(async move |this, cx| {
                if !work.await {
                    let _ = this.update(cx, |this, cx| {
                        if this.picker.is_none() && this.active_tab().read(cx).preview_target().is_some_and(|(current, _)| current == path) {
                            this.toggle_quick_look(cx);
                        }
                    });
                }
            })
            .detach();
            return;
        }
        #[cfg(not(target_os = "windows"))]
        let _ = (path, entry);
        self.toggle_quick_look(cx);
    }

    /// The F3–F8 bar at the bottom of the window (clickable).
    pub(super) fn render_file_actions(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = self.active_tab().read(cx);
        let has_selection = !view.selection_paths().is_empty();
        let pointed = view.preview_target();
        let can_preview = pointed.is_some();
        let can_create = view.location().path().is_some_and(|path| crate::archive_view::split(path).is_none());
        let has_other_pane = self.tabs[self.active].right.is_some();
        let can_edit = if has_other_pane { pointed.is_some_and(|(_, entry)| !entry.is_dir()) } else { has_selection };
        let actions: [(&str, &str, bool, Option<Box<dyn Action>>); 7] = [
            ("F3", t!("Hızlı Bakış"), can_preview, Some(Box::new(ViewFile))),
            ("F4", t!("Metin düzenleyici (F4)").trim_end_matches(" (F4)"), can_edit, Some(Box::new(EditFiles))),
            ("F5", t!("Kopyala"), has_selection && has_other_pane, Some(Box::new(CopyToOtherPane))),
            ("F6", if has_other_pane { t!("Diğer panele taşı") } else { t!("Yeniden adlandır") }, has_selection, Some(Box::new(MoveOrRename))),
            ("F7", t!("Yeni klasör"), can_create, Some(Box::new(NewFolder))),
            ("F8", t!("Sil"), has_selection, Some(Box::new(DeleteItems))),
            ("Alt+F4", t!("Kapat"), true, None),
        ];
        h_flex()
            .w_full()
            .h(px(32.))
            .flex_shrink_0()
            .px_2()
            .gap_1()
            .border_t_1()
            .border_color(p.border)
            .bg(p.toolbar_bg)
            .children(actions.into_iter().map(|(key, label, enabled, action)| {
                h_flex()
                    .id(key.to_owned())
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .px_1()
                    .items_center()
                    .justify_center()
                    .rounded(theme::RADIUS_SM)
                    .text_sm()
                    .text_color(if enabled { p.text } else { p.text_tertiary })
                    .child(div().flex_shrink_0().text_color(p.text_secondary).child(key.to_owned()))
                    .child(div().truncate().child(label.to_owned()))
                    .when(enabled, |button| {
                        button.hover(|style| style.bg(p.hover)).active(|style| style.bg(p.pressed)).on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                if let Some(action) = &action {
                                    this.focus_active(window, cx);
                                    window.dispatch_action(action.boxed_clone(), cx);
                                } else {
                                    rf_win::bench::post_close(crate::look::window::hwnd_of(window));
                                }
                            },
                        ))
                    })
            }))
    }
}
