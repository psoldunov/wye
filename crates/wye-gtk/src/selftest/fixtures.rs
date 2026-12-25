//! Self-test fixtures: `fixtures/<name>.json`, embedded by `build.rs`.
//!
//! Each file lists the `ShowWindow` calls the self-test makes, exactly as
//! the D-Bus interface would make them (`wye_ui_model::route`):
//!
//! ```json
//! {"cases": [{"action": "show", "key": "settings", "argument": {"page": "general", "fixture": {…}}}]}
//! ```
//!
//! `key` is the window name; `argument` may be a string (passed as-is) or
//! any other JSON value (passed as its JSON text, as the D-Bus call would
//! carry it). A file feeds the surface it is named after, or the one its
//! `surface` field names (`fixtures/rules.json` could feed `settings`).
//!
//! Same format as crates/wye-ui/src/selftest/fixtures.rs, so fixture files
//! can be copied between the two.

use serde::Deserialize;
use serde_json::Value;
use wye_api::actions::Window;
use wye_ui_model::route::{Action, Route};

use crate::surface::Surface;

include!(concat!(env!("OUT_DIR"), "/fixtures.rs"));

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    /// The surface the cases are for, when the file is not named after it.
    #[serde(default)]
    surface: Option<String>,
    cases: Vec<FixtureCase>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureCase {
    action: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    argument: Value,
}

/// One call, as the surface receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    pub action: Action,
    pub key: String,
    pub argument: String,
}

impl Case {
    /// The route the D-Bus interface would have built.
    #[must_use]
    pub fn route(&self, surface: Surface) -> Route<Surface> {
        Route {
            surface,
            action: self.action,
            key: self.key.clone(),
            argument: self.argument.clone(),
        }
    }
}

/// The cases for `surface`.
///
/// # Errors
///
/// When the surface has no fixture, or one is not valid.
pub fn cases(surface: Surface) -> anyhow::Result<Vec<Case>> {
    let name = surface.name();
    let mut cases = Vec::new();
    for (stem, text) in FIXTURES {
        let file: FixtureFile = serde_json::from_str(text)
            .map_err(|error| anyhow::anyhow!("fixtures/{stem}.json: {error}"))?;
        let ours = *stem == name || file.surface.as_deref() == Some(name);
        if !ours {
            continue;
        }
        anyhow::ensure!(!file.cases.is_empty(), "fixtures/{stem}.json has no cases");
        for fixture in file.cases {
            cases.push(case(surface, fixture)?);
        }
    }
    anyhow::ensure!(!cases.is_empty(), "no fixture fixtures/{name}.json");
    Ok(cases)
}

fn case(surface: Surface, fixture: FixtureCase) -> anyhow::Result<Case> {
    let action = [Action::Show, Action::Close, Action::Toggle]
        .into_iter()
        .find(|action| action.as_str() == fixture.action)
        .ok_or_else(|| anyhow::anyhow!("unknown action {:?}", fixture.action))?;
    if surface == Surface::Kit {
        // The gallery has no window name of its own.
        anyhow::ensure!(fixture.key == surface.name(), "the kit's key is \"kit\"");
    } else if matches!(surface, Surface::Picker | Surface::TrayMenu) {
        // `PickerHost1` calls: the key is a request ID (or empty), not a
        // window name.
    } else {
        let window: Window = fixture
            .key
            .parse()
            .map_err(|error| anyhow::anyhow!("key {:?}: {error}", fixture.key))?;
        anyhow::ensure!(
            Surface::for_window(window) == surface,
            "{:?} is not a window of {}",
            fixture.key,
            surface.name()
        );
    }
    let argument = match fixture.argument {
        Value::Null => String::new(),
        Value::String(text) => text,
        other => other.to_string(),
    };
    Ok(Case {
        action,
        key: fixture.key,
        argument,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use wye_ui_model::about::Fixture as AboutFixture;
    use wye_ui_model::history::fixture::Fixture as HistoryFixture;
    use wye_ui_model::onboarding::choices::seed_patch;
    use wye_ui_model::onboarding::flow::Step;
    use wye_ui_model::settings::fixture::Fixture as SettingsFixture;
    use wye_ui_model::settings::snapshot::Snapshot;

    use super::*;

    #[test]
    fn every_surface_has_valid_cases() {
        for surface in Surface::ALL {
            let cases = cases(surface).unwrap_or_else(|error| panic!("{error:#}"));
            assert_ne!(cases, [] as [super::Case; 0]);
        }
    }

    #[test]
    fn a_json_argument_travels_as_text() {
        let case = case(
            Surface::Settings,
            FixtureCase {
                action: "show".into(),
                key: "settings".into(),
                argument: serde_json::json!({"a": 1}),
            },
        )
        .expect("valid");
        assert_eq!(case.argument, r#"{"a":1}"#);
    }

    #[test]
    fn a_case_names_a_window_of_its_surface() {
        let wrong = case(
            Surface::About,
            FixtureCase {
                action: "show".into(),
                key: "settings".into(),
                argument: Value::Null,
            },
        );
        assert!(wrong.is_err());
    }

    /// The `fixture` objects of the cases of `surface`, as JSON text.
    fn service_data(surface: Surface) -> Vec<String> {
        cases(surface)
            .expect("the fixtures are valid")
            .iter()
            .filter_map(|case| serde_json::from_str::<Value>(&case.argument).ok())
            .filter_map(|argument| argument.get("fixture").map(Value::to_string))
            .collect()
    }

    #[test]
    fn settings_and_first_run_fixtures_are_service_data() {
        for surface in [Surface::Settings, Surface::Onboarding] {
            let mut managed = BTreeSet::new();
            for text in service_data(surface) {
                let fixture = SettingsFixture::parse(&text).unwrap_or_else(|e| panic!("{e}"));
                let shown = fixture.apply(&Snapshot::default());
                if fixture.config.is_some() {
                    shown.readable_config().expect("a valid configuration");
                }
                if shown.status.login_managed {
                    managed.insert(shown.status.login_managed_on);
                }
            }
            // GEN-01: Nix starting Wye at login, and not
            assert_eq!(managed, BTreeSet::from([false, true]), "{surface:?}");
        }
    }

    #[test]
    fn first_run_fixtures_reach_every_step_in_light_and_dark() {
        // ONB-01 to ONB-05
        let shown: BTreeSet<_> = cases(Surface::Onboarding)
            .expect("the fixtures are valid")
            .iter()
            .filter_map(|case| serde_json::from_str::<Value>(&case.argument).ok())
            .map(|argument| (argument["step"].as_u64(), argument["scheme"].to_string()))
            .collect();
        for step in Step::ALL {
            for scheme in ["\"light\"", "\"dark\""] {
                let wanted = (u64::try_from(step.index()).ok(), scheme.to_owned());
                assert!(shown.contains(&wanted), "{wanted:?}");
            }
        }
        // ONB-03: one case has browsers and no shown list yet
        assert!(service_data(Surface::Onboarding).iter().any(|text| {
            let fixture = SettingsFixture::parse(text).expect("service data");
            fixture.config.is_some() && seed_patch(&fixture.apply(&Snapshot::default())).is_some()
        }));
    }

    #[test]
    fn dlg_his_04_history_fixtures_show_it_off_empty_and_filled() {
        let shown: BTreeSet<_> = service_data(Surface::History)
            .iter()
            .map(|text| HistoryFixture::parse(text).unwrap_or_else(|e| panic!("{e}")))
            .map(|fixture| (fixture.history.enabled, fixture.history.entries.is_empty()))
            .collect();
        assert!(shown.iter().any(|(enabled, _)| !enabled), "off");
        assert!(shown.contains(&(true, true)), "empty");
        assert!(shown.contains(&(true, false)), "filled");
    }

    #[test]
    fn dlg_abt_02_about_fixtures_list_what_was_detected() {
        let data = service_data(Surface::About);
        assert_ne!(data, [] as [String; 0]);
        for text in data {
            let fixture = AboutFixture::parse(&text).unwrap_or_else(|e| panic!("{e}"));
            assert!(fixture.troubleshooting.contains("Held keys: "));
        }
    }
}
