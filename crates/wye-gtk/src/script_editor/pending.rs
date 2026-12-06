//! What an answer from the service still applies to: which `GetScript` is
//! awaited and whether a change on disk is still unread (SCR-08).
//! Toolkit-free.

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

    /// These loads once a save is sent: only a change on disk notified from
    /// now on can be newer than what it writes.
    #[must_use]
    pub const fn saving(self) -> Self {
        Self {
            changed_since_asked: false,
            ..self
        }
    }

    /// These loads once that save went through. The file holds what was sent,
    /// unless a change was notified meanwhile: it may be a later write, so it
    /// stays unread.
    #[must_use]
    pub const fn saved(self) -> Self {
        Self {
            unread: self.changed_since_asked,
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
        assert!(!read.saving().saved().is_unread(), "a save settles it");
    }

    #[test]
    fn scr_08_a_change_during_a_save_stays_after_it() {
        let saved = Loads::default().saving().changed().saved();
        assert!(saved.is_unread(), "it may be newer than what was saved");
    }
}
