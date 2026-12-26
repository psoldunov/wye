//! What QML reads, built from a [`Snapshot`]: the target menu, the shown
//! browsers sheet, the hotkey choices and the help texts, as JSON text. The
//! bridge only converts these strings.

use serde_json::{Value, json};
use wye_ui_model::settings::expansion;
use wye_ui_model::settings::hotkeys;
use wye_ui_model::settings::keys::{self, Check};
use wye_ui_model::settings::menu::{self, Surface};
use wye_ui_model::settings::shown;
use wye_ui_model::settings::snapshot::Snapshot;

use crate::json_text::json_text;
use crate::settings::icon::ICONS;

/// The target menu's rows for `surface` (`browsers`, `apps`, `rule`) with
/// `current` checked (TGT-02); `service_id` is the mapped web service on the
/// Apps page. `[]` for an unknown surface.
#[must_use]
pub fn target_menu(
    snapshot: &Snapshot,
    surface: &str,
    current: &Value,
    service_id: &str,
) -> String {
    let rows = Surface::parse(surface)
        .map(|surface| menu::rows(snapshot, surface, current, service_id, ICONS));
    json_text(&rows.unwrap_or_default())
}

/// What the closed target popup row shows for `current` (TGT-01); the
/// arguments are those of [`target_menu`]. `{}` for an unknown surface.
#[must_use]
pub fn target_label(
    snapshot: &Snapshot,
    surface: &str,
    current: &Value,
    service_id: &str,
) -> String {
    Surface::parse(surface).map_or_else(
        || "{}".to_owned(),
        |surface| json_text(&menu::label(snapshot, surface, current, service_id, ICONS)),
    )
}

/// The shown browsers sheet's rows (SHOWN-02, SHOWN-03).
#[must_use]
pub fn shown_rows(snapshot: &Snapshot) -> String {
    json_text(&shown::sheet(snapshot, ICONS))
}

/// The hotkey popup's choices (SHOWN-04).
#[must_use]
pub fn hotkey_choices(snapshot: &Snapshot) -> String {
    json_text(&hotkeys::choices(&snapshot.typed_config()))
}

/// A recorded hotkey checked against the picker's actions (KEY-12):
/// `{"ok": true, "key": …}` or `{"ok": false, "error": …}`.
#[must_use]
pub fn hotkey_check(snapshot: &Snapshot, recorded: &str) -> String {
    let outcome = match hotkeys::check(&snapshot.typed_config(), recorded) {
        Ok(key) => json!({"ok": true, "key": key}),
        Err(error) => json!({"ok": false, "error": error.to_string()}),
    };
    outcome.to_string()
}

/// The rows of the picker keys sheet in order (KEY-20, KEY-22): `actions` and
/// `holdActions`, each `[{key, title}]` with the key in `picker.keys`.
#[must_use]
pub fn picker_key_actions() -> String {
    let row = |key: &str, title: &str| json!({"key": key, "title": title});
    json!({
        "actions": keys::ACTION_KEYS.map(|(action, key)| row(key, action.label())),
        "holdActions": keys::MODIFIER_ACTIONS.map(|(key, title)| row(key, title)),
    })
    .to_string()
}

/// Whether `action` may take the recorded `stored` binding (KEY-21):
/// `{"status": "free" | "duplicate" | "clash" | "invalid", "message": …}`.
#[must_use]
pub fn picker_key_check(snapshot: &Snapshot, action: &str, stored: &str) -> String {
    let outcome = keys::parse(stored).and_then(|binding| {
        keys::check_binding(
            &snapshot.typed_config(),
            &keys::hotkey_uses(&shown::current(snapshot), &snapshot.targets),
            action,
            &binding,
        )
    });
    match outcome {
        Ok(Check::Free) => json!({"status": "free"}),
        Ok(Check::Duplicate) => json!({"status": "duplicate"}),
        Ok(Check::Clash(clash)) => json!({"status": "clash", "message": clash.message()}),
        Err(message) => json!({"status": "invalid", "message": message}),
    }
    .to_string()
}

/// The patch that gives `action` of `snapshot` the `stored` binding, taking
/// it from what had it when `replace` (KEY-02, KEY-21).
///
/// # Errors
///
/// A message for a binding or an action that is not valid, or a configuration
/// that cannot be read.
pub fn picker_key_patch(
    snapshot: &Snapshot,
    action: &str,
    stored: &str,
    replace: bool,
) -> Result<Value, String> {
    let binding = keys::parse(stored)?;
    keys::bind_patch(
        &snapshot.readable_config()?,
        &shown::current(snapshot),
        action,
        &binding,
        replace,
    )
}

fn modifier_set(names: &[String]) -> Result<wye_core::Modifiers, String> {
    let pressed = names
        .iter()
        .map(|name| {
            name.parse::<wye_core::Modifier>()
                .map_err(|error| error.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(wye_core::Modifiers::from_slice(&pressed))
}

/// Whether the held-modifier action `which` may take the pressed `names`:
/// `{"status": "free" | "clash" | "invalid", "message": …}` (KEY-21).
#[must_use]
pub fn modifiers_check(snapshot: &Snapshot, which: &str, names: &[String]) -> String {
    let outcome = modifier_set(names)
        .and_then(|set| keys::check_modifiers(&snapshot.typed_config(), which, set));
    match outcome {
        Ok(None) => json!({"status": "free"}),
        Ok(Some(clash)) => json!({"status": "clash", "message": clash.message()}),
        Err(message) => json!({"status": "invalid", "message": message}),
    }
    .to_string()
}

/// The patch that gives the held-modifier action `which` of `snapshot` the
/// pressed `names`, clearing the action that had them when `replace` (KEY-01,
/// KEY-21).
///
/// # Errors
///
/// A message for a name or an action that is not valid, or a configuration
/// that cannot be read.
pub fn modifiers_patch(
    snapshot: &Snapshot,
    which: &str,
    names: &[String],
    replace: bool,
) -> Result<Value, String> {
    keys::modifiers_patch(
        &snapshot.readable_config()?,
        which,
        modifier_set(names)?,
        replace,
    )
}

/// The URL expansion sheet's rows (DLG-EXP), from what the service shipped
/// and the configuration now.
#[must_use]
pub fn expansion_rows(snapshot: &Snapshot, catalogue: &expansion::Catalogue) -> String {
    json_text(&expansion::rows(
        catalogue,
        &snapshot.typed_config().advanced.expansion,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Snapshot {
        let targets = json!({"targets": [
            {"target": {"picker": true}, "kind": "picker", "name": "Picker"},
            {"target": {"app": "firefox.desktop"}, "kind": "app", "name": "Firefox", "icon": "firefox"}
        ]});
        Snapshot::default()
            .with_config(
                r#"{"browsers":{"primary":{"app":"firefox.desktop"},"alternative-key":["Ctrl"]}}"#,
                1,
            )
            .and_then(|s| s.with_inventory(&targets.to_string(), "{}"))
            .expect("snapshot")
    }

    fn rows(text: &str) -> Vec<Value> {
        serde_json::from_str(text).expect("JSON rows")
    }

    #[test]
    fn key_22_the_keys_sheet_gets_every_action_with_its_name() {
        let sheet: Value = serde_json::from_str(&picker_key_actions()).expect("JSON");
        assert_eq!(
            sheet["actions"][6],
            json!({"key": "copy-link", "title": "Copy link and close"})
        );
        assert_eq!(sheet["actions"].as_array().map(Vec::len), Some(9));
        assert_eq!(
            sheet["holdActions"][0],
            json!({"key": "private-modifier", "title": "Open in private window"})
        );
    }

    #[test]
    fn the_menu_is_json_rows_with_the_current_value_checked() {
        // TGT-03
        let rows = rows(&target_menu(
            &snapshot(),
            "browsers",
            &json!({"app": "firefox.desktop"}),
            "",
        ));
        let checked: Vec<_> = rows.iter().filter(|row| row["checked"] == true).collect();
        assert_eq!(checked.len(), 1);
        assert_eq!(checked[0]["label"], "Firefox");
    }

    #[test]
    fn an_unknown_surface_has_an_empty_menu() {
        assert_eq!(target_menu(&snapshot(), "nope", &json!({}), ""), "[]");
    }

    #[test]
    fn the_default_item_names_the_primary_browser() {
        // APP-04
        let rows = rows(&target_menu(
            &snapshot(),
            "apps",
            &json!({"default": true}),
            "",
        ));
        assert_eq!(rows[0]["label"], "Default (Firefox)");
    }

    #[test]
    fn the_closed_row_shows_the_target() {
        // TGT-01
        let label: Value = serde_json::from_str(&target_label(
            &snapshot(),
            "browsers",
            &json!({"picker": true}),
            "",
        ))
        .expect("json");
        assert_eq!(label["label"], "Picker");
    }

    #[test]
    fn a_reserved_hotkey_is_reported_with_its_action() {
        // KEY-12
        let outcome: Value =
            serde_json::from_str(&hotkey_check(&snapshot(), "Escape")).expect("json");
        assert_eq!(outcome["ok"], false);
        let outcome: Value = serde_json::from_str(&hotkey_check(&snapshot(), "q")).expect("json");
        assert_eq!(outcome, json!({"ok": true, "key": "q"}));
    }

    #[test]
    fn the_shown_sheet_lists_every_installed_browser_when_nothing_is_chosen() {
        // SHOWN-02: an empty list means every installed browser
        let rows = rows(&shown_rows(&snapshot()));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["checked"], true);
    }
}
