//! What each D-Bus member does, one module per topic.
//!
//! The interface impls in [`crate::bus`] only unpack arguments and call a
//! function here, so each topic lives in its own file. Each module also owns
//! a `State` type that [`crate::context::ServiceContext`] holds one of.
//!
//! Every member of the contract is implemented here;
//! `dev.soldunov.wye.Error.NotImplemented` is reserved for older services,
//! which `wye` treats as absent.

pub mod clipboard;
pub mod config;
pub(crate) mod context;
pub mod default_browser;
pub mod expansion;
pub mod extension;
pub mod history;
pub mod inventory;
pub mod link;
pub mod picker;
pub mod picker_fallback;
pub mod rules;
pub mod scripts;
pub mod shortcuts;
pub mod state;
pub mod tray;
pub mod troubleshoot;
pub mod windows;
mod wire;

use std::collections::HashMap;
use std::hash::{BuildHasher as _, RandomState};

use zbus::message::Header;
use zbus::zvariant::OwnedValue;

/// An `a{sv}` argument as the service receives it.
pub type Dict = HashMap<String, OwnedValue>;

/// What every topic function returns.
pub type Result<T> = std::result::Result<T, wye_api::Error>;

/// Who called: the unique bus name of the sender.
///
/// Used where the caller matters: the caller's PID for source-app detection
/// (IN-01), the tray host's connection for `RegisterTray`, the `KWin`
/// script's replies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caller {
    /// Unique name such as `:1.42`; `None` on a peer-to-peer connection.
    pub sender: Option<String>,
}

impl Caller {
    /// The sender of the message `header` belongs to.
    #[must_use]
    pub fn from_header(header: &Header<'_>) -> Self {
        Self {
            sender: header.sender().map(ToString::to_string),
        }
    }
}

/// The most [`first_number`] returns, leaving room for increments within the
/// range of integers that JavaScript represents exactly.
const FIRST_NUMBERS: u64 = 1 << 52;

/// Where a count that clients remember across service runs starts: a random
/// number independent of wall time (SET-06, PICK-27). Never zero, which stands
/// for no revision.
fn first_number() -> u64 {
    RandomState::new().hash_one(std::process::id()) % FIRST_NUMBERS + 1
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn set06_first_numbers_do_not_follow_the_clock() {
        let drawn: HashSet<_> = (0..1000).map(|_| first_number()).collect();
        assert_eq!(drawn.len(), 1000, "drawn within moments of each other");
        assert!(
            drawn
                .iter()
                .all(|number| (1..=FIRST_NUMBERS).contains(number))
        );
    }
}
