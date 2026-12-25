//! One editor window reused for every script (SET-04): what a new request
//! does to the script on screen (SCR-10), and which answers from the service
//! are still about it (SCR-07).

use super::document::Document;

/// What a request to show a script does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reopen {
    /// Raise the window as it is, edits included.
    Raise,
    /// Ask about the unsaved changes before another script replaces them.
    Ask,
    /// Open the requested script from the start.
    Load,
}

/// What a request for a script does to the editor.
///
/// `shown` says the window is on screen, `same` that the request names the
/// script in `document`, `loading` that its `GetScript` is still out. A hidden
/// window has nothing left to protect, and a script that failed to load is
/// asked for again. Returns the [`Reopen`] to carry out.
#[must_use]
pub fn reopen(shown: bool, same: bool, loading: bool, document: &Document) -> Reopen {
    if !shown {
        Reopen::Load
    } else if same && (loading || document.is_loaded()) {
        Reopen::Raise
    } else if document.is_dirty() {
        Reopen::Ask
    } else {
        Reopen::Load
    }
}

/// Which opening of the editor a service call was made for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Generation(u64);

impl Generation {
    /// The generation of the opening after this one.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_04_the_script_on_screen_is_only_raised() {
        let edited = Document::loaded("a").edited("b");
        assert_eq!(reopen(true, true, false, &edited), Reopen::Raise);
        assert_eq!(
            reopen(true, true, true, &Document::default()),
            Reopen::Raise
        );
    }

    #[test]
    fn scr_10_another_script_never_replaces_unsaved_changes_unasked() {
        let edited = Document::loaded("a").edited("b");
        assert_eq!(reopen(true, false, false, &edited), Reopen::Ask);
        assert_eq!(
            reopen(true, false, false, &Document::loaded("a")),
            Reopen::Load
        );
    }

    #[test]
    fn scr_10_a_closed_or_failed_editor_loads_again() {
        let edited = Document::loaded("a").edited("b");
        assert_eq!(reopen(false, true, false, &edited), Reopen::Load);
        assert_eq!(
            reopen(true, true, false, &Document::default()),
            Reopen::Load
        );
    }

    #[test]
    fn scr_07_an_answer_for_an_earlier_opening_is_stale() {
        let asked = Generation::default().next();
        assert_eq!(asked, Generation::default().next());
        assert_ne!(asked, asked.next());
    }
}
