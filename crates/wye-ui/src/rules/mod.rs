//! What only the Qt host needs around `wye_ui_model::rules`.
//!
//! - [`deletions`]: a deletion goes through `SettingsBackend.applyTracked`,
//!   and Undo waits for its answer (RUL-06).
//! - [`files`]: Import Rules… and Export Rules… (RUL-02).

pub mod deletions;
pub mod files;
