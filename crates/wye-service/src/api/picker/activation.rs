//! Whether the configuration can send a link to the picker, so the service
//! starts `wye-ui` ahead of time (decision 2, PICK-25).

use wye_core::{Availability, Config, Target};

/// True when any route of `config` can end on the Picker: the primary or
/// alternative browser, a web app mapping, an enabled rule, or links from
/// the browser extension forced to the picker (ADV-10).
///
/// # Remarks
///
/// A browser or rule target whose app is not among `apps` lands on the
/// picker too (12-data-model.md, "Target"); a mapping to a missing app is
/// skipped instead (APP-10).
pub(crate) fn can_end_on_picker(config: &Config, apps: &dyn Availability) -> bool {
    let is_picker = |target: &Target| *target == Target::Picker;
    let lands = |target: &Target| {
        is_picker(target) || (target.is_concrete() && !apps.is_available(target))
    };
    lands(&config.browsers.primary)
        || lands(&config.browsers.alternative)
        || config.apps.values().any(is_picker)
        || config
            .rules
            .iter()
            .any(|rule| rule.enabled && lands(&rule.target))
        || config.advanced.force_picker_from_extension
}

#[cfg(test)]
mod tests {
    use wye_core::DesktopId;

    use super::*;

    fn config(text: &str) -> Config {
        Config::parse(text, &[]).expect("valid").config
    }

    fn app(id: &str) -> Target {
        Target::App(DesktopId::new(id).expect("desktop id"))
    }

    /// Every app is installed but the one named.
    struct Without(&'static str);

    impl Availability for Without {
        /// Whether `target` is not the missing app.
        fn is_available(&self, target: &Target) -> bool {
            *target != app(self.0)
        }
    }

    /// Nothing is missing.
    const ALL: Without = Without("none.desktop");

    #[test]
    fn a_picker_anywhere_on_a_route_counts() {
        let mut plain = Config::default();
        plain.browsers.primary = app("firefox.desktop");
        plain.browsers.alternative = app("firefox.desktop");
        plain.advanced.force_picker_from_extension = false;
        assert!(!can_end_on_picker(&plain, &ALL));

        let mut primary = plain.clone();
        primary.browsers.primary = Target::Picker;
        assert!(can_end_on_picker(&primary, &ALL));

        let mut forced = plain.clone();
        forced.advanced.force_picker_from_extension = true;
        assert!(can_end_on_picker(&forced, &ALL));
    }

    /// PICK-25: a link to an uninstalled browser lands on the picker, so its
    /// host is warmed for it.
    #[test]
    fn a_missing_browser_counts() {
        let mut config = Config::default();
        config.browsers.primary = app("firefox.desktop");
        config.browsers.alternative = app("brave.desktop");
        config.advanced.force_picker_from_extension = false;
        assert!(!can_end_on_picker(&config, &ALL));
        assert!(can_end_on_picker(&config, &Without("firefox.desktop")));
        assert!(can_end_on_picker(&config, &Without("brave.desktop")));
    }

    #[test]
    fn only_enabled_rules_count() {
        let text = "[browsers]\nprimary = { app = \"firefox.desktop\" }\n\
                    alternative = { app = \"firefox.desktop\" }\n\
                    [advanced]\nforce-picker-from-extension = false\n\
                    [[rules]]\nname = \"r\"\nenabled = false\ntarget = { picker = true }\n";
        let mut config = config(text);
        assert!(!can_end_on_picker(&config, &ALL), "{config:?}");
        if let Some(rule) = config.rules.first_mut() {
            rule.enabled = true;
        }
        assert!(can_end_on_picker(&config, &ALL));
    }
}
