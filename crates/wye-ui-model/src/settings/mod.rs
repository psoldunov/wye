//! The Settings window (03-settings-window.md).
//!
//! - [`snapshot`]: what the service said: configuration, status, targets,
//!   services; and how a patch changes it.
//! - [`patch`]: one control's change as an RFC 7386 merge patch (SET-06).
//! - [`save`]: saving a patch with `UpdateConfig`, and what a `Conflict` means
//!   (SET-06); [`read_back`] bounds the read after it, [`checked`] checks a
//!   list before it.
//! - [`order`]: one window's writes one at a time, and which read answers
//!   still count (SET-06).
//! - [`sync`]: reloading and the buttons that act on the machine.
//! - [`menu`]: the target menu (TGT-01 to TGT-07).
//! - [`shown`], [`hotkeys`]: the shown browsers sheet (SHOWN-01 to SHOWN-08).
//! - [`chooser`]: the app chooser (DLG-APP-01 to DLG-APP-04).
//! - [`keys`]: the picker keys sheet's clashes and patches (KEY-20 to KEY-22).
//! - [`shortcuts`]: the global shortcut rows (ADV-05 to ADV-07).
//! - [`expansion`]: the URL expansion sheet (DLG-EXP).
//! - [`record`]: a key press as a stored binding (KEY-02, KEY-03).
//! - [`help`]: the help popover texts (BLK-08, 19-help-texts.md).
//! - [`fixture`]: the self-test's stand-in for the service.

pub mod checked;
pub mod chooser;
pub mod expansion;
pub mod fixture;
pub mod help;
pub mod hotkeys;
pub mod keys;
pub mod menu;
pub mod order;
pub mod patch;
pub mod read_back;
pub mod record;
pub mod save;
pub mod shortcuts;
pub mod shown;
pub mod snapshot;
pub mod sync;
