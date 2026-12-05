//! What an answer from the service still applies to: which `GetScript` is
//! awaited (SCR-08) and which source a syntax verdict was made from
//! (SCR-07). Toolkit-free.

/// The `GetScript` requests of one editor: only the newest one's answer
/// counts, and the code area is read-only until it is in, so a reload never
/// overwrites later typing (SCR-08).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Loads {
    latest: u64,
    out: bool,
}

impl Loads {
    /// These loads with one more request sent.
    #[must_use]
    pub const fn asked(self) -> Self {
        Self {
            latest: self.latest.wrapping_add(1),
            out: true,
        }
    }

    /// The ticket of the newest request.
    #[must_use]
    pub const fn ticket(self) -> u64 {
        self.latest
    }

    /// These loads once the answer to `ticket` is in; `None` for an answer
    /// that is no longer awaited, which is dropped.
    #[must_use]
    pub const fn answered(self, ticket: u64) -> Option<Self> {
        if self.out && ticket == self.latest {
            Some(Self { out: false, ..self })
        } else {
            None
        }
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
        assert_eq!(second.answered(first.ticket()), None, "superseded");
        let done = second.answered(second.ticket()).unwrap();
        assert!(!done.is_out(), "typing is allowed again");
        assert_eq!(done.answered(second.ticket()), None);
        assert_eq!(done.answered(first.ticket()), None, "late, out of order");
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
