//! The history window (17-dialogs.md, DLG-HIS-01 to DLG-HIS-04).
//!
//! - [`filter`]: the search box.
//! - [`view`]: the rows.
//! - [`sync`]: reloading when the history changes, and the row actions.
//! - [`order`]: which parts of a late answer are still news.
//! - [`fixture`]: the self-test's stand-in for the service.

pub mod filter;
pub mod fixture;
pub mod order;
pub mod sync;
pub mod view;
