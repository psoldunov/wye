//! The self-test's stand-in for the service: what `GetHistory` and
//! `GetTargets` would have returned, shown without a bus.

use serde::Deserialize;
use wye_api::history::History;
use wye_api::targets::TargetInventory;

use super::sync::{Known, Snapshot};

/// What a `fixture` case holds.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fixture {
    #[serde(default)]
    pub history: History,
    #[serde(default)]
    pub targets: TargetInventory,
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

    /// What the window shows for this fixture.
    #[must_use]
    pub fn snapshot(self) -> Snapshot {
        Snapshot {
            history: self.history,
            targets: self.targets,
            known: Known::default(),
        }
    }
}
