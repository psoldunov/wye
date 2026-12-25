use super::*;
use crate::config::{Config, ShownEntry};
use crate::target::{Availability, CustomApp};
use crate::test_support::{app, handler, id, offers};

fn catalog() -> TargetCatalog {
    TargetCatalog {
        handlers: vec![
            handler(
                "google-chrome.desktop",
                "Google Chrome",
                true,
                &[("Default", "Personal"), ("Profile 1", "Work")],
            ),
            handler("firefox.desktop", "Firefox", true, &[]),
            HandlerEntry {
                browser: false,
                ..handler("foot.desktop", "foot", false, &[])
            },
            handler("app.zen_browser.zen.desktop", "zen", false, &[]),
        ],
        apps: vec![AppEntry {
            app: id("spotify.desktop"),
            name: "Spotify".into(),
            icon: Some("spotify".into()),
        }],
        custom: vec![CustomEntry {
            app: CustomApp::Executable("/opt/tool/bin/tool".into()),
            name: "Bravo Tool".into(),
            icon: None,
        }],
    }
}

fn labels(section: &MenuSection) -> Vec<&str> {
    section.items.iter().map(|i| i.label.as_str()).collect()
}

// TGT-02 d to g, PICK-08
#[test]
fn the_menu_has_every_section_in_order() {
    let menu = TargetMenu::build(&catalog(), &[]);
    let headers: Vec<_> = menu.sections.iter().map(|s| s.header.as_deref()).collect();
    assert_eq!(
        headers,
        [
            None,
            Some("Private Browsing"),
            Some("Profiles: Google Chrome"),
            None
        ]
    );
    assert_eq!(labels(&menu.sections[3]), ["Other…"]);
}

// TGT-02 d, TGT-05, TGT-06
#[test]
fn apps_are_alphabetical_and_include_non_browsers_and_added_apps() {
    let menu = TargetMenu::build(&catalog(), &[]);
    let apps = &menu.sections[0];
    assert_eq!(
        labels(apps),
        ["Bravo Tool", "Firefox", "foot", "Google Chrome", "zen"]
    );
    assert_eq!(
        apps.items[0].choice,
        MenuChoice::Target(Target::Custom(CustomApp::Executable(
            "/opt/tool/bin/tool".into()
        )))
    );
}

// TGT-02 e
#[test]
fn private_items_name_their_browser() {
    let menu = TargetMenu::build(&catalog(), &[]);
    let private = &menu.sections[1];
    assert_eq!(
        labels(private),
        ["Firefox (Private)", "Google Chrome (Private)"]
    );
    assert_eq!(private.items[0].icon.as_deref(), Some("firefox-icon"));
}

// TGT-02 f, TRAY-12
#[test]
fn profile_sections_show_only_the_profile_name() {
    let menu = TargetMenu::build(&catalog(), &[]);
    let profiles = &menu.sections[2];
    assert_eq!(labels(profiles), ["Personal", "Work"]);
    assert_eq!(
        profiles.items[1].icon.as_deref(),
        Some("google chrome-icon")
    );
    assert!(profiles.items[1].badge.is_some());
}

#[test]
fn excluded_targets_are_left_out_and_empty_sections_vanish() {
    let exclude = [
        app("firefox.desktop"),
        Target::Private(id("firefox.desktop")),
        Target::Private(id("google-chrome.desktop")),
    ];
    let menu = TargetMenu::build(&catalog(), &exclude);
    assert!(!offers(&menu, &app("firefox.desktop")));
    assert!(
        menu.sections
            .iter()
            .all(|s| s.header.as_deref() != Some(PRIVATE_HEADER))
    );
    assert!(offers(&menu, &app("google-chrome.desktop")));
}

#[test]
fn an_empty_catalogue_still_offers_other() {
    let menu = TargetMenu::build(&TargetCatalog::default(), &[]);
    assert_eq!(menu.sections.len(), 1);
    assert_eq!(menu.sections[0].items[0].choice, MenuChoice::Other);
}

// SHOWN-02, TRAY-12
#[test]
fn describe_gives_short_and_long_names() {
    let catalog = catalog();
    let work = Target::Profile {
        app: id("google-chrome.desktop"),
        id: "Profile 1".into(),
    };
    let info = catalog.describe(&work).unwrap();
    assert_eq!(info.name, "Work");
    assert_eq!(info.long_name, "Work (Google Chrome)");
    assert_eq!(info.icon.as_deref(), Some("google chrome-icon"));
    assert!(info.caps.new_window);

    let private = catalog
        .describe(&Target::Private(id("firefox.desktop")))
        .unwrap();
    assert_eq!(private.name, "Firefox (Private)");
    assert!(private.caps.private);

    assert!(catalog.describe(&Target::Picker).is_none());
    assert!(catalog.describe(&Target::Default).is_none());
    assert!(catalog.describe(&app("nope.desktop")).is_none());
    // Zen has no private-window support, so no private target exists.
    assert!(
        catalog
            .describe(&Target::Private(id("app.zen_browser.zen.desktop")))
            .is_none()
    );
    assert!(
        catalog
            .describe(&Target::Profile {
                app: id("google-chrome.desktop"),
                id: "Profile 9".into()
            })
            .is_none()
    );
}

#[test]
fn the_catalogue_answers_availability() {
    let catalog = catalog();
    assert!(catalog.is_available(&app("firefox.desktop")));
    assert!(catalog.is_available(&app("spotify.desktop")));
    assert!(!catalog.is_available(&app("nope.desktop")));
}

#[test]
fn all_lists_apps_then_private_then_profiles() {
    let names: Vec<_> = catalog().all().into_iter().map(|i| i.name).collect();
    assert_eq!(
        names,
        [
            "Bravo Tool",
            "Firefox",
            "foot",
            "Google Chrome",
            "zen",
            "Firefox (Private)",
            "Google Chrome (Private)",
            "Personal",
            "Work"
        ]
    );
}

// PICK-03, TRAY-11: the shown list, in the user's order.
#[test]
fn shown_targets_keep_the_users_order_and_hotkeys() {
    let mut config = Config::default();
    config.browsers.shown = vec![
        ShownEntry {
            target: app("firefox.desktop"),
            hotkey: Some("f".into()),
        },
        ShownEntry {
            target: app("removed.desktop"),
            hotkey: Some("r".into()),
        },
        ShownEntry {
            target: Target::Profile {
                app: id("google-chrome.desktop"),
                id: "Profile 1".into(),
            },
            hotkey: None,
        },
    ];
    let shown = shown_targets(&config, &catalog());
    let names: Vec<_> = shown.iter().map(|s| s.info.name.as_str()).collect();
    assert_eq!(names, ["Firefox", "Work"], "the removed app is skipped");
    assert_eq!(shown[0].hotkey.as_deref(), Some("f"));
    assert_eq!(shown[1].hotkey, None);
}

#[test]
fn with_nothing_shown_the_installed_browsers_are() {
    let shown = shown_targets(&Config::default(), &catalog());
    let names: Vec<_> = shown.iter().map(|s| s.info.name.as_str()).collect();
    assert_eq!(names, ["Firefox", "Google Chrome", "zen"]);
    assert!(shown.iter().all(|s| s.hotkey.is_none()));
}

#[test]
fn shown_entries_that_are_all_gone_do_not_fall_back() {
    let mut config = Config::default();
    config.browsers.shown = vec![ShownEntry {
        target: app("removed.desktop"),
        hotkey: None,
    }];
    assert_eq!(shown_targets(&config, &catalog()), [] as [ShownTarget; 0]);
}
