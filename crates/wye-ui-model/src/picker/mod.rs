//! The picker (02-picker.md, 15-keyboard.md).
//!
//! - [`view`]: a `PickerRequest` read into tiles, keymap and metrics.
//! - [`state`]: selection, held modifiers and what each input does.
//! - [`tiles`]: the tiles and the Open In list as drawn.

use std::collections::HashMap;

use wye_api::{Error, context, proxy::Wye1Proxy};
use zbus::zvariant::Value;

pub mod state;
pub mod tiles;
pub mod view;

/// Send `choice` for `request_id` through `proxy`, including `token` only
/// when the compositor gave the host one (PIPE-13, PICK-29).
///
/// # Errors
///
/// Returns the service's error if it could not take the choice.
pub async fn chose(
    proxy: &Wye1Proxy<'_>,
    request_id: &str,
    choice: &state::ChoiceOut,
    token: &str,
) -> Result<(), Error> {
    let mut options = HashMap::from([
        (context::OPTION_BACKGROUND, Value::from(choice.background)),
        (context::OPTION_NEW_WINDOW, Value::from(choice.new_window)),
    ]);
    if !token.is_empty() {
        options.insert(context::OPTION_ACTIVATION_TOKEN, Value::from(token));
    }
    proxy
        .picker_chose(request_id, &choice.target, options)
        .await
}
