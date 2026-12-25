//! Text for QML: a `QString`, and the rows a surface shows as the JSON its
//! QML parses.

use cxx_qt_lib::QString;
use serde::Serialize;

/// The Qt string for `text`.
pub fn q(text: &str) -> QString {
    QString::from(text)
}

/// JSON text for `value`; `[]`, logged, when it cannot be encoded.
pub fn json_text<T: Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot encode a view for QML");
        "[]".to_owned()
    })
}
