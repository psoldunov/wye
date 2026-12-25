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

/// The calls still relevant to one editor and its unread disk changes
/// (SCR-04, SCR-07, SCR-08). Only one write can be in flight, and the host
/// keeps reads and writes from overlapping.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Session {
    sequence: u64,
    opening: u64,
    load: Option<u64>,
    test: Option<u64>,
    unread: bool,
    changed_during_io: bool,
}

impl Session {
    /// Start a new opening and retire all calls and disk notices for the old one.
    #[must_use]
    pub fn opened(self) -> Self {
        let opening = self.sequence.wrapping_add(1);
        Self {
            sequence: opening,
            opening,
            ..Self::default()
        }
    }

    /// The ticket of the current opening, for answers such as `SetScript`
    /// that only apply while that opening is current.
    #[must_use]
    pub const fn opening(self) -> u64 {
        self.opening
    }

    /// Start a test and return its ticket with the updated session.
    #[must_use]
    pub const fn test_started(self) -> (Self, u64) {
        let ticket = self.sequence.wrapping_add(1);
        (
            Self {
                sequence: ticket,
                test: Some(ticket),
                ..self
            },
            ticket,
        )
    }

    /// Retire the last test when its input changes before another test starts.
    #[must_use]
    pub const fn test_cancelled(self) -> Self {
        Self { test: None, ..self }
    }

    /// Whether a test reply for `ticket` still applies.
    #[must_use]
    pub fn accepts_test(self, ticket: u64) -> bool {
        self.test == Some(ticket)
    }

    /// Start a load and return its ticket with the updated session.
    #[must_use]
    pub const fn load_started(self) -> (Self, u64) {
        let ticket = self.sequence.wrapping_add(1);
        (
            Self {
                sequence: ticket,
                load: Some(ticket),
                changed_during_io: false,
                ..self
            },
            ticket,
        )
    }

    /// Finish the load for `ticket`, if it is still awaited. A failed
    /// read or a disk change announced since the read started leaves the
    /// notice up.
    #[must_use]
    pub fn load_answered(self, ticket: u64, read: bool) -> Option<Self> {
        (self.load == Some(ticket)).then_some(Self {
            load: None,
            unread: self.unread && (!read || self.changed_during_io),
            ..self
        })
    }

    /// Mark a disk change unread.
    #[must_use]
    pub const fn disk_changed(self) -> Self {
        Self {
            unread: true,
            changed_during_io: true,
            ..self
        }
    }

    /// Start a write: only disk changes announced from now on can be newer.
    #[must_use]
    pub const fn write_started(self) -> Self {
        Self {
            changed_during_io: false,
            ..self
        }
    }

    /// Take a successful write, leaving any newer disk change unread.
    #[must_use]
    pub const fn written(self) -> Self {
        Self {
            unread: self.changed_during_io,
            ..self
        }
    }

    /// Use a fixture's disk notice in place of any unread changes.
    #[must_use]
    pub const fn fixture_loaded(self, unread: bool) -> Self {
        Self { unread, ..self }
    }

    /// Whether the editor is waiting for its script.
    #[must_use]
    pub const fn is_loading(self) -> bool {
        self.load.is_some()
    }

    /// Whether to offer to reload a disk change.
    #[must_use]
    pub const fn has_unread_change(self) -> bool {
        self.unread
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
    fn scr_07_a_new_opening_retires_answers_and_disk_notices() {
        let opened = Session::default().opened();
        let (loading, load) = opened.disk_changed().load_started();
        let (running, test) = loading.test_started();
        let other = running.opened();
        let (other, _) = other.load_started();
        assert_ne!(other.opening(), opened.opening());
        assert_eq!(other.load_answered(load, true), None);
        assert!(!other.accepts_test(test));
        assert!(!other.has_unread_change());
    }

    #[test]
    fn scr_04_only_the_current_test_applies() {
        let (first, old) = Session::default().test_started();
        let (second, latest) = first.test_started();
        assert!(!second.accepts_test(old));
        assert!(second.accepts_test(latest));
        assert!(!second.test_cancelled().accepts_test(latest));
    }

    #[test]
    fn scr_08_only_the_newest_reload_answers_once() {
        let (first, old) = Session::default().load_started();
        let (second, latest) = first.load_started();
        assert!(second.is_loading());
        assert_eq!(second.load_answered(old, true), None);
        let done = second.load_answered(latest, true).expect("current read");
        assert!(!done.is_loading());
        assert_eq!(done.load_answered(latest, true), None);
    }

    #[test]
    fn scr_08_a_disk_change_stays_unread_until_a_read_succeeds() {
        let (asked, ticket) = Session::default().disk_changed().load_started();
        assert!(asked.has_unread_change());
        let failed = asked.load_answered(ticket, false).expect("failed read");
        assert!(failed.has_unread_change());
        let (again, ticket) = failed.load_started();
        let read = again.load_answered(ticket, true).expect("successful read");
        assert!(!read.has_unread_change());
    }

    #[test]
    fn scr_08_a_disk_change_announced_during_io_stays_unread() {
        let (asked, ticket) = Session::default().load_started();
        let changed = asked
            .disk_changed()
            .load_answered(ticket, true)
            .expect("read");
        assert!(changed.has_unread_change());
        let writing = changed.write_started();
        assert!(!writing.written().has_unread_change());
        assert!(writing.disk_changed().written().has_unread_change());
    }
}
