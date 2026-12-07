//! Commander mode: an optional two-pane keyboard workflow (Settings › Files › Details view › "Commander mode", off by default).
//!
//! On: a `[..]` row heads each folder, the keyboard cursor moves apart from the marks (Space marks, Esc clears), F3–F8 act on the
//! panes and a bar at the bottom shows them, Tab / Shift+Tab / Ctrl+Tab walk the sidebar and both panes, a copy question answers
//! to ←/→ + Enter, and a folder asked for from outside comes to the tab that already shows it. Off: every one of these behaves as
//! it does without the mode.
//!
//! WHY one module and a flag: the behaviour lives here and in the `commander_*.rs` files next to the file each one extends (as
//! child modules, so they can reach that file's private parts); the existing files keep only short hooks that ask [`enabled`].
//! That keeps the change to the everyday code paths small, and with the mode off nothing new runs.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::KeyBinding;

use crate::actions::*;
use crate::t;

gpui_kit::actions!(
    rustyfiles,
    [
        /// Ctrl+Tab in a pane: the keyboard to the folder tree (or the sidebar), the pane stays the one the tree opens folders in.
        FocusFolderTree,
        /// F3: the file in the app picked with Open with › Always; Quick Look when none is set.
        ViewFile,
        /// F6: move to the other pane, or rename with a single pane.
        MoveOrRename,
    ]
);

/// The sidebar's key context; the sidebar takes the keyboard only in Commander mode.
pub const SIDEBAR_CTX: &str = "Sidebar";
static ON: AtomicBool = AtomicBool::new(false);

/// Whether Commander mode is on. A plain flag (kept in step by `Settings::apply_side_effects`), so code without a `cx` can ask.
pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

pub(crate) fn sync(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// The file list's key context: the usual one, plus `commander` while the mode is on (the mode's keys are bound in
/// `FolderView && commander`).
pub fn folder_context() -> &'static str {
    context_for(enabled())
}

fn context_for(on: bool) -> &'static str {
    if on { "FolderView commander" } else { FOLDER_CTX }
}

/// A shortcut shown in a label: the usual one, or the one the mode binds instead.
pub fn key_label(usual: &'static str, commander: &'static str) -> &'static str {
    if enabled() { commander } else { usual }
}

/// A key of the copy conflict dialog (`conflict_dialog.rs`) as its handler should read it. In the mode the answers sit in a row, so
/// ← / → move like ↑ / ↓, and a held Enter (the Enter that started the copy, still down) answers nothing: "" is a key that does nothing.
pub fn dialog_key(key: &str, held: bool) -> &str {
    if !enabled() {
        return key;
    }
    match key {
        "enter" if held => "",
        "left" => "up",
        "right" => "down",
        _ => key,
    }
}

/// The mode's keys. Bound after the defaults (see `actions::bind`): a binding of the focused list's own context ties in depth with a
/// global one, and the later binding wins the tie. With the mode off their context never matches and the default keys answer.
pub(crate) fn bindings() -> Vec<KeyBinding> {
    let f = Some("FolderView && commander");
    let side = Some(SIDEBAR_CTX);
    vec![
        KeyBinding::new("tab", FocusNextPane, side),
        KeyBinding::new("shift-tab", FocusPrevPane, side),
        KeyBinding::new("f3", ViewFile, f),
        KeyBinding::new("f5", CopyToOtherPane, f),
        KeyBinding::new("f6", MoveOrRename, f),
        KeyBinding::new("f7", NewFolder, f),
        KeyBinding::new("f8", DeleteItems, f),
        KeyBinding::new("ctrl-f6", SwitchPane, f),
        KeyBinding::new("ctrl-f6", SwitchPane, side),
        KeyBinding::new("ctrl-tab", FocusFolderTree, f),
    ]
}


/// The mode's keys as Settings lists them under the switch (shown on or off, so the list says what the switch would give). Each one
/// is checked against the bindings: `bindings()` here, the defaults in `actions::bind`, and the question's own keys
/// (`commander_transfer.rs`).
pub(crate) fn key_list() -> [(&'static str, &'static str); 16] {
    [
        ("↑ / ↓", t!("Move the cursor (marks stay)")),
        ("Space", t!("Mark / unmark")),
        ("Esc", t!("Clear the marks")),
        ("Enter [..]", t!("Go to the parent folder")),
        ("F3", t!("View (the Open with app, or Quick Look)")),
        ("F4", t!("Metin düzenleyicide düzenle")),
        ("F5", t!("Diğer panele kopyala")),
        ("F6", t!("Move to the other pane (rename with one pane)")),
        ("F7", t!("Yeni klasör")),
        ("F8", t!("Sil")),
        ("Alt+F4", t!("Kapat")),
        ("Tab / Shift+Tab", t!("Cycle sidebar → left pane → right pane")),
        ("Ctrl+Tab", t!("Go to the folder tree")),
        ("Ctrl+F6", t!("Switch panes")),
        ("Ctrl+R", t!("Yenile")),
        ("← / → + Enter", t!("Answer the name conflict question")),
    ]
}

/// [`key_list`] drawn in two columns of "key  what it does" under the setting's words, in the description's small grey text.
pub(crate) fn render_key_list(p: &crate::theme::Palette) -> gpui_kit::AnyElement {
    use gpui_kit::component::{h_flex, v_flex};
    use gpui_kit::*;
    let keys = key_list();
    let (left, right) = keys.split_at(keys.len().div_ceil(2));
    let column = |rows: &[(&'static str, &'static str)]| {
        v_flex().flex_1().min_w(px(220.)).gap_0p5().children(rows.iter().map(|(key, what)| {
            h_flex()
                .items_start()
                .gap_2()
                .child(div().w(px(104.)).flex_shrink_0().text_color(p.text).child(*key))
                .child(div().flex_1().min_w_0().child(*what))
        }))
    };
    // (indented to line up with the title, past the row's icon: 16 px padding + 18 px icon + 16 px gap)
    h_flex()
        .items_start()
        .flex_wrap()
        .gap_x_6()
        .gap_y_0p5()
        .pl(px(50.))
        .pr_4()
        .pb_3()
        .text_xs()
        .text_color(p.text_secondary)
        .child(column(left))
        .child(column(right))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_is_off_by_default_and_survives_a_round_trip() {
        let d = crate::settings::Settings::default();
        assert!(!d.commander_mode, "a new setting is off by default");
        // saved in settings.toml: a restart comes back with the mode as it was left (on or off)
        for mode in [true, false] {
            let s = crate::settings::Settings { commander_mode: mode, ..Default::default() };
            let back: crate::settings::Settings = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
            assert_eq!(back.commander_mode, mode);
        }
        // an older file without the key loads with the mode off
        let mut old = toml::Table::try_from(&d).unwrap();
        old.remove("commander_mode");
        let back: crate::settings::Settings = toml::from_str(&toml::to_string(&old).unwrap()).unwrap();
        assert!(!back.commander_mode);
    }

    #[test]
    fn the_list_context_carries_the_mode_only_while_it_is_on() {
        // (the flag itself is left alone: other tests run in parallel and expect the default behaviour)
        assert_eq!(context_for(false), FOLDER_CTX);
        let on = gpui_kit::KeyContext::parse(context_for(true)).unwrap();
        assert!(on.contains(FOLDER_CTX) && on.contains("commander"));
        assert!(!enabled(), "off unless the settings turn it on");
    }

    #[test]
    fn every_key_of_the_mode_is_bound_only_in_its_own_contexts() {
        for b in bindings() {
            let ctx = b.predicate().map(|p| p.to_string()).unwrap_or_default();
            assert!(ctx.contains("commander") || ctx.contains(SIDEBAR_CTX),"{} would act with the mode off", b.action().name());
        }
    }

    #[test]
    fn every_key_in_the_settings_list_has_its_english() {
        for (key, what) in key_list() {
            assert!(crate::i18n_en::EN.iter().any(|(tr, _)| *tr == what), "{key}: no English for {what:?}");
        }
    }
}
