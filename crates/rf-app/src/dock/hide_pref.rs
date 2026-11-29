//! What the dock does while the pointer is away from it, as the settings file keeps it ("Dock'u otomatik gizle"): it stays shown, it
//! hides below the screen's edge (issue 112), or it stays where it is small and half transparent (`rf_win::dock::mini`; the user asked
//! for it as a third choice: "shrink to about 25% of its normal size and be semi-transparent").
//!
//! THE FILE. The setting is still called `dock_autohide`, and the two choices it always had are still written as the booleans they
//! were: `false` is shown and `true` hides, so a file from before reads as it did, a file this version saves with one of them is the
//! file the old version wrote, and an older build still reads both. Only the new choice is a word, `"mini"`; an older build does not
//! understand it and reads the field as its default (shown), which is what a dock that knows no mini mode can do. Reading: the
//! booleans, the three words (`"shown"`, `"hide"`, `"mini"`, in any case), and anything else as the default.

use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Settings -> Dock: what the dock does while the pointer is away from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DockHide {
    /// Always there (the default).
    #[default]
    Shown,
    /// Below the screen's edge until the pointer reaches it; no band is reserved.
    Hide,
    /// A quarter of its size and half transparent where it stands, full again when the pointer comes near; the small band is reserved.
    Mini,
}

impl DockHide {
    /// The dock does something while the pointer is away (the auto-hide watch runs).
    pub fn watches(self) -> bool {
        self != DockHide::Shown
    }

    /// The dock's quick switch (the island menu's "Dock'u otomatik gizle", ticked while it is not always shown): from shown to
    /// hiding, from either of the other two back to shown.
    pub fn toggled(self) -> DockHide {
        if self == DockHide::Shown { DockHide::Hide } else { DockHide::Shown }
    }
}

impl Serialize for DockHide {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            DockHide::Shown => s.serialize_bool(false),
            DockHide::Hide => s.serialize_bool(true),
            DockHide::Mini => s.serialize_str("mini"),
        }
    }
}

struct HideVisitor;

impl Visitor<'_> for HideVisitor {
    type Value = DockHide;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("true, false, or shown, hide or mini")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<DockHide, E> {
        Ok(if v { DockHide::Hide } else { DockHide::Shown })
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<DockHide, E> {
        // a word nobody knows is the default, as any value this version does not understand
        Ok(match v.trim().to_ascii_lowercase().as_str() {
            "hide" => DockHide::Hide,
            "mini" => DockHide::Mini,
            _ => DockHide::Shown,
        })
    }

    // (a number, a list, a table: not a choice; the field falls back to the default)
}

impl<'de> Deserialize<'de> for DockHide {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(HideVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::DockHide;
    use crate::settings::Settings;

    fn read(text: &str) -> Settings {
        Settings::parse_lenient_pub(text).unwrap()
    }

    #[test]
    fn a_file_from_before_reads_as_it_did() {
        assert_eq!(Settings::default().dock_autohide, DockHide::Shown);
        assert_eq!(read("theme = \"dark\"\n").dock_autohide, DockHide::Shown, "a file without the setting");
        assert_eq!(read("dock_autohide = false\n").dock_autohide, DockHide::Shown);
        assert_eq!(read("dock_autohide = true\n").dock_autohide, DockHide::Hide, "auto-hide stays auto-hide");
    }

    #[test]
    fn shown_and_hide_are_saved_as_the_booleans_an_older_build_reads_and_mini_as_a_word() {
        for (hide, line) in [(DockHide::Shown, "dock_autohide = false"), (DockHide::Hide, "dock_autohide = true"), (DockHide::Mini, "dock_autohide = \"mini\"")] {
            let text = toml::to_string_pretty(&Settings { dock_autohide: hide, ..Default::default() }).unwrap();
            assert!(text.contains(line), "{text}");
            assert_eq!(read(&text).dock_autohide, hide, "{hide:?} round trip");
        }
        // what an older build makes of the word: its boolean field cannot hold it, so it reads its default, shown (the lenient read
        // keeps the other settings), which is the closest an old dock can come
        let old: Result<bool, _> = toml::Value::String("mini".into()).try_into();
        assert!(old.is_err());
    }

    #[test]
    fn the_words_in_any_case_and_anything_else_as_the_default_costing_nothing_else() {
        for (text, hide) in [("\"mini\"", DockHide::Mini), ("\"Mini\"", DockHide::Mini), ("\" hide \"", DockHide::Hide), ("\"shown\"", DockHide::Shown)] {
            assert_eq!(read(&format!("dock_autohide = {text}\n")).dock_autohide, hide, "{text}");
        }
        for text in ["\"tiny\"", "\"\"", "3", "1.5", "[true]", "{ a = 1 }"] {
            let s = read(&format!("dock_autohide = {text}\nshow_hidden = true\n"));
            assert_eq!(s.dock_autohide, DockHide::Shown, "{text}");
            assert!(s.show_hidden, "{text}");
        }
    }

    #[test]
    fn the_quick_switch_goes_from_shown_to_hiding_and_back_to_shown() {
        assert_eq!(DockHide::Shown.toggled(), DockHide::Hide);
        assert_eq!(DockHide::Hide.toggled(), DockHide::Shown);
        assert_eq!(DockHide::Mini.toggled(), DockHide::Shown);
        assert!(!DockHide::Shown.watches() && DockHide::Hide.watches() && DockHide::Mini.watches());
    }
}
