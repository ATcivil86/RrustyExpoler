//! Commander mode's keyboard for the copy / move question (see `commander.rs`): the question takes the keyboard once,
//! ← / → pick an answer, Enter gives it, and the keyboard goes back where it was. A child module of `transfer_view.rs`; with the
//! mode off the question is as it always was (mouse only, `answer_buttons`).

use std::cell::Cell;
use std::rc::Rc;

use super::*;

/// What one of a question's answers does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Answer {
    Replace,
    Skip,
    KeepBoth,
    AnotherName,
    Each,
}

/// A question's answers in the on-screen order of `answer_buttons`: "Başka adla…" only when one item collides (discussion
/// 1194). "Keep both" has the same place either way, and is the one picked first.
fn answers(one: bool) -> Vec<(&'static str, &'static str, Answer)> {
    let mut list = vec![
        ("q-replace", t!("Değiştir"), Answer::Replace),
        ("q-skip", t!("Atla"), Answer::Skip),
        ("q-both", t!("İkisini de tut"), Answer::KeepBoth),
    ];
    if one {
        list.push(("q-as", t!("Başka adla…"), Answer::AnotherName));
    }
    list.push(("q-each", t!("Seç…"), Answer::Each));
    list
}
const KEEP_BOTH: usize = 2;

fn answer(ops: &Entity<Ops>, id: u64, what: Answer, window: &mut Window, cx: &mut App) {
    let resolve = match what {
        Answer::Replace => Resolve::Replace,
        Answer::Skip => Resolve::Skip,
        Answer::KeepBoth => Resolve::KeepBoth,
        Answer::AnotherName => return ask_name_for(ops, id, window, cx),
        Answer::Each => {
            // the full list is the dialog's: opened here, in the window the key is pressed in
            let handle = window.window_handle();
            ops.update(cx, |o, cx| o.choose_each(id, handle, cx));
            return;
        }
    };
    ops.update(cx, |o, cx| o.answer(id, resolve, cx));
}

/// A question takes keyboard focus once. On completion, focus goes back to the control that had it, unless the user has already
/// moved focus elsewhere. One per window (`Workspace`).
pub(crate) struct QuestionKeyboard {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    id: Option<u64>,
    choice: Rc<Cell<usize>>,
}

impl QuestionKeyboard {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self { focus: cx.focus_handle(), previous: None, id: None, choice: Rc::new(Cell::new(KEEP_BOTH)) }
    }

    /// The question now shown (`None`: none). With the mode off no question takes the keyboard.
    pub(crate) fn sync(&mut self, id: Option<u64>, window: &mut Window, cx: &mut App) {
        let id = id.filter(|_| crate::commander::enabled());
        if id == self.id {
            return;
        }
        if id.is_none() {
            self.id = None;
            if let Some(previous) = self.previous.take().filter(|_| self.focus.is_focused(window)) {
                window.focus(&previous, cx);
            }
            return;
        }
        if !window.is_window_active()
            || crate::prompt::current(window, cx).is_some()
            || crate::conflict_dialog::current(window, cx).is_some()
            || crate::fluent_menu::is_open(cx)
            || crate::flyout::is_open(cx)
        {
            return;
        }
        if !self.focus.is_focused(window) {
            self.previous = window.focused(cx);
        }
        self.id = id;
        self.choice.set(KEEP_BOTH);
        window.focus(&self.focus, cx);
    }

    /// The question's frame (strip or card) takes the keys while the question has the keyboard.
    pub(crate) fn controls(&self, d: Stateful<Div>, v: &OpView, ops: &Entity<Ops>) -> Stateful<Div> {
        let id = v.id;
        if self.id != Some(id) {
            return d;
        }
        let list = answers(v.question == Some(1));
        let choice = self.choice.clone();
        let ops = ops.clone();
        d.track_focus(&self.focus).on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let n = list.len();
            let at = choice.get().min(n - 1);
            match event.keystroke.key.as_str() {
                "left" => choice.set((at + n - 1) % n),
                "right" => choice.set((at + 1) % n),
                "enter" if !event.is_held => answer(&ops, id, list[at].2, window, cx),
                "enter" => {}
                _ => return,
            }
            cx.stop_propagation();
            window.refresh();
        })
    }

    /// The answer buttons: the picked one marked while the question has the keyboard, else the usual `answer_buttons`.
    pub(crate) fn buttons(&self, ops: &Entity<Ops>, p: &Palette, v: &OpView, window: &Window) -> Vec<AnyElement> {
        let id = v.id;
        if self.id != Some(id) || !self.focus.is_focused(window) || !window.is_window_active() {
            return answer_buttons(ops, p, v);
        }
        let list = answers(v.question == Some(1));
        let selected = self.choice.get().min(list.len() - 1);
        list.into_iter()
            .enumerate()
            .map(|(index, (name, label, what))| {
                let ops = ops.clone();
                text_button((name, id as usize), p, label, index == selected, move |window, cx| answer(&ops, id, what, window, cx))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    // (named, not `super::*`: through the parent's glob, `test` would be gpui's macro instead of the standard one)
    use super::{Answer, KEEP_BOTH, answers};

    #[test]
    fn the_keyboard_answers_follow_the_buttons_order_and_keep_both_is_first_picked() {
        let names = |one| answers(one).into_iter().map(|(n, _, _)| n).collect::<Vec<_>>();
        assert_eq!(names(false), ["q-replace", "q-skip", "q-both", "q-each"]);
        assert_eq!(names(true), ["q-replace", "q-skip", "q-both", "q-as", "q-each"]);
        assert_eq!(answers(false)[KEEP_BOTH].2, Answer::KeepBoth);
        assert_eq!(answers(true)[KEEP_BOTH].2, Answer::KeepBoth);
    }
}
