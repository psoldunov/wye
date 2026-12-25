//! The Settings window's side of the bridge (03-settings-window.md) over
//! `wye_ui_model::settings`. `bridge/settings.rs` and `bridge/app_chooser.rs`
//! convert types and call it.
//!
//! - [`controls`]: the bridge's invokables that save one control's change and
//!   the queries the controls read.
//! - [`pages`]: the bridge's invokables for the Picker, Extras and Advanced pages.
//! - [`view`]: the JSON QML reads, built from a snapshot.
//! - [`icon`]: icons as QML draws them.

pub mod controls;
pub mod icon;
pub mod pages;
pub mod view;
