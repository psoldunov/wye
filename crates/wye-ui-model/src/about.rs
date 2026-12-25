//! About's self-test data: what `Version` and `GetTroubleshooting` would have
//! returned, shown without a bus.

use serde::Deserialize;

/// What a `fixture` case holds.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fixture {
    /// `Version`.
    pub version: String,
    /// `GetTroubleshooting`.
    pub troubleshooting: String,
}

impl Fixture {
    /// Read a fixture from its JSON text.
    ///
    /// # Errors
    ///
    /// The serde error, naming the field, when the text is not a fixture.
    pub fn parse(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }
}
