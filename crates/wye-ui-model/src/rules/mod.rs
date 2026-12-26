//! The Rules page, the rule editor and the rule tester (08-rules.md,
//! 17-dialogs.md "Rule tester").
//!
//! - [`list`]: the rows and their one-line summaries (RUL-07).
//! - [`ops`]: move, toggle, delete, undo, duplicate, save, each a new list
//!   and the merge patch that stores it (RUL-02 to RUL-28).
//! - [`draft`]: the editor's draft, its prefill and validity (RUL-10 to
//!   RUL-28, PICK-31).
//! - [`matcher_kinds`]: the kinds of URL matcher with their examples
//!   (RUL-14, RUL-19).
//! - [`origin`]: the rule an editor opened, and where Reload finds it
//!   (RUL-20, RUL-28).
//! - [`tester`]: `TestLink`'s trace as rows (DLG-TST-01, DLG-TST-02).

pub mod draft;
pub mod list;
pub mod matcher_kinds;
pub mod ops;
pub mod origin;
pub mod tester;
