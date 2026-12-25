//! Fixtures that several test modules of this crate share.

use crate::keys::Modifiers;
use crate::matcher::{MatcherKind, UrlMatcher};
use crate::rule::{Rule, RunPosition};
use crate::target::{Availability, DesktopId, Target};
use crate::target_menu::{Badge, HandlerEntry, MenuChoice, ProfileEntry, TargetMenu};

/// Every target is available.
pub(crate) struct AllAvailable;

impl Availability for AllAvailable {
    /// Returns true for any target.
    fn is_available(&self, _: &Target) -> bool {
        true
    }
}

/// The desktop ID `name`, which must be valid.
pub(crate) fn id(name: &str) -> DesktopId {
    DesktopId::new(name).unwrap()
}

/// The app target with the desktop ID `name`.
pub(crate) fn app(name: &str) -> Target {
    Target::App(id(name))
}

/// A domain matcher for `pattern`.
pub(crate) fn domain(pattern: &str) -> UrlMatcher {
    UrlMatcher {
        kind: MatcherKind::Domain,
        pattern: pattern.to_owned(),
    }
}

/// An enabled rule `name` without an ID that sends links `matcher` takes to
/// `target`, with every option off.
pub(crate) fn matcher_rule(name: &str, matcher: UrlMatcher, target: Target) -> Rule {
    Rule {
        id: None,
        name: name.to_owned(),
        enabled: true,
        target,
        url_matchers: vec![matcher],
        source_apps: Vec::new(),
        held_keys: Modifiers::NONE,
        open_in_background: false,
        force_new_window: false,
        run: RunPosition::Before,
        transform: false,
    }
}

/// [`matcher_rule`] for the domain `pattern`.
pub(crate) fn rule(name: &str, pattern: &str, target: Target) -> Rule {
    matcher_rule(name, domain(pattern), target)
}

/// The browser `name` with the desktop ID `app`, the icon `<name>-icon` in
/// lower case and `profiles` as pairs of ID and name. `private` says whether
/// it opens private windows; it always opens new ones.
pub(crate) fn handler(
    app: &str,
    name: &str,
    private: bool,
    profiles: &[(&str, &str)],
) -> HandlerEntry {
    HandlerEntry {
        app: id(app),
        name: name.to_owned(),
        icon: Some(format!("{}-icon", name.to_lowercase())),
        browser: true,
        private,
        new_window: true,
        profiles: profiles
            .iter()
            .map(|(id, name)| ProfileEntry {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                badge: Some(Badge::Initial {
                    text: name.chars().take(1).collect(),
                    color: 0x00_66_cc,
                }),
            })
            .collect(),
    }
}

/// True when `menu` has an item for `target`.
pub(crate) fn offers(menu: &TargetMenu, target: &Target) -> bool {
    menu.sections
        .iter()
        .flat_map(|section| &section.items)
        .any(|item| item.choice == MenuChoice::Target(target.clone()))
}
