//! The rows a surface shows as the JSON text its QML parses.

use serde::Serialize;

/// JSON text for `value`; `[]`, logged, when it cannot be encoded.
pub fn json_text<T: Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot encode a view for QML");
        "[]".to_owned()
    })
}
