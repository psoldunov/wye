//! The transform script editor (16-script-editor.md).
//!
//! - [`opening`]: the script a request names, the title, the self-test's data.
//! - [`session`]: which answers still apply, unread disk changes and reopening (SCR-08, SCR-10).
//! - [`document`]: saved against edited text (SCR-07).
//! - [`editing`]: brackets and the indent Return adds (SCR-02).
//! - [`readiness`]: the first run waits for the script and the link.
//! - [`result`]: what a `RunScript` answer shows (SCR-04).

pub mod document;
pub mod editing;
pub mod opening;
pub mod readiness;
pub mod result;
pub mod session;
