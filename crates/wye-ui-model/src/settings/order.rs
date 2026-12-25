//! The order of one window's calls on the service (SET-06). Writes go out one
//! at a time in the order the user made them: two switches flipped quickly
//! would otherwise race, and a retried older write could win. A read's answer
//! counts only while nothing newer was asked or answered, so a slow reply
//! never replaces a newer configuration.

use std::collections::VecDeque;

/// One window's writes (`W`) and reads.
#[derive(Debug)]
pub struct Order<W> {
    /// Writes not sent yet, oldest first.
    waiting: VecDeque<W>,
    /// A write is on its way.
    busy: bool,
    /// Moves on every read and on every write added or answered: a read's
    /// answer counts only while its ticket is still this.
    latest: u64,
}

impl<W> Default for Order<W> {
    /// Nothing asked yet.
    fn default() -> Self {
        Self {
            waiting: VecDeque::new(),
            busy: false,
            latest: 0,
        }
    }
}

impl<W> Order<W> {
    /// Add the user's next change. Returns `write` when it is to be sent now,
    /// and `None` when it waits for the write on its way.
    pub fn write(&mut self, write: W) -> Option<W> {
        self.latest += 1;
        if self.busy {
            self.waiting.push_back(write);
            return None;
        }
        self.busy = true;
        Some(write)
    }

    /// The write on its way was answered. Returns the next one to send;
    /// `None` means every write has been answered.
    pub fn written(&mut self) -> Option<W> {
        self.latest += 1;
        let next = self.waiting.pop_front();
        self.busy = next.is_some();
        next
    }

    /// Whether no write is on its way.
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        !self.busy
    }

    /// The ticket of a read sent now.
    pub fn read(&mut self) -> u64 {
        self.latest += 1;
        self.latest
    }

    /// Whether the answer of the read with `ticket` is still news: no read
    /// was sent and no write added or answered since.
    #[must_use]
    pub const fn is_current(&self, ticket: u64) -> bool {
        ticket == self.latest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_06_writes_go_out_one_at_a_time_in_input_order() {
        let mut order = Order::default();
        assert_eq!(order.write("on"), Some("on"));
        assert_eq!(order.write("off"), None, "waits for the first");
        assert_eq!(order.write("on again"), None);
        assert_eq!(order.written(), Some("off"));
        assert_eq!(order.written(), Some("on again"));
        assert!(!order.is_idle());
        assert_eq!(order.written(), None);
        assert!(order.is_idle());
        assert_eq!(order.write("later"), Some("later"));
    }

    #[test]
    fn set_06_an_answer_older_than_a_read_or_a_write_is_obsolete() {
        let mut order: Order<()> = Order::default();
        let first = order.read();
        assert!(order.is_current(first));
        let second = order.read();
        assert!(!order.is_current(first), "a newer read was sent");
        order.write(());
        assert!(
            !order.is_current(second),
            "the user changed something since"
        );
        let third = order.read();
        order.written();
        assert!(
            !order.is_current(third),
            "sent before the write was answered"
        );
    }
}
