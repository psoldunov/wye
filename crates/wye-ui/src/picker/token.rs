//! A choice waiting for its activation token (PICK-29). Each choice gets a
//! serial, so a token or timeout that belongs to an earlier choice cannot
//! answer a later one.

/// The pending choice and the serial of the token asked for it.
#[derive(Debug)]
pub struct TokenWait<T> {
    serial: i32,
    pending: Option<T>,
}

impl<T> Default for TokenWait<T> {
    /// Nothing pending.
    fn default() -> Self {
        Self {
            serial: 0,
            pending: None,
        }
    }
}

impl<T> TokenWait<T> {
    /// Holds `choice` until its token arrives.
    ///
    /// Returns the serial the token request must carry.
    pub fn begin(&mut self, choice: T) -> i32 {
        self.serial = self.serial.wrapping_add(1);
        self.pending = Some(choice);
        self.serial
    }

    /// The choice waiting under `serial`, removed. `None` when that choice was
    /// answered, dropped or replaced.
    pub fn take(&mut self, serial: i32) -> Option<T> {
        if serial == self.serial {
            self.pending.take()
        } else {
            None
        }
    }

    /// Drops the pending choice: its request was replaced or closed.
    pub fn clear(&mut self) {
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_token_does_not_answer_the_next_choice() {
        // PICK-27, PICK-29: A's token arrives after B was chosen.
        let mut wait = TokenWait::default();
        let a = wait.begin("a");
        wait.clear();
        let b = wait.begin("b");
        assert_eq!(wait.take(a), None);
        assert_eq!(wait.take(b), Some("b"));
        assert_eq!(wait.take(b), None);
    }
}
