//! Wye's Linux desktop integration: desktop entries, browser discovery and
//! profiles, launching, the default-browser setting and source-app
//! detection.
//!
//! Nothing here reads the environment or the real filesystem implicitly:
//! every function takes an [`XdgDirs`] value or a `/proc` root, and only
//! [`XdgDirs::from_env`] reads the process environment. The one exception is
//! the loop guard, which compares commands with the running executable
//! ([`loop_guard::runs_current_exe`]). Requirement IDs such
//! as `DISC-05` refer to the specification in `docs/spec/`.

pub mod atomic;
pub mod autostart;
pub mod default_browser;
pub mod discovery;
pub mod entry;
pub mod exec;
pub mod family;
pub mod kdeglobals;
pub mod keyfile;
pub mod launch;
pub mod loop_guard;
pub mod native_messaging;
pub mod profiles;
pub mod source_app;
pub mod stand_in;
pub mod state;
pub mod xdg;

#[cfg(test)]
mod test_support;

pub use default_browser::DefaultBrowserError;
pub use discovery::{InstalledApp, Inventory, PrivateMode, find_entry};
pub use entry::DesktopEntry;
pub use family::{BrowserFamily, Packaging};
pub use launch::{LaunchCommand, LaunchError, LaunchRequest, WYE_DESKTOP_ID, spawn};
pub use state::{State, StateError, StateLock};
pub use xdg::{Locale, NoHomeError, XdgDirs};
