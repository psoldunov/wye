//! The self-test's stand-in for the service: what it would have returned to
//! Settings and first run, shown without a bus.

use serde::Deserialize;
use serde_json::Value;
use wye_api::apps::AppList;
use wye_api::expansion::ExpansionCatalogue;
use wye_api::services::ServiceList;
use wye_api::shortcuts::Shortcuts;
use wye_api::status::Status;
use wye_api::targets::TargetInventory;

use super::snapshot::Snapshot;

/// The revision a fixture reports when it names none.
const DEFAULT_REVISION: u64 = 1;

/// What a `fixture` case holds. Every part is optional: a later fixture
/// changes only the parts it names (a read-only `status`, say) and keeps the
/// rest of what the window shows.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fixture {
    /// `GetConfig`, in the configuration's kebab-case shape.
    #[serde(default)]
    pub config: Option<Value>,
    #[serde(default)]
    pub revision: Option<u64>,
    /// `Status`.
    #[serde(default)]
    pub status: Option<Status>,
    /// `GetTargets`.
    #[serde(default)]
    pub targets: Option<TargetInventory>,
    /// `GetServices`.
    #[serde(default)]
    pub services: Option<ServiceList>,
    /// `GetApps(true)`.
    #[serde(default)]
    pub apps: Option<AppList>,
    /// `GetShortcuts`.
    #[serde(default)]
    pub shortcuts: Option<Shortcuts>,
    /// `GetExpansionCatalogue`.
    #[serde(default)]
    pub expansion: Option<ExpansionCatalogue>,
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

    /// `base` with the parts this fixture names replaced.
    #[must_use]
    pub fn apply(&self, base: &Snapshot) -> Snapshot {
        Snapshot {
            config: self.config.clone().unwrap_or_else(|| base.config.clone()),
            revision: self.revision.unwrap_or(if base.revision == 0 {
                DEFAULT_REVISION
            } else {
                base.revision
            }),
            status: self.status.clone().unwrap_or_else(|| base.status.clone()),
            targets: self.targets.clone().unwrap_or_else(|| base.targets.clone()),
            services: self
                .services
                .clone()
                .unwrap_or_else(|| base.services.clone()),
            inventory_revision: base.inventory_revision,
            chosen: base.chosen.clone(),
        }
        .with_service_targets()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_fixture_changes_nothing_but_starts_at_a_revision() {
        let base = Snapshot::default();
        let snapshot = Fixture::parse("{}").expect("fixture").apply(&base);
        assert_eq!(snapshot.config, base.config);
        assert_eq!(snapshot.revision, DEFAULT_REVISION);
    }

    #[test]
    fn a_later_fixture_keeps_what_it_does_not_name() {
        let first = Fixture::parse(r#"{"config": {"general": {}}, "revision": 4}"#)
            .expect("fixture")
            .apply(&Snapshot::default());
        let second = Fixture::parse(r#"{"status": {"config": {"writable": true}}}"#)
            .expect("fixture")
            .apply(&first);
        assert_eq!(second.config, first.config);
        assert_eq!(second.revision, 4);
        assert!(second.writable());
    }
}
