//! The Rules page's list (RUL-01, RUL-07): the rules from the configuration
//! and the one-line summary under each name.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;
use wye_api::apps::AppList;
use wye_core::{Rule, SourceAppSpec};

use crate::icons::Icons;

/// Matchers named in a summary before "and N more".
const SUMMARY_MATCHERS: usize = 3;
/// Separator between the summary's parts.
const DOT: &str = " \u{b7} ";

/// Desktop ID to app name, for "from Slack".
pub type AppNames = HashMap<String, String>;

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowView {
    /// Position in the configuration.
    pub index: usize,
    pub name: String,
    /// "github.com, gitlab.com · from Slack · Shift".
    pub summary: String,
    pub enabled: bool,
    /// The target in its configuration shape, for `targetLabel`.
    pub target: Value,
}

/// The rules in `GetConfig`'s JSON; none when it has none.
///
/// # Errors
///
/// When the text is not a configuration or its rules cannot be read. A
/// change built on "no rules" instead would save an empty list and delete
/// every rule, so the caller builds none.
pub fn rules_of(config_json: &str) -> Result<Vec<Rule>, String> {
    let config: Value = serde_json::from_str(config_json)
        .map_err(|error| format!("the configuration is not JSON: {error}"))?;
    match config.get("rules") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(rules) => serde_json::from_value(rules.clone())
            .map_err(|error| format!("the rules cannot be read: {error}")),
    }
}

/// Names by desktop ID from `GetApps(true)`'s JSON (or the fixture's).
#[must_use]
pub fn app_names(apps_json: &str) -> AppNames {
    wye_api::json::decode::<AppList>("AppList", apps_json)
        .map(|list| {
            list.apps
                .into_iter()
                .map(|app| (app.id, app.name))
                .collect()
        })
        .unwrap_or_default()
}

/// The list's rows.
#[must_use]
pub fn rows(rules: &[Rule], names: &AppNames) -> Vec<RowView> {
    rules
        .iter()
        .enumerate()
        .map(|(index, rule)| RowView {
            index,
            name: rule.name.clone(),
            summary: summary(rule, names),
            enabled: rule.enabled,
            target: serde_json::to_value(&rule.target).unwrap_or(Value::Null),
        })
        .collect()
}

/// RUL-07: the conditions in one dimmed line.
fn summary(rule: &Rule, names: &AppNames) -> String {
    let patterns: Vec<&str> = rule
        .url_matchers
        .iter()
        .map(|matcher| matcher.pattern.as_str())
        .collect();
    let matchers = match patterns.len() {
        0 => None,
        count if count <= SUMMARY_MATCHERS => Some(patterns.join(", ")),
        count => Some(format!(
            "{} and {} more",
            patterns
                .get(..SUMMARY_MATCHERS)
                .unwrap_or_default()
                .join(", "),
            count - SUMMARY_MATCHERS
        )),
    };
    let sources = (!rule.source_apps.is_empty()).then(|| {
        let apps: Vec<String> = rule
            .source_apps
            .iter()
            .map(|spec| app_name(spec, names))
            .collect();
        format!("from {}", apps.join(", "))
    });
    let keys = (!rule.held_keys.is_empty()).then(|| {
        rule.held_keys
            .iter()
            .map(wye_core::Modifier::name)
            .collect::<Vec<_>>()
            .join("+")
    });
    let parts: Vec<String> = [matchers, sources, keys].into_iter().flatten().collect();
    if parts.is_empty() {
        "No conditions".to_owned()
    } else {
        parts.join(DOT)
    }
}

/// A source-app row of the rule editor (RUL-16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceRow {
    /// The value stored in the rule.
    pub spec: String,
    pub name: String,
    /// What [`Icons::source`] made of it, empty for none.
    pub icon: String,
}

/// The rows for `specs` with names and icons from `apps_json`.
#[must_use]
pub fn source_rows(specs: &[String], apps_json: &str, icons: Icons) -> Vec<SourceRow> {
    let apps = wye_api::json::decode::<AppList>("AppList", apps_json)
        .map(|list| list.apps)
        .unwrap_or_default();
    let names: AppNames = apps
        .iter()
        .map(|app| (app.id.clone(), app.name.clone()))
        .collect();
    specs
        .iter()
        .map(|spec| {
            let parsed = SourceAppSpec::from(spec.clone());
            let icon = apps
                .iter()
                .find(|app| app.id == *spec)
                .map(|app| icons.source(app.icon.as_deref()))
                .unwrap_or_default();
            SourceRow {
                spec: spec.clone(),
                name: app_name(&parsed, &names),
                icon,
            }
        })
        .collect()
}

/// An app's name, else its desktop ID without `.desktop`, else the
/// executable.
fn app_name(spec: &SourceAppSpec, names: &AppNames) -> String {
    match spec {
        SourceAppSpec::Desktop(id) => names.get(id.as_str()).cloned().unwrap_or_else(|| {
            id.as_str()
                .strip_suffix(".desktop")
                .unwrap_or(id.as_str())
                .to_owned()
        }),
        SourceAppSpec::Executable(name) => name.clone(),
    }
}

/// RUL-23: whether `target` (a configuration target) can be told to open a
/// new window, as the inventory in `targets_json` (`GetTargets`) says. The
/// default, the picker and a target the inventory does not list cannot.
#[must_use]
pub fn opens_new_window(targets_json: &str, target: &Value) -> bool {
    serde_json::from_str::<Value>(targets_json)
        .ok()
        .and_then(|inventory| {
            inventory
                .get("targets")?
                .as_array()?
                .iter()
                .find(|info| info.get("target") == Some(target))?
                .pointer("/capabilities/newWindow")?
                .as_bool()
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::icons::TEST_ICONS;

    #[test]
    fn rul_23_only_a_target_that_opens_new_windows_offers_it() {
        let targets = json!({"targets": [
            {"target": {"app": "firefox.desktop"}, "capabilities": {"newWindow": true}},
            {"target": {"custom": {"exec": "/bin/x"}}, "capabilities": {"newWindow": false}}
        ]})
        .to_string();
        assert!(opens_new_window(
            &targets,
            &json!({"app": "firefox.desktop"})
        ));
        assert!(!opens_new_window(
            &targets,
            &json!({"custom": {"exec": "/bin/x"}})
        ));
        assert!(!opens_new_window(&targets, &json!({"default": true})));
        assert!(!opens_new_window("", &json!({"app": "firefox.desktop"})));
    }

    fn rule(value: &Value) -> Rule {
        serde_json::from_value(value.clone()).expect("a rule")
    }

    fn names() -> AppNames {
        AppNames::from([("com.slack.Slack.desktop".to_owned(), "Slack".to_owned())])
    }

    #[test]
    fn rul_07_summaries_list_the_conditions() {
        let rule = rule(&json!({
            "name": "Code",
            "url-matchers": [{"pattern": "github.com"}, {"kind": "prefix", "pattern": "gitlab.com"}],
            "source-apps": ["com.slack.Slack.desktop", "discord"],
            "held-keys": ["Shift"]
        }));
        assert_eq!(
            summary(&rule, &names()),
            "github.com, gitlab.com \u{b7} from Slack, discord \u{b7} Shift"
        );
    }

    #[test]
    fn long_matcher_lists_are_shortened() {
        let rule = rule(&json!({
            "name": "Many",
            "url-matchers": [{"pattern": "a.b"}, {"pattern": "c.d"}, {"pattern": "e.f"}, {"pattern": "g.h"}, {"pattern": "i.j"}]
        }));
        assert_eq!(summary(&rule, &names()), "a.b, c.d, e.f and 2 more");
        assert_eq!(
            summary(&self::rule(&json!({"name": "x"})), &names()),
            "No conditions"
        );
    }

    #[test]
    fn rul_16_source_rows_have_names() {
        let apps = json!({"apps": [{"id": "com.slack.Slack.desktop", "name": "Slack"}], "recentSources": []}).to_string();
        let rows = source_rows(
            &["com.slack.Slack.desktop".into(), "discord".into()],
            &apps,
            TEST_ICONS,
        );
        assert_eq!(rows[0].name, "Slack");
        assert_eq!(rows[1].name, "discord");
        assert_eq!(rows[1].icon, "");
    }

    #[test]
    fn unknown_apps_show_their_id() {
        let rule = rule(&json!({"name": "x", "source-apps": ["org.kde.dolphin.desktop"]}));
        assert_eq!(summary(&rule, &AppNames::new()), "from org.kde.dolphin");
    }

    #[test]
    fn rows_come_from_the_configuration() {
        let config = json!({"rules": [
            {"name": "A", "enabled": false, "target": {"app": "firefox.desktop"}, "url-matchers": [{"pattern": "a.b"}]},
            {"name": "B"}
        ]})
        .to_string();
        let rows = rows(&rules_of(&config).expect("rules"), &names());
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].enabled);
        assert_eq!(rows[0].target, json!({"app": "firefox.desktop"}));
        assert_eq!(rows[1].index, 1);
        assert!(rules_of("nope").is_err(), "not a configuration");
        assert!(rules_of(r#"{"rules": [{"enabled": "yes"}]}"#).is_err());
        assert_eq!(rules_of("{}"), Ok(Vec::new()));
        assert!(app_names("nope").is_empty());
    }
}
