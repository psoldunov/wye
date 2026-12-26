//! What Wye's windows show and what their controls do, for both UI hosts
//! (`wye-ui` on Qt, `wye-gtk` on GTK). No toolkit: a host turns its events
//! into calls here and draws the rows, patches and effects it gets back.
//!
//! One module per window, and at the top what the whole host needs:
//! [`route`] (from a D-Bus call to a surface), [`edits`] (saving what a
//! window changes), [`single_instance`], [`live_argument`], [`icons`] and
//! [`snapshot_name`].
//!
//! What differs per host is an argument: [`icons::Icons`],
//! [`route::Surfaces`] and the label function of
//! [`settings::shortcuts::view`].

pub mod about;
pub mod edits;
pub mod history;
pub mod icons;
pub mod live_argument;
pub mod onboarding;
pub mod picker;
pub mod route;
pub mod rules;
pub mod script_editor;
pub mod service;
pub mod settings;
pub mod single_instance;
pub mod snapshot_name;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod tray_menu;
