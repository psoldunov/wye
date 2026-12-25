//! The picker (02-picker.md, 15-keyboard.md).
//!
//! - [`view`]: a `PickerRequest` read into tiles, keymap and metrics.
//! - [`state`]: selection, held modifiers and what each input does.
//! - [`keys`]: key events as the core keymap reads them.
//! - [`tiles`]: the tiles and the Open In list as drawn.

pub mod keys;
pub mod state;
pub mod tiles;
pub mod view;
