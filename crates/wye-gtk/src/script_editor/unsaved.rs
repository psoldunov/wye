//! SCR-10: the question before unsaved changes are closed away, an
//! `AdwAlertDialog` with **Cancel**, **Discard** and **Save** (the default,
//! off while the script has a syntax error or a save is out, SCR-07). Escape and Cancel go
//! back to the editor. When a service manager stops the host there is no way
//! back: the question has no Cancel, Escape does nothing, and it says the
//! host is stopping.
//!
//! Same copy as crates/wye-ui/qml/script/ScriptUnsavedDialog.qml.

use adw::prelude::*;

use crate::host::TERM_GRACE;

/// The answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Save,
    Discard,
}

const CANCEL: &str = "cancel";
const DISCARD: &str = "discard";
const SAVE: &str = "save";

/// What the answer leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leaving {
    /// The editor closes, alone or with the host that quits.
    Close,
    /// Another script opens in its place.
    Switch,
    /// A service manager is stopping the host, so nothing can be cancelled.
    Stop,
}

/// Whether Save is offered, whether a syntax error is why not, and what waits
/// for the answer.
#[derive(Debug, Clone, Copy)]
pub struct Question {
    /// SCR-07: Save is on. Off without a `syntax_error`, a save or a load is
    /// still out.
    pub can_save: bool,
    /// The text in the editor is known not to compile.
    pub syntax_error: bool,
    /// What waits for the answer.
    pub leaving: Leaving,
}

/// Ask about the changes to `name` over `parent`, offering what `question`
/// says, after the reason of an earlier `failure`, if any. `answered` gets
/// Save or Discard, or `None` for Cancel. While the host is stopping only the
/// two answers close the dialog. Returns the dialog, for a caller that takes
/// the question back.
pub fn ask(
    parent: &impl IsA<gtk::Widget>,
    name: &str,
    question: Question,
    failure: &str,
    answered: impl Fn(Option<Answer>) + 'static,
) -> adw::AlertDialog {
    let can_save = question.can_save;
    let stopping = question.leaving == Leaving::Stop;
    let heading = if stopping {
        "Wye is stopping"
    } else {
        "Discard unsaved changes?"
    };
    let dialog = adw::AlertDialog::new(Some(heading), Some(&body(name, question, failure)));
    if !stopping {
        dialog.add_response(CANCEL, "_Cancel");
        dialog.set_close_response(CANCEL);
    }
    dialog.set_can_close(!stopping);
    dialog.add_response(DISCARD, "_Discard");
    dialog.add_response(SAVE, "_Save");
    dialog.set_response_appearance(DISCARD, adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance(SAVE, adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled(SAVE, can_save);
    let fallback = (!stopping).then_some(CANCEL);
    dialog.set_default_response(if can_save { Some(SAVE) } else { fallback });
    dialog.connect_response(None, move |dialog, response| {
        let answer = match response {
            SAVE => Some(Answer::Save),
            DISCARD => Some(Answer::Discard),
            _ => None,
        };
        if stopping && answer.is_some() {
            dialog.force_close();
        }
        answered(answer);
    });
    dialog.present(Some(parent));
    dialog
}

/// The question's text about the script `name`: what `question` offers and
/// what a Discard does, why it cannot be saved, and how long a stopping host waits. While Save is on,
/// `failure`, why an earlier save or read failed, comes first; empty for none.
fn body(name: &str, question: Question, failure: &str) -> String {
    let seconds = TERM_GRACE.as_secs();
    let waiting = !question.can_save && !question.syntax_error;
    let stopping = question.leaving == Leaving::Stop;
    let then = match question.leaving {
        Leaving::Switch => "open the other script",
        Leaving::Close | Leaving::Stop => "close the editor",
    };
    let text = match (stopping, question.syntax_error) {
        (false, false) if waiting => format!(
            "“{name}” has changes that are not saved, and they cannot be saved yet because Wye is still waiting for its service. Go back and try again in a moment, or discard the changes and {then}."
        ),
        (true, false) if waiting => format!(
            "“{name}” has changes that are not saved, and they cannot be saved yet because Wye is still waiting for its service. Wye stops within {seconds} seconds, and unsaved changes are lost."
        ),
        (false, false) => format!(
            "“{name}” has changes that are not saved. Save them, or discard them and {then}."
        ),
        (false, true) => format!(
            "“{name}” has changes that are not saved, and the script has a syntax error, so it cannot be saved. Discard the changes and {then}, or go back and fix it."
        ),
        (true, false) => format!(
            "“{name}” has changes that are not saved. Save or discard them: Wye stops within {seconds} seconds, and unsaved changes are lost."
        ),
        (true, true) => format!(
            "“{name}” has changes that are not saved, and the script has a syntax error, so it cannot be saved. Wye stops within {seconds} seconds, and the changes are lost."
        ),
    };
    if failure.is_empty() || !question.can_save {
        text
    } else {
        format!("{failure}\n\n{text}")
    }
}

#[cfg(test)]
mod tests {
    use super::{Leaving, Question, body};

    /// A question with Save on for `can_save`, about a script with a
    /// `syntax_error` or without, asked before `leaving`.
    fn question(can_save: bool, syntax_error: bool, leaving: Leaving) -> Question {
        Question {
            can_save,
            syntax_error,
            leaving,
        }
    }

    #[test]
    fn scr_10_the_question_says_why_save_is_off() {
        assert!(
            body(
                "Transform Script — Global",
                question(true, false, Leaving::Close),
                ""
            )
            .starts_with("“Transform Script — Global” has changes")
        );
        assert!(body("x", question(false, true, Leaving::Close), "").contains("syntax error"));
        assert!(
            body("x", question(true, false, Leaving::Stop), "")
                .contains("Wye stops within 15 seconds")
        );
        assert!(!body("x", question(false, true, Leaving::Stop), "").contains("go back"));
    }

    #[test]
    fn scr_10_the_question_does_not_offer_a_save_while_one_is_out() {
        for leaving in [Leaving::Close, Leaving::Switch, Leaving::Stop] {
            let text = body("x", question(false, false, leaving), "");
            assert!(text.contains("cannot be saved yet"), "{text}");
            assert!(!text.contains("Save "), "{text}");
        }
    }
    /// While a save is out, once it was refused, and with a syntax error.
    #[test]
    fn scr_10_the_question_says_when_a_discard_opens_the_other_script() {
        for (can_save, syntax_error) in [(false, false), (true, false), (false, true)] {
            let asked = question(can_save, syntax_error, Leaving::Switch);
            let text = body("x", asked, "The script was not saved.");
            assert!(text.contains("and open the other script"), "{text}");
            assert!(!text.contains("close the editor"), "{text}");
            let asked = question(can_save, syntax_error, Leaving::Close);
            assert!(body("x", asked, "").contains("and close the editor"));
        }
    }
}
