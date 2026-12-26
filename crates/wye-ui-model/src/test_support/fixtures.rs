//! What the self-test fixtures of both hosts must hold. Each check takes the
//! arguments of one surface's cases, since every host has its own files.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::about::Fixture as AboutFixture;
use crate::history::fixture::Fixture as HistoryFixture;
use crate::onboarding::choices::seed_patch;
use crate::onboarding::flow::Step;
use crate::settings::fixture::Fixture as SettingsFixture;
use crate::settings::snapshot::Snapshot;

/// The JSON values among the case `arguments`.
fn requests(arguments: &[String]) -> impl Iterator<Item = Value> {
    arguments
        .iter()
        .filter_map(|argument| serde_json::from_str(argument).ok())
}

/// The `fixture` objects in the case `arguments`, as JSON text.
fn service_data(arguments: &[String]) -> Vec<String> {
    requests(arguments)
        .filter_map(|argument| argument.get("fixture").map(Value::to_string))
        .collect()
}

/// The Settings or first-run fixtures in `arguments` are service data, with
/// Nix starting Wye at login in one and not in another (GEN-01).
///
/// # Panics
///
/// When they are not.
pub fn assert_settings_data(arguments: &[String]) {
    let mut managed = BTreeSet::new();
    for text in service_data(arguments) {
        let fixture = SettingsFixture::parse(&text).unwrap_or_else(|e| panic!("{e}"));
        let shown = fixture.apply(&Snapshot::default());
        if fixture.config.is_some() {
            shown.readable_config().expect("a valid configuration");
        }
        if shown.status.login_managed {
            managed.insert(shown.status.login_managed_on);
        }
    }
    assert_eq!(managed, BTreeSet::from([false, true]));
}

/// The first-run cases in `arguments` reach every step in light and dark
/// (ONB-01 to ONB-05), one with browsers and no shown list yet (ONB-03).
///
/// # Panics
///
/// When they do not.
pub fn assert_first_run_steps(arguments: &[String]) {
    let shown: BTreeSet<_> = requests(arguments)
        .map(|argument| (argument["step"].as_u64(), argument["scheme"].to_string()))
        .collect();
    for step in Step::ALL {
        for scheme in ["\"light\"", "\"dark\""] {
            let wanted = (u64::try_from(step.index()).ok(), scheme.to_owned());
            assert!(shown.contains(&wanted), "{wanted:?}");
        }
    }
    assert!(service_data(arguments).iter().any(|text| {
        let fixture = SettingsFixture::parse(text).expect("service data");
        fixture.config.is_some() && seed_patch(&fixture.apply(&Snapshot::default())).is_some()
    }));
}

/// The history fixtures in `arguments` show it off, empty and filled
/// (DLG-HIS-04).
///
/// # Panics
///
/// When they do not.
pub fn assert_history_states(arguments: &[String]) {
    let shown: BTreeSet<_> = service_data(arguments)
        .iter()
        .map(|text| HistoryFixture::parse(text).unwrap_or_else(|e| panic!("{e}")))
        .map(|fixture| (fixture.history.enabled, fixture.history.entries.is_empty()))
        .collect();
    assert!(shown.iter().any(|(enabled, _)| !enabled), "off");
    assert!(shown.contains(&(true, true)), "empty");
    assert!(shown.contains(&(true, false)), "filled");
}

/// The About fixtures in `arguments` list what was detected (DLG-ABT-02).
///
/// # Panics
///
/// When they do not, or there is none.
pub fn assert_about_data(arguments: &[String]) {
    let data = service_data(arguments);
    assert_ne!(data, [] as [String; 0]);
    for text in data {
        let fixture = AboutFixture::parse(&text).unwrap_or_else(|e| panic!("{e}"));
        assert!(fixture.troubleshooting.contains("Held keys: "));
    }
}
