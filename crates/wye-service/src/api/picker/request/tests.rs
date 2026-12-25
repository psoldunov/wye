use wye_api::Badge as WireBadge;
use wye_api::context::Modifier as WireModifier;
use wye_core::config::ShownEntry;
use wye_core::target_menu::{Badge, HandlerEntry, ProfileEntry};
use wye_core::{DesktopId, Modifier};

use super::*;

fn id(text: &str) -> DesktopId {
    DesktopId::new(text).expect("desktop id")
}

fn handler(app: &str, name: &str, private: bool, profiles: Vec<ProfileEntry>) -> HandlerEntry {
    HandlerEntry {
        app: id(app),
        name: name.to_owned(),
        icon: Some(app.trim_end_matches(".desktop").to_owned()),
        browser: true,
        private,
        new_window: true,
        profiles,
    }
}

fn catalog() -> TargetCatalog {
    TargetCatalog {
        handlers: vec![
            handler("firefox.desktop", "Firefox", true, Vec::new()),
            handler(
                "google-chrome.desktop",
                "Google Chrome",
                true,
                vec![ProfileEntry {
                    id: "Profile 1".into(),
                    name: "Work".into(),
                    badge: Some(Badge::Initial {
                        text: "W".into(),
                        color: 0xa0_a0_a0,
                    }),
                }],
            ),
            handler("brave.desktop", "Brave", false, Vec::new()),
        ],
        apps: Vec::new(),
        custom: Vec::new(),
    }
}

fn work() -> Target {
    Target::Profile {
        app: id("google-chrome.desktop"),
        id: "Profile 1".into(),
    }
}

fn config() -> Config {
    let mut config = Config::default();
    config.browsers.shown = vec![
        ShownEntry {
            target: Target::App(id("firefox.desktop")),
            hotkey: Some("F".into()),
        },
        ShownEntry {
            target: work(),
            hotkey: None,
        },
    ];
    config
}

fn url() -> Url {
    Url::parse("https://www.github.com/psoldunov/wye?tab=readme").expect("url")
}

/// The service inputs for a picker fixture, using the supplied configuration and inventory.
fn input<'a>(
    config: &'a Config,
    catalog: &'a TargetCatalog,
    url: &'a Url,
    held: Modifiers,
    preview: bool,
) -> Input<'a> {
    Input {
        config,
        catalog,
        url,
        source: Some(SourceLabel {
            name: "Slack".into(),
            icon: Some("slack".into()),
        }),
        held,
        placement: Some(Placement {
            output: "DP-1".into(),
            x: 10,
            y: 20,
        }),
        preview,
        activation_token: Some("token-1".to_owned()),
    }
}

/// Builds the request for this configuration, held keys and preview flag.
fn request(config: &Config, held: Modifiers, preview: bool) -> PickerRequest {
    build(&input(config, &catalog(), &url(), held, preview)).0
}

#[test]
fn tiles_follow_the_shown_browsers_with_canonical_hotkeys() {
    // PICK-03, PICK-04, KEY-10: hotkeys travel as key names.
    let request = request(&config(), Modifiers::NONE, false);
    let names: Vec<_> = request
        .tiles
        .iter()
        .map(|tile| tile.name.as_str())
        .collect();
    assert_eq!(names.len(), 2);
    assert_eq!(request.tiles[0].hotkey.as_deref(), Some("f"));
    assert_eq!(
        request.tiles[0].target,
        serde_json::json!({"app": "firefox.desktop"})
    );
    assert!(request.tiles[0].capabilities.private);
    assert!(request.tiles[0].capabilities.background);
}

/// PICK-06, PKS-04: only a shown initial badge carries a contrast hint.
#[test]
fn a_profile_tile_carries_its_badge_and_contrast() {
    let mut config = config();
    let visible = request(&config, Modifiers::NONE, false);
    assert_eq!(
        visible.tiles[1].badge,
        Some(WireBadge::Initial {
            initial: "W".into(),
            color: "#a0a0a0".into(),
        })
    );
    assert_eq!(visible.tiles[1].badge_light, Some(true));

    config.picker.show_profile_badge = false;
    let hidden = request(&config, Modifiers::NONE, false);
    assert_eq!(hidden.tiles[1].badge, None);
    assert_eq!(hidden.tiles[1].badge_light, None);

    config.browsers.shown.truncate(1);
    let overflow = request(&config, Modifiers::NONE, false);
    assert!(
        overflow
            .overflow
            .iter()
            .flat_map(|group| &group.tiles)
            .any(|tile| tile.target == target(&work())
                && tile.badge.is_some()
                && tile.badge_light.is_none())
    );
}

#[test]
fn the_overflow_menu_offers_what_is_not_a_tile() {
    // PICK-08, PICK-28.
    let request = request(&config(), Modifiers::NONE, false);
    let offered: Vec<_> = request
        .overflow
        .iter()
        .flat_map(|group| group.tiles.iter())
        .map(|tile| tile.target.clone())
        .collect();
    assert!(offered.contains(&serde_json::json!({"app": "brave.desktop"})));
    assert!(!offered.contains(&serde_json::json!({"app": "firefox.desktop"})));
}

#[test]
fn keys_travel_under_their_configuration_names() {
    // KEY-22, KEY-13.
    let request = request(&config(), Modifiers::NONE, false);
    assert_eq!(
        request.keys.actions.get("open"),
        Some(&vec![
            "Return".to_owned(),
            "KP_Enter".to_owned(),
            "space".to_owned()
        ])
    );
    assert_eq!(
        request.keys.actions.get("create-rule"),
        Some(&vec!["Ctrl+r".to_owned()])
    );
    assert_eq!(
        request.keys.modifier_actions.get("new-window"),
        Some(&vec![WireModifier::Alt])
    );
    assert_eq!(request.keys.actions.len(), ACTIONS.len());
}

/// PICK-09, PKS-01 to PKS-03: the request carries the picker display settings.
#[test]
fn url_settings_held_keys_and_placement_are_carried() {
    let held = Modifiers::from_slice(&[Modifier::Shift]);
    let mut config = config();
    config.picker.icon_size = IconSize::Small;
    config.picker.show_names = false;
    config.picker.show_url = false;
    let request = request(&config, held, true);
    assert_eq!(request.url.full, url().as_str());
    assert_eq!(request.url.host, "github.com");
    assert_eq!(request.url.rest, "/psoldunov/wye?tab=readme");
    assert_eq!(
        request.source.map(|source| source.name).as_deref(),
        Some("Slack")
    );
    assert_eq!(request.held, vec![WireModifier::Shift]);
    assert_eq!(request.placement.map(|p| p.output).as_deref(), Some("DP-1"));
    assert!(request.preview, "PKS-06");
    assert_eq!(request.activation_token.as_deref(), Some("token-1"));
    assert_eq!(request.settings.icon_size, WireIconSize::Small);
    assert!(!request.settings.show_names);
    assert!(!request.settings.show_url);
}

#[test]
fn the_service_serializes_the_shared_picker_contract() {
    let mut config = config();
    config.browsers.shown[1].hotkey = Some("2".into());
    config.picker.icon_size = IconSize::Large;
    config.picker.show_url = true;
    let held = Modifiers::from_slice(&[Modifier::Shift]);
    let (serialized, _) = super::super::encode(&input(&config, &catalog(), &url(), held, false))
        .expect("service serialization");
    let actual: serde_json::Value = serde_json::from_str(&serialized).expect("picker request");
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../wye-ui/fixtures/picker/contract.json"
    ))
    .expect("shared contract");
    assert_eq!(
        actual,
        expected,
        "{}",
        serde_json::to_string_pretty(&actual).expect("JSON")
    );
}
