//! What About says about Wye itself in both hosts (DLG-ABT-01), and its
//! self-test data: what `Version` and `GetTroubleshooting` would have
//! returned, shown without a bus.

use serde::Deserialize;

/// The project's home, also its issue tracker's parent (Cargo.toml
/// `repository`).
pub const HOMEPAGE: &str = "https://github.com/psoldunov/wye";
/// Where bugs go (DLG-ABT-01, "issue tracker").
pub const ISSUE_TRACKER: &str = "https://github.com/psoldunov/wye/issues";
/// What Wye is, in one line.
pub const DESCRIPTION: &str = "Opens every link in the browser you want.";
/// Who wrote it, and the year (LICENSE).
pub const COPYRIGHT: &str = "© 2026 Philipp Soldunov";
/// The hosts' own version, which every crate of the workspace shares, for
/// when the service does not answer.
pub const UI_VERSION: &str = env!("CARGO_PKG_VERSION");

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_links_are_the_repository() {
        let manifest = include_str!("../../../Cargo.toml");
        assert!(manifest.contains(&format!("repository = \"{HOMEPAGE}\"")));
        assert!(ISSUE_TRACKER.starts_with(HOMEPAGE));
    }
}
