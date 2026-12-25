//! Self-test fixtures: `fixtures/<surface>.json`, embedded by `build.rs`.
//!
//! Each file lists the calls the self-test makes on the surface root,
//! exactly as `Main.qml` makes them for a D-Bus call (`wye_ui_model::route`):
//!
//! ```json
//! {"cases": [{"action": "show", "key": "1", "argument": {"url": {"full": "…"}}}]}
//! ```
//!
//! `argument` may be a string (passed as-is) or any other JSON value
//! (passed as its JSON text, as the D-Bus call would carry it).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wye_ui_model::route::Action;

use crate::surface::Surface;

include!(concat!(env!("OUT_DIR"), "/fixtures.rs"));

/// The actions a case may name.
const ACTIONS: [Action; 3] = [Action::Show, Action::Close, Action::Toggle];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    /// The surface the cases are for, when the file is not named after it
    /// (`fixtures/rules.json` feeds `settings`).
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

/// One call, as QML receives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Case {
    pub action: String,
    pub key: String,
    pub argument: String,
}

/// The cases for `surface`.
///
/// # Errors
///
/// When the surface has no fixture, or it is not valid.
pub fn cases(surface: Surface) -> anyhow::Result<Vec<Case>> {
    let name = surface.name();
    anyhow::ensure!(
        FIXTURES.iter().any(|(stem, _)| *stem == name),
        "no fixture fixtures/{name}.json"
    );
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
            cases.push(case(fixture)?);
        }
    }
    Ok(cases)
}

fn case(fixture: FixtureCase) -> anyhow::Result<Case> {
    anyhow::ensure!(
        ACTIONS
            .iter()
            .any(|action| action.as_str() == fixture.action),
        "unknown action {:?}",
        fixture.action
    );
    let argument = match fixture.argument {
        Value::Null => String::new(),
        Value::String(text) => text,
        other => other.to_string(),
    };
    Ok(Case {
        action: fixture.action,
        key: fixture.key,
        argument,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use wye_api::actions::Window;
    use wye_api::picker::PickerRequest;
    use wye_api::tray::TrayMenu;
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
            assert_ne!(cases, [] as [Case; 0]);
        }
    }

    #[test]
    fn picker_fixtures_keep_every_tile_in_order() {
        for case in cases(Surface::Picker).expect("cases") {
            if case.action == "show" {
                let request = wye_api::json::decode::<PickerRequest>("fixture", &case.argument)
                    .unwrap_or_else(|error| panic!("{error}"));
                let raw: Value = serde_json::from_str(&case.argument).expect("fixture JSON");
                let tiles = raw["tiles"].as_array().expect("tiles");
                let view = wye_ui_model::picker::view::PickerView::parse(&case.argument)
                    .expect("renderable fixture");
                assert_eq!(view.tiles.len(), tiles.len(), "{}", case.key);
                assert_eq!(request.tiles.len(), tiles.len(), "{}", case.key);
                for (tile, raw) in view.tiles.iter().zip(tiles) {
                    assert_eq!(tile.plain.target, raw["target"], "{}", case.key);
                    assert_eq!(
                        tile.name,
                        raw["name"].as_str().expect("name"),
                        "{}",
                        case.key
                    );
                }
                assert!(!case.key.is_empty(), "a picker request needs an id");
            }
        }
    }

    #[test]
    fn the_shared_picker_contract_round_trips_exactly() {
        let expected = wye_ui_model::test_support::picker::request();
        let request: PickerRequest =
            serde_json::from_value(expected.clone()).expect("wire request");
        assert_eq!(
            serde_json::to_value(request).expect("serializable request"),
            expected
        );
    }

    #[test]
    fn tray_menu_fixtures_are_real_menus() {
        for case in cases(Surface::TrayMenu).expect("cases") {
            wye_api::json::decode::<TrayMenu>("fixture", &case.argument)
                .unwrap_or_else(|error| panic!("{error}"));
        }
    }

    #[test]
    fn window_fixtures_name_windows_of_their_surface() {
        let windowed = Surface::ALL
            .into_iter()
            .filter(|surface| !matches!(surface, Surface::Picker | Surface::TrayMenu));
        for surface in windowed {
            for case in cases(surface).expect("cases") {
                let window: Window = case.key.parse().expect("a window name");
                assert_eq!(Surface::for_window(window), surface, "{case:?}");
            }
        }
    }

    #[test]
    fn a_json_argument_travels_as_text() {
        let case = case(FixtureCase {
            action: "show".into(),
            key: String::new(),
            argument: serde_json::json!({"a": 1}),
        })
        .expect("valid");
        assert_eq!(case.argument, r#"{"a":1}"#);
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
