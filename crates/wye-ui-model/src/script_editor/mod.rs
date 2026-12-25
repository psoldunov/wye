//! The script editor's logic without Qt (16-script-editor.md); the bridge
//! `bridge/script_editor.rs` only converts types and calls the service.

pub mod document;
pub mod editing;
pub mod opening;
pub mod readiness;
pub mod result;
pub mod session;
