//! The surfaces `wye-gtk` shows: one top-level window or dialog each, created
//! on first use and kept for the life of the process (SET-04). Sheets (the
//! rule editor, the tester, the app chooser) live inside the Settings window
//! and are not surfaces of their own.
//!
//! The picker and the tray-menu popup are surfaces too, for sessions where
//! the GNOME Shell extension does not draw them (`crate::host`, ADV-12).
//! Neither is a window name: only `PickerHost1` routes to them.

use wye_api::actions::Window;

/// One window or dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface {
    /// Settings, with its sheets (03-settings-window.md).
    Settings,
    /// The script editor (16-script-editor.md).
    ScriptEditor,
    /// History (DLG-HIS).
    History,
    /// About (DLG-ABT).
    About,
    /// First run (18-onboarding.md).
    Onboarding,
    /// The widget kit's gallery: the self-test's only, no window name routes
    /// here (`crate::selftest::kit`).
    Kit,
    /// The picker (02-picker.md), from `PickerHost1.ShowPicker`.
    Picker,
    /// The tray-menu popup (TRAY-08), from `PickerHost1.ShowMenu`.
    TrayMenu,
}

impl Surface {
    /// Every surface, in the order the self-test shows them.
    pub const ALL: [Self; 8] = [
        Self::Settings,
        Self::ScriptEditor,
        Self::History,
        Self::About,
        Self::Onboarding,
        Self::Kit,
        Self::Picker,
        Self::TrayMenu,
    ];

    /// The name the self-test uses; also the fixture's file stem.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::ScriptEditor => "script-editor",
            Self::History => "history",
            Self::About => "about",
            Self::Onboarding => "onboarding",
            Self::Kit => "kit",
            Self::Picker => "picker",
            Self::TrayMenu => "tray-menu",
        }
    }

    /// The surface called `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|surface| surface.name() == name)
    }

    /// The surface that shows `window` (`Windows1.ShowWindow`). The rule
    /// editor and the rule tester are sheets of the Settings window.
    pub const fn for_window(window: Window) -> Self {
        match window {
            Window::Settings | Window::RuleEditor | Window::TestRules => Self::Settings,
            Window::FirstRun => Self::Onboarding,
            Window::History => Self::History,
            Window::About => Self::About,
            Window::ScriptEditor => Self::ScriptEditor,
        }
    }

    /// The part of a `ShowWindow` argument the resident host acts on.
    ///
    /// Every surface reads a JSON object as a self-test case (fixtures that
    /// replace the service, sheets, forced questions). Any local process can
    /// call `ShowWindow`, so outside `--self-test-child` only the documented
    /// shapes pass (`docs/dbus-api.md`, SET-04): a page name, a rule-editor
    /// prefill, the tester's `url`, the script editor's `scope` and
    /// `ruleName`. `key` is the window name and `argument` its argument; the
    /// picker's and the tray menu's payloads pass unchanged.
    #[must_use]
    pub fn live_argument(self, key: &str, argument: &str) -> String {
        let keep: &[&str] = match self {
            Self::Picker | Self::TrayMenu => return argument.to_owned(),
            Self::Settings if key == Window::RuleEditor.as_str() => return argument.to_owned(),
            Self::Settings if key == Window::TestRules.as_str() => &["url"],
            Self::ScriptEditor => &["scope", "ruleName"],
            Self::Settings | Self::History | Self::About | Self::Onboarding | Self::Kit => &[],
        };
        if !argument.trim_start().starts_with('{') {
            return argument.to_owned();
        }
        let mut object =
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(argument)
                .unwrap_or_default();
        object.retain(|name, _| keep.contains(&name.as_str()));
        if object.is_empty() {
            String::new()
        } else {
            serde_json::Value::Object(object).to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn names_are_unique_and_round_trip() {
        let names: HashSet<_> = Surface::ALL.map(Surface::name).into_iter().collect();
        assert_eq!(names.len(), Surface::ALL.len());
        for surface in Surface::ALL {
            assert_eq!(Surface::from_name(surface.name()), Some(surface));
        }
        assert_eq!(Surface::from_name("tray"), None);
    }

    #[test]
    fn set_04_the_resident_host_drops_self_test_arguments() {
        let settings = |key, argument| Surface::Settings.live_argument(key, argument);
        assert_eq!(settings("settings", "rules"), "rules");
        assert_eq!(settings("settings", r#"{"fixture":{}}"#), "");
        assert_eq!(settings("settings", "{}"), "");
        assert_eq!(
            settings("test-rules", r#"{"url":"https://a.example","trace":{}}"#),
            r#"{"url":"https://a.example"}"#
        );
        assert_eq!(settings("rule-editor", r#"{"index":1}"#), r#"{"index":1}"#);
        assert_eq!(
            Surface::ScriptEditor.live_argument(
                "script-editor",
                r#"{"scope":"rule:gh","fixture":{"source":"x"}}"#
            ),
            r#"{"scope":"rule:gh"}"#
        );
        assert_eq!(
            Surface::ScriptEditor.live_argument("script-editor", "global"),
            "global"
        );
        for surface in [Surface::History, Surface::About, Surface::Onboarding] {
            assert_eq!(surface.live_argument("", r#"{"fixture":{}}"#), "");
        }
    }

    #[test]
    fn rule_editor_and_tester_open_in_settings() {
        // SET-04: one Settings window; its sheets are not windows of their own.
        assert_eq!(Surface::for_window(Window::RuleEditor), Surface::Settings);
        assert_eq!(Surface::for_window(Window::TestRules), Surface::Settings);
        assert_eq!(Surface::for_window(Window::FirstRun), Surface::Onboarding);
    }
}
