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
    use wye_api::actions::Window;
    use wye_api::picker::PickerRequest;
    use wye_api::tray::TrayMenu;
    use wye_ui_model::test_support::fixtures;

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

    /// The arguments of the cases of `surface`.
    fn arguments(surface: Surface) -> Vec<String> {
        cases(surface)
            .expect("the fixtures are valid")
            .into_iter()
            .map(|case| case.argument)
            .collect()
    }

    #[test]
    fn gen_01_settings_and_first_run_fixtures_are_service_data() {
        fixtures::assert_settings_data(&arguments(Surface::Settings));
        fixtures::assert_settings_data(&arguments(Surface::Onboarding));
    }

    #[test]
    fn onb_01_first_run_fixtures_reach_every_step_in_light_and_dark() {
        fixtures::assert_first_run_steps(&arguments(Surface::Onboarding));
    }

    #[test]
    fn dlg_his_04_history_fixtures_show_it_off_empty_and_filled() {
        fixtures::assert_history_states(&arguments(Surface::History));
    }

    #[test]
    fn dlg_abt_02_about_fixtures_list_what_was_detected() {
        fixtures::assert_about_data(&arguments(Surface::About));
    }
}
