//! A picker request: Firefox (hotkey `f`, private windows),
//! a Chrome profile (hotkey `2`, badge), and Brave in the Open In menu.

use crate::picker::view::PickerView;

/// The service's shared picker contract.
///
/// # Panics
///
/// When the contract fixture is invalid JSON.
#[must_use]
pub fn request() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../wye-ui/fixtures/picker/contract.json"
    ))
    .expect("valid picker contract")
}

/// The view of [`request`].
///
/// # Panics
///
/// When `PickerView` no longer reads it.
#[must_use]
pub fn view() -> PickerView {
    PickerView::parse(&request().to_string()).expect("the fixture is a valid request")
}
