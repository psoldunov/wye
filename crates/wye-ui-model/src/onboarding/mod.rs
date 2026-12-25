//! The first-run window (18-onboarding.md, ONB-01 to ONB-06). Its self-test
//! data is `settings::fixture::Fixture`.
//!
//! - [`first_run`]: the choices made on the service, and how Done and closing
//!   early end the walk-through (ONB-05, ONB-06).
//! - [`flow`]: the steps, and what moving between them asks for.
//! - [`choices`]: the browsers step's menus and checklist, and the patches.
//! - [`desktop`]: what the integration step says on each desktop.
//! - [`shell`]: GNOME Shell's extension, its state and **Enable** (ONB-04).
//! - [`view`]: what the window shows.
//! - [`walk`]: the writes in order, and how Done and closing early end the
//!   walk-through (ONB-05, ONB-06).
//! - [`sync`]: reading state and carrying out choices, over D-Bus.

pub mod choices;
pub mod desktop;
pub mod first_run;
pub mod flow;
pub mod shell;
pub mod sync;
pub mod view;
pub mod walk;
