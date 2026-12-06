//! The first-run window's writes and how its walk-through ends (ONB-05,
//! ONB-06): Done waits for the choices still on their way and stays open when
//! one was refused; closing early does not wait. wye-gtk keeps the same rule
//! in `onboarding/calls.rs`.

use crate::settings::order::Order;

/// Where the end of the walk-through stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// The user is walking through.
    Editing,
    /// Done was pressed; choices are still on their way.
    Waiting,
    /// Finish is on its way for Done.
    Saving,
    /// The walk-through is over: Finish was saved, or the window closed.
    Closed,
}

/// What an answered write leaves to do.
#[derive(Debug, PartialEq, Eq)]
pub struct Answered<W> {
    /// The write to send now.
    pub next: Option<W>,
    /// Done's Finish was saved: the window can close.
    pub close: bool,
}

/// The window's writes (`W`) in order, whether one was refused and not yet
/// acknowledged, and where its end stands.
#[derive(Debug)]
pub struct Walk<W> {
    order: Order<W>,
    end: End,
    refused: bool,
    /// Reads sent and not answered yet.
    reading: u32,
}

impl<W> Default for Walk<W> {
    /// A walk-through nothing was asked in yet.
    fn default() -> Self {
        Self {
            order: Order::default(),
            end: End::Editing,
            refused: false,
            reading: 0,
        }
    }
}

impl<W> Walk<W> {
    /// The ticket of a read sent now.
    pub fn read(&mut self) -> u64 {
        self.reading = self.reading.saturating_add(1);
        self.order.read()
    }

    /// A read sent with [`Self::read`] was answered, whether or not its
    /// answer is taken.
    pub fn read_returned(&mut self) {
        self.reading = self.reading.saturating_sub(1);
    }

    /// Whether a read is still to be answered.
    #[must_use]
    pub const fn is_reading(&self) -> bool {
        self.reading > 0
    }

    /// Whether the answer of the read with `ticket` may replace what the
    /// window shows: nothing was asked since, and no write is on its way,
    /// which it would undo.
    #[must_use]
    pub const fn takes(&self, ticket: u64) -> bool {
        self.order.is_current(ticket) && self.order.is_idle()
    }

    /// Whether no write is on its way.
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        self.order.is_idle()
    }

    /// Whether the user can still make choices.
    #[must_use]
    pub fn accepts_choices(&self) -> bool {
        self.end == End::Editing
    }

    /// Whether the browsers seed may still be written (ONB-03): while the user
    /// edits, and while Done waits for it (ONB-05).
    #[must_use]
    pub fn accepts_seed(&self) -> bool {
        matches!(self.end, End::Editing | End::Waiting)
    }

    /// Whether Done is waiting for the window to close.
    #[must_use]
    pub fn is_finishing(&self) -> bool {
        matches!(self.end, End::Waiting | End::Saving)
    }

    /// Whether the walk-through is over.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.end == End::Closed
    }

    /// Whether a refused write is still to be acknowledged.
    #[must_use]
    pub const fn is_refused(&self) -> bool {
        self.refused
    }

    /// Add `write`. Returns it when it is to be sent now, and `None` when it
    /// waits for the one on its way.
    pub fn write(&mut self, write: W) -> Option<W> {
        self.order.write(write)
    }

    /// Remember a refusal the user has not seen yet.
    pub fn refuse(&mut self) {
        self.refused = true;
    }

    /// The user dismissed the refusal, so Done can go on.
    pub fn acknowledge(&mut self) {
        self.refused = false;
    }

    /// Start over at the welcome step; writes on their way stay in order.
    pub fn restart(&mut self) {
        self.end = End::Editing;
        self.refused = false;
    }

    /// ONB-05: Done was pressed.
    pub fn done(&mut self) {
        if self.end == End::Editing {
            self.end = End::Waiting;
        }
    }

    /// Whether Finish is to be written now for Done: every choice is
    /// answered, none refused, and nothing else is `busy`. With a refusal
    /// still to be seen, the walk-through goes back to editing instead.
    pub fn finish_due(&mut self, busy: bool) -> bool {
        if self.end != End::Waiting || busy || !self.order.is_idle() {
            return false;
        }
        self.end = if self.refused {
            End::Editing
        } else {
            End::Saving
        };
        self.end == End::Saving
    }

    /// ONB-06: the window closed. Returns whether Finish is still to be
    /// written; it queues behind the choices already made.
    pub fn close(&mut self) -> bool {
        let owed = matches!(self.end, End::Editing | End::Waiting);
        self.end = End::Closed;
        owed
    }

    /// The write on its way was answered: `finishing` says it was Finish,
    /// `refused` that the service did not take it.
    pub fn answered(&mut self, finishing: bool, refused: bool) -> Answered<W> {
        let next = self.order.written();
        self.refused |= refused;
        let close = finishing && self.end == End::Saving && !refused;
        if finishing && self.end == End::Saving {
            self.end = if refused { End::Editing } else { End::Closed };
        }
        Answered { next, close }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboarding::choices::Seed;

    #[test]
    fn onb_03_onb_05_done_waits_for_the_choices_and_stays_open_on_a_refusal() {
        let mut walk = Walk::default();
        assert_eq!(walk.write("toggle"), Some("toggle"));
        walk.done();
        assert!(walk.is_finishing());
        assert!(!walk.accepts_choices());
        assert!(!walk.finish_due(false), "the choice is still on its way");
        let answered = walk.answered(false, true);
        assert!(!answered.close);
        assert!(!walk.finish_due(false), "refused: no Finish");
        assert!(walk.accepts_choices(), "back on the step");
        walk.done();
        assert!(!walk.finish_due(false), "the refusal is still unseen");
        walk.acknowledge();
        walk.done();
        assert!(walk.finish_due(false));
    }

    #[test]
    fn onb_03_onb_05_done_waits_for_the_read_that_brings_the_browsers_to_seed() {
        let mut walk: Walk<&str> = Walk::default();
        let mut seed = Seed::default();
        seed.arm();
        walk.read();
        walk.done();
        assert!(walk.accepts_seed(), "the seed may still go out for Done");
        assert!(
            !walk.finish_due(seed.holds_done(walk.is_reading())),
            "the browsers are not read yet"
        );
        walk.read_returned();
        assert!(
            walk.finish_due(seed.holds_done(walk.is_reading())),
            "read, and nothing to store: Done goes on"
        );
        assert!(!walk.accepts_seed(), "Finish is on its way");
    }

    #[test]
    fn onb_05_the_window_closes_only_once_finish_is_saved() {
        let mut walk = Walk::default();
        walk.done();
        assert!(!walk.finish_due(true), "the Shell is still being asked");
        assert!(walk.finish_due(false));
        assert_eq!(walk.write("finish"), Some("finish"));
        assert!(!walk.answered(true, true).close, "Finish refused");
        assert!(walk.accepts_choices());
        walk.acknowledge();
        walk.done();
        assert!(walk.finish_due(false));
        walk.write("finish");
        assert!(walk.answered(true, false).close);
        assert!(walk.is_closed());
        assert!(!walk.close(), "closing after Done owes nothing");
    }

    #[test]
    fn onb_06_closing_early_queues_finish_behind_the_choices() {
        let mut walk = Walk::default();
        walk.write("toggle");
        assert!(walk.close());
        assert_eq!(walk.write("finish"), None, "waits for the choice");
        let answered = walk.answered(false, true);
        assert_eq!(answered.next, Some("finish"));
        assert!(walk.is_closed() && walk.is_refused());
        assert!(!walk.answered(true, false).close, "the window is gone");
        assert!(!walk.close());
    }

    #[test]
    fn onb_06_closing_while_done_saves_writes_finish_once() {
        let mut walk: Walk<&str> = Walk::default();
        walk.done();
        assert!(walk.finish_due(false));
        walk.write("finish");
        assert!(!walk.close());
    }
}
