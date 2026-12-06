//! The Rules page, the rule editor and the rule tester without Qt
//! (08-rules.md, 17-dialogs.md "Rule tester"). The bridges
//! `bridge/rules.rs` and `bridge/tester.rs` convert types and call the
//! service; the page saves through `SettingsBackend.applyPatch`, and a
//! deletion through `applyTracked`, so Undo waits for the answer.

pub mod deletions;
pub mod draft;
pub mod files;
pub mod list;
pub mod ops;
#[path = "../../../wye-gtk/src/rules/origin.rs"]
pub mod origin;
pub mod tester;
