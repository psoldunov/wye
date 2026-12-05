use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use super::*;
use crate::test_support::Fixture;

const MIMEAPPS_FILE: &str = "home/.config/mimeapps.list";

/// A desktop ID.
fn id(value: &str) -> DesktopId {
    DesktopId::new(value).expect("valid ID")
}

/// Wye's desktop ID.
fn wye() -> DesktopId {
    id(WYE_DESKTOP_ID)
}

/// A fixture with Wye, `firefox`, `chromium` and `kate` installed, whose
/// user `mimeapps.list` holds `mimeapps`.
fn desktop(mimeapps: &str) -> Fixture {
    let fx = Fixture::new();
    for app in ["dev.soldunov.wye", "firefox", "chromium", "kate"] {
        fx.system_entry(
            &format!("{app}.desktop"),
            &format!("[Desktop Entry]\nType=Application\nName={app}\nExec=/opt/{app}/{app} %u\n"),
        );
    }
    fx.write(MIMEAPPS_FILE, mimeapps);
    fx
}

/// The fixture's state file.
fn state_path(fx: &Fixture) -> PathBuf {
    fx.path("state/wye/state.toml")
}

/// The user's `mimeapps.list`.
fn mimeapps(fx: &Fixture) -> String {
    fs::read_to_string(fx.path(MIMEAPPS_FILE)).expect("mimeapps.list")
}

const LISTS: &str = "[Default Applications]\n\
    x-scheme-handler/http=firefox.desktop;chromium.desktop;\n\
    x-scheme-handler/https=firefox.desktop;chromium.desktop;\n\
    text/html=kate.desktop\n";

#[test]
fn def_05_a_round_trip_keeps_the_users_handler_lists() {
    let fx = desktop(LISTS);
    make_default(&fx.xdg, &state_path(&fx), true).expect("made");
    assert!(
        mimeapps(&fx).contains(
            "x-scheme-handler/https=dev.soldunov.wye.desktop;firefox.desktop;chromium.desktop;"
        ),
        "{}",
        mimeapps(&fx)
    );
    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    let text = mimeapps(&fx);
    assert!(
        text.contains("x-scheme-handler/https=firefox.desktop;chromium.desktop;"),
        "{text}"
    );
    assert!(
        text.contains("x-scheme-handler/http=firefox.desktop;chromium.desktop;"),
        "{text}"
    );
    assert!(text.contains("text/html=kate.desktop"), "{text}");
    assert!(!text.contains("wye"), "{text}");
}

#[test]
fn def_05_only_the_link_types_wye_still_holds_are_given_back() {
    let fx = desktop(
        "[Default Applications]\n\
         x-scheme-handler/http=chromium.desktop\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop\n",
    );
    State::update(&state_path(&fx), |state| State {
        previous_default_browser: Some(id("firefox")),
        ..state
    })
    .expect("state");
    let partial = registration(&fx.xdg, &wye());
    assert!(!partial.is_default, "DEF-03: http goes elsewhere");
    assert_eq!(partial.current, Some(id("chromium")));
    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert_eq!(
        mimeapps(&fx),
        "[Default Applications]\n\
         x-scheme-handler/http=chromium.desktop\n\
         x-scheme-handler/https=firefox.desktop\n"
    );
}

#[test]
fn def_05_a_system_wide_wye_default_is_overridden_for_the_user() {
    let fx = desktop("");
    fx.write(
        "etc/xdg/mimeapps.list",
        "[Default Applications]\n\
         x-scheme-handler/http=dev.soldunov.wye.desktop\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop\n",
    );
    State::update(&state_path(&fx), |state| State {
        previous_default_browser: Some(id("firefox")),
        ..state
    })
    .expect("state");
    let released = stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert_eq!(
        released,
        Released::Restored {
            browser: Some(id("firefox"))
        }
    );
}

#[test]
fn def_05_nothing_changes_when_the_record_cannot_be_saved() {
    let fx = desktop(LISTS);
    let elsewhere = fx.write("managed/state.toml", "");
    fs::create_dir_all(state_path(&fx).parent().expect("parent")).expect("dir");
    symlink(&elsewhere, state_path(&fx)).expect("link");
    let refused = make_default(&fx.xdg, &state_path(&fx), false);
    assert!(matches!(refused, Err(ChangeError::State(_))), "{refused:?}");
    assert_eq!(mimeapps(&fx), LISTS);
}

#[test]
fn def_02_plasma_is_set_and_given_back() {
    let mut fx = desktop(LISTS);
    fx.xdg.current_desktops = vec!["KDE".into()];
    let kde = "[General]\nBrowserApplication=firefox.desktop\n";
    let file = fx.write("home/.config/kdeglobals", kde);
    make_default(&fx.xdg, &state_path(&fx), false).expect("made");
    assert!(registration(&fx.xdg, &wye()).is_default);
    let state = State::load(&state_path(&fx)).expect("state");
    assert_eq!(
        state.previous_kdeglobals_browser.as_deref(),
        Some("firefox.desktop")
    );
    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert_eq!(fs::read_to_string(file).expect("kdeglobals"), kde);
}

/// A KDE desktop like [`desktop`] whose `kdeglobals` is a link to a file
/// holding `kde`, as a tool that manages it leaves it.
fn managed_plasma(mimeapps: &str, kde: &str) -> Fixture {
    let mut fx = desktop(mimeapps);
    fx.xdg.current_desktops = vec!["KDE".into()];
    let managed = fx.write("managed/kdeglobals", kde);
    symlink(managed, fx.path("home/.config/kdeglobals")).expect("link");
    fx
}

#[test]
fn def_02_a_managed_kdeglobals_naming_another_browser_changes_nothing() {
    let fx = managed_plasma(LISTS, "[General]\nBrowserApplication=firefox.desktop\n");
    let refused = make_default(&fx.xdg, &state_path(&fx), false);
    assert!(
        matches!(refused, Err(ChangeError::Plasma(_))),
        "{refused:?}"
    );
    assert_eq!(mimeapps(&fx), LISTS);
    assert_eq!(
        State::load(&state_path(&fx)).expect("state"),
        State::default()
    );
}

#[test]
fn def_05_a_plasma_setting_that_cannot_be_restored_changes_nothing() {
    let fx = managed_plasma(
        LISTS,
        "[General]\nBrowserApplication=dev.soldunov.wye.desktop\n",
    );
    let refused = stop_being_default(&fx.xdg, &state_path(&fx));
    assert!(
        matches!(refused, Err(ChangeError::Plasma(_))),
        "{refused:?}"
    );
    assert_eq!(mimeapps(&fx), LISTS);
}

#[test]
fn def_05_plasmas_setting_is_restored_when_only_it_names_wye() {
    let mut fx = desktop(LISTS);
    fx.xdg.current_desktops = vec!["KDE".into()];
    let file = fx.write(
        "home/.config/kdeglobals",
        "[General]\nBrowserApplication=dev.soldunov.wye.desktop\n",
    );
    State::update(&state_path(&fx), |state| State {
        previous_kdeglobals_browser: Some("chromium.desktop".into()),
        ..state
    })
    .expect("state");
    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    let kde = fs::read_to_string(file).expect("kdeglobals");
    assert!(kde.contains("BrowserApplication=chromium.desktop"), "{kde}");
    assert_eq!(mimeapps(&fx), LISTS);
}

#[test]
fn def_03_plasmas_command_setting_takes_over() {
    let mut fx = desktop(
        "[Default Applications]\n\
         x-scheme-handler/http=dev.soldunov.wye.desktop\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop\n",
    );
    fx.xdg.current_desktops = vec!["KDE".into()];
    fx.write(
        "home/.config/kdeglobals",
        "[General]\nBrowserApplication[$e]=!/usr/bin/firefox --private-window\n",
    );
    let found = registration(&fx.xdg, &wye());
    assert!(!found.is_default);
    assert_eq!(found.current, Some(id("firefox")));
}

#[test]
fn def_03_plasmas_own_setting_can_take_over() {
    let mut fx = desktop(
        "[Default Applications]\n\
         x-scheme-handler/http=dev.soldunov.wye.desktop\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop\n",
    );
    fx.write(
        "home/.config/kdeglobals",
        "[General]\nBrowserApplication=org.kde.falkon.desktop\n",
    );
    assert!(
        registration(&fx.xdg, &wye()).is_default,
        "kdeglobals only counts on KDE"
    );
    fx.xdg.current_desktops = vec!["KDE".into()];
    let found = registration(&fx.xdg, &wye());
    assert!(!found.is_default);
    assert_eq!(found.current, Some(id("org.kde.falkon")));
}
