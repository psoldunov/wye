//! What an answer from the service still applies to: which `GetScript` is
//! awaited (SCR-08), whether a change on disk is still unread (SCR-08) and
//! which source a syntax verdict was made from (SCR-07). Toolkit-free.

/// The `GetScript` requests of one editor: only the newest one's answer
/// counts, and the code area is read-only until it is in, so a reload never
/// overwrites later typing (SCR-08). A change on disk stays unread until a
/// request sent after it succeeds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Loads {
    latest: u64,
    out: bool,
    unread: bool,
    changed_since_asked: bool,
}

impl Loads {
    /// These loads with one more request sent.
    #[must_use]
    pub const fn asked(self) -> Self {
        Self {
            latest: self.latest.wrapping_add(1),
            out: true,
            changed_since_asked: false,
            ..self
        }
    }

    /// The ticket of the newest request.
    #[must_use]
    pub const fn ticket(self) -> u64 {
        self.latest
    }

    /// These loads once the answer to `ticket` is in, `read` saying the
    /// script was read; `None` for an answer that is no longer awaited,
    /// which is dropped. A failed read leaves a change on disk unread, and so
    /// does one notified after the request was sent.
    #[must_use]
    pub const fn answered(self, ticket: u64, read: bool) -> Option<Self> {
        if self.out && ticket == self.latest {
            Some(Self {
                out: false,
                unread: self.unread && (!read || self.changed_since_asked),
                ..self
            })
        } else {
            None
        }
    }

    /// These loads once the script's file changed on disk.
    #[must_use]
    pub const fn changed(self) -> Self {
        Self {
            unread: true,
            changed_since_asked: true,
            ..self
        }
    }

    /// These loads once the editor and the file agree without a read (a save
    /// went through).
    #[must_use]
    pub const fn caught_up(self) -> Self {
        Self {
            unread: false,
            changed_since_asked: false,
            ..self
        }
    }

    /// Whether a change on disk is still to be read.
    #[must_use]
    pub const fn is_unread(self) -> bool {
        self.unread
    }

    /// Whether an answer is still awaited.
    #[must_use]
    pub const fn is_out(self) -> bool {
        self.out
    }
}

/// The syntax verdict of the last result, tied to the source it was made
/// from (SCR-07).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    rejected: Option<String>,
}

impl Verdict {
    /// The verdict on `source`; `syntax_error` says it did not compile.
    #[must_use]
    pub fn of(source: &str, syntax_error: bool) -> Self {
        Self {
            rejected: syntax_error.then(|| source.to_owned()),
        }
    }

    /// The verdict once a result is in: `judged` is the source that was
    /// compiled and whether it failed to. `None`, when nothing was compiled,
    /// keeps this verdict.
    #[must_use]
    pub fn after(self, judged: Option<(&str, bool)>) -> Self {
        judged.map_or(self, |(source, syntax_error)| {
            Self::of(source, syntax_error)
        })
    }

    /// Whether `text` is known not to compile. Any other text is not judged,
    /// and `SetScript` checks it when it is saved.
    #[must_use]
    pub fn rejects(&self, text: &str) -> bool {
        self.rejected.as_deref() == Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scr_08_only_the_newest_reload_answers_once() {
        let first = Loads::default().asked();
        let second = first.asked();
        assert!(second.is_out());
        assert_eq!(second.answered(first.ticket(), true), None, "superseded");
        let done = second.answered(second.ticket(), true).unwrap();
        assert!(!done.is_out(), "typing is allowed again");
        assert_eq!(done.answered(second.ticket(), true), None);
        assert_eq!(done.answered(first.ticket(), true), None, "out of order");
    }

    #[test]
    fn scr_08_a_change_on_disk_stays_until_it_is_read() {
        let asked = Loads::default().changed().asked();
        assert!(asked.is_unread(), "shown while the read is out");
        let failed = asked.answered(asked.ticket(), false).unwrap();
        assert!(failed.is_unread(), "the reload is still on offer");
        let again = failed.asked();
        let read = again.answered(again.ticket(), true).unwrap();
        assert!(!read.is_unread());
    }

    #[test]
    fn scr_08_a_change_during_a_read_stays_after_it() {
        let asked = Loads::default().changed().asked().changed();
        let read = asked.answered(asked.ticket(), true).unwrap();
        assert!(read.is_unread());
        assert!(!read.caught_up().is_unread(), "a save settles it");
    }

    #[test]
    fn scr_07_a_syntax_verdict_holds_for_its_own_source_only() {
        let verdict = Verdict::of("a(", true);
        assert!(verdict.rejects("a("));
        assert!(!verdict.rejects("a()"), "an edit lifts the block");
        assert!(!Verdict::of("a()", false).rejects("a()"));
        assert!(!Verdict::default().rejects(""));
    }
}
