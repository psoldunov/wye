//! The D-Bus context's enums as the core's. The contract crate does not know
//! the core, so the mapping lives here, once, for every method that takes a
//! context.

use wye_api::context as keys;
use wye_core::{EntryPoint, Force, Modifier};

/// The core's entry point for the wire's `entry`.
pub(crate) const fn entry_point(entry: keys::Entry) -> EntryPoint {
    match entry {
        keys::Entry::Handler => EntryPoint::Handler,
        keys::Entry::Clipboard => EntryPoint::Clipboard,
        keys::Entry::Extension => EntryPoint::Extension,
        keys::Entry::Cli => EntryPoint::Cli,
    }
}

/// The core's override for the wire's `force`.
pub(crate) const fn force(force: keys::Force) -> Force {
    match force {
        keys::Force::None => Force::None,
        keys::Force::Picker => Force::Picker,
        keys::Force::Alternative => Force::Alternative,
    }
}

/// The core's modifier for the wire's `modifier`.
pub(crate) const fn modifier(modifier: keys::Modifier) -> Modifier {
    match modifier {
        keys::Modifier::Shift => Modifier::Shift,
        keys::Modifier::Ctrl => Modifier::Ctrl,
        keys::Modifier::Alt => Modifier::Alt,
        keys::Modifier::Super => Modifier::Super,
    }
}
