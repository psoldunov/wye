use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use super::*;
use crate::default_browser::default_for;
use crate::test_support::Fixture;

const MIMEAPPS_FILE: &str = "home/.config/mimeapps.list";
/// Wye's desktop ID without its suffix.
const WYE: &str = "dev.soldunov.wye";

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

/// Stops being the default on a desktop with [`LISTS`], where `file` holds
/// `text` and the state file holds `record`; returns the fixture and what
/// `file` holds afterwards.
fn released_with_record(file: &str, text: &str, record: &State) -> (Fixture, String) {
    let fx = desktop(LISTS);
    let path = fx.write(file, text);
    record.save(&state_path(&fx)).expect("state");
    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    let after = fs::read_to_string(path).expect("read back");
    (fx, after)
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
    for assignment in [
        "[General]\nBrowserApplication=firefox.desktop\n",
        "[General]\nBrowserApplication[$i]=firefox.desktop\n",
        "[General][$i]\nBrowserApplication=firefox.desktop\n",
    ] {
        let fx = managed_plasma(LISTS, assignment);
        let refused = make_default(&fx.xdg, &state_path(&fx), false);
        assert!(
            matches!(refused, Err(ChangeError::Plasma(_))),
            "{refused:?}"
        );
        assert_eq!(mimeapps(&fx), LISTS);
        assert!(!state_path(&fx).exists());
    }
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
    fx.system_entry(
        "org.kde.falkon.desktop",
        "[Desktop Entry]\nType=Application\nName=Falkon\nExec=falkon %u\n",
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

/// A system-wide `mimeapps.list` naming `app` for `scheme`, one pair a line.
fn system_lists(fx: &Fixture, file: &str, lines: &[(&str, &str)]) {
    let lines: Vec<String> = lines
        .iter()
        .map(|(scheme, app)| format!("x-scheme-handler/{scheme}={app}.desktop\n"))
        .collect();
    let lines = lines.concat();
    fx.write(file, &format!("[Default Applications]\n{lines}"));
}

/// DEF-05: hand-back can recover a listed browser without an undo record.
#[test]
fn def_05_without_a_record_a_listed_browser_overrides_a_system_wide_wye() {
    let fx = desktop("");
    system_lists(
        &fx,
        "etc/xdg/mimeapps.list",
        &[("http", WYE), ("https", WYE)],
    );
    system_lists(
        &fx,
        "sys/applications/mimeapps.list",
        &[("http", "firefox"), ("https", "firefox")],
    );
    let released = stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert_eq!(
        released,
        Released::Restored {
            browser: Some(id("firefox"))
        }
    );
    let found = registration(&fx.xdg, &wye());
    assert_eq!(found.http, Some(id("firefox")));
    assert_eq!(found.https, Some(id("firefox")));
}

#[test]
fn def_05_defaults_inherited_from_the_system_come_back_as_they_were() {
    let fx = desktop("");
    system_lists(
        &fx,
        "sys/applications/mimeapps.list",
        &[("http", "firefox"), ("https", "chromium")],
    );
    make_default(&fx.xdg, &state_path(&fx), false).expect("made");
    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert!(
        !mimeapps(&fx).contains("x-scheme-handler"),
        "{}",
        mimeapps(&fx)
    );
    assert_eq!(default_for(&fx.xdg, HTTP), Some(id("firefox")));
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("chromium")));
}

/// DEF-05: dropping a desktop's list that named only Wye uncovers the
/// user's own list, which stays as it was.
#[test]
fn def_05_a_desktop_file_naming_only_wye_uncovers_the_users_choice() {
    let record = State {
        previous_default_browser: Some(id("chromium")),
        ..State::default()
    };
    let (fx, gnome) = released_with_record(
        "home/.config/gnome-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=dev.soldunov.wye.desktop\n",
        &record,
    );
    assert_eq!(gnome, "[Default Applications]\n");
    assert_eq!(mimeapps(&fx), LISTS);
}

/// Wye 1.1.2 and older wrote Wye over the user's list.
#[test]
fn def_05_the_record_replaces_a_list_an_older_wye_overwrote() {
    let fx = desktop(
        "[Default Applications]\n\
         x-scheme-handler/http=dev.soldunov.wye.desktop\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop\n",
    );
    system_lists(
        &fx,
        "sys/applications/mimeapps.list",
        &[("http", "chromium"), ("https", "chromium")],
    );
    State::update(&state_path(&fx), |state| State {
        previous_default_browser: Some(id("firefox")),
        ..state
    })
    .expect("state");
    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert_eq!(default_for(&fx.xdg, HTTP), Some(id("firefox")));
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("firefox")));
}

#[test]
fn def_07_unset_takes_html_back_after_the_web_links_went_elsewhere() {
    let fx = desktop(
        "[Default Applications]\n\
         x-scheme-handler/http=firefox.desktop\n\
         x-scheme-handler/https=firefox.desktop\n\
         text/html=dev.soldunov.wye.desktop\n\n\
         [Added Associations]\n\
         application/xhtml+xml=dev.soldunov.wye.desktop;\n",
    );
    let released = stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert_eq!(
        released,
        Released::Restored {
            browser: Some(id("firefox"))
        }
    );
    assert!(!mimeapps(&fx).contains("wye"), "{}", mimeapps(&fx));
    assert_eq!(
        stop_being_default(&fx.xdg, &state_path(&fx)).expect("again"),
        Released::NotDefault {
            current: Some(id("firefox"))
        }
    );
}

#[test]
fn def_07_the_html_switch_leaves_web_links_alone() {
    let fx = desktop(
        "[Default Applications]\n\
         x-scheme-handler/http=chromium.desktop\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop\n",
    );
    assert!(follow_html(&fx.xdg, &state_path(&fx), true).expect("on"));
    let text = mimeapps(&fx);
    assert!(
        text.contains("x-scheme-handler/http=chromium.desktop\n"),
        "{text}"
    );
    assert!(
        text.contains("text/html=dev.soldunov.wye.desktop"),
        "{text}"
    );
    assert!(follow_html(&fx.xdg, &state_path(&fx), false).expect("off"));
    assert!(!mimeapps(&fx).contains("text/html"), "{}", mimeapps(&fx));

    let other = desktop(LISTS);
    assert!(!follow_html(&other.xdg, &state_path(&other), true).expect("not ours"));
    assert_eq!(mimeapps(&other), LISTS);
}

#[test]
fn def_05_a_removed_app_ahead_of_wye_does_not_hide_the_takeover() {
    let fx = desktop(
        "[Default Applications]\n\
         x-scheme-handler/http=removed.desktop;dev.soldunov.wye.desktop;firefox.desktop;\n\
         x-scheme-handler/https=removed.desktop;dev.soldunov.wye.desktop;firefox.desktop;\n",
    );
    assert!(registration(&fx.xdg, &wye()).is_default);
    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert!(
        mimeapps(&fx).contains("x-scheme-handler/https=removed.desktop;firefox.desktop;"),
        "{}",
        mimeapps(&fx)
    );
}

/// A `kdeglobals` naming Wye.
const KDE_WYE: &str = "[General]\nBrowserApplication=dev.soldunov.wye.desktop\n";

const ALL_WYE: &str = "[Default Applications]\n\
    x-scheme-handler/http=dev.soldunov.wye.desktop;firefox.desktop;\n\
    x-scheme-handler/https=dev.soldunov.wye.desktop;firefox.desktop;\n";

#[test]
fn def_05_a_managed_plasma_wye_fails_unset_on_plasma_before_any_write() {
    let fx = managed_plasma(ALL_WYE, KDE_WYE);
    let refused = stop_being_default(&fx.xdg, &state_path(&fx));
    assert!(
        matches!(refused, Err(ChangeError::Plasma(_))),
        "{refused:?}"
    );
    assert_eq!(mimeapps(&fx), ALL_WYE);
}

#[test]
fn def_05_elsewhere_a_locked_plasma_setting_keeps_its_record() {
    let mut fx = managed_plasma(ALL_WYE, KDE_WYE);
    fx.xdg.current_desktops = vec!["GNOME".into()];
    State::update(&state_path(&fx), |state| State {
        previous_kdeglobals_browser: Some("firefox.desktop".into()),
        ..state
    })
    .expect("state");
    let refused = stop_being_default(&fx.xdg, &state_path(&fx));
    assert!(
        matches!(refused, Err(ChangeError::Plasma(_))),
        "{refused:?}"
    );
    assert_eq!(mimeapps(&fx), ALL_WYE);
    let state = State::load(&state_path(&fx)).expect("state");
    assert_eq!(
        state.previous_kdeglobals_browser.as_deref(),
        Some("firefox.desktop")
    );
}

/// DEF-05: Plasma's browser is restored even outside a Plasma session.
#[test]
fn def_05_plasma_is_restored_from_another_desktop() {
    let record = State {
        previous_kdeglobals_browser: Some("firefox.desktop".into()),
        ..State::default()
    };
    let (_fx, kdeglobals) = released_with_record(
        "home/.config/kdeglobals",
        "[General]\nBrowserApplication=dev.soldunov.wye.desktop\n",
        &record,
    );
    assert_eq!(
        kdeglobals,
        "[General]\nBrowserApplication=firefox.desktop\n"
    );
}

#[test]
fn onb_11_a_failed_make_default_keeps_the_kept_browser() {
    let fx = desktop(LISTS);
    State::update(&state_path(&fx), |state| State {
        kept_default: Some(id("firefox")),
        ..state
    })
    .expect("state");
    fs::create_dir_all(fx.path("home/.config/gnome-mimeapps.list")).expect("unreadable");
    let refused = make_default(&fx.xdg, &state_path(&fx), false);
    assert!(matches!(refused, Err(ChangeError::Files(_))), "{refused:?}");
    let state = State::load(&state_path(&fx)).expect("state");
    assert_eq!(state.kept_default, Some(id("firefox")));
}

#[test]
fn def_05_unset_cleans_up_an_inactive_desktops_registrations() {
    let general = format!("{LISTS}\n[Added Associations]\nimage/png=kate.desktop;\n");
    for general_changed in [false, true] {
        let mut fx = desktop(&general);
        fx.xdg.current_desktops = vec!["KDE".into()];
        let kde = fx.write("home/.config/kde-mimeapps.list", LISTS);
        make_default(&fx.xdg, &state_path(&fx), true).expect("made");
        assert!(fs::read_to_string(&kde).unwrap().contains(WYE));
        if general_changed {
            fx.write(MIMEAPPS_FILE, &general);
        }

        fx.xdg.current_desktops = vec!["GNOME".into()];
        stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
        assert_eq!(fs::read_to_string(kde).unwrap(), LISTS);
        assert_eq!(mimeapps(&fx), general);
    }
}

#[test]
fn def_06_unset_keeps_the_forwarder_behind_the_real_browser() {
    let fx = desktop(
        "[Default Applications]\nx-scheme-handler/https=dev.soldunov.wye.desktop;forwarder.desktop;firefox.desktop;\n",
    );
    fx.system_entry(
        "forwarder.desktop",
        "[Desktop Entry]\nType=Application\nName=Forwarder\nExec=xdg-open %u\n",
    );
    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("firefox")));
    assert!(mimeapps(&fx).contains("firefox.desktop;forwarder.desktop;"));
}

#[test]
fn def_05_unset_respects_a_new_inherited_default() {
    let fx = desktop("");
    let system = "sys/applications/mimeapps.list";
    system_lists(&fx, system, &[("http", "firefox"), ("https", "chromium")]);
    make_default(&fx.xdg, &state_path(&fx), false).expect("made");
    make_default(&fx.xdg, &state_path(&fx), false).expect("made again");
    system_lists(&fx, system, &[("http", "firefox"), ("https", "kate")]);

    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert_eq!(default_for(&fx.xdg, HTTP), Some(id("firefox")));
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("kate")));
    assert!(!mimeapps(&fx).contains("x-scheme-handler"));
}

/// DEF-05: a managed MIME file is detected before other state changes.
#[test]
fn def_05_a_managed_mime_file_is_refused_before_plasma_or_state_changes() {
    let mut fx = desktop(LISTS);
    fx.xdg.current_desktops = vec!["KDE".into()];
    let kde = "[General]\nBrowserApplication[$e]=!/usr/bin/firefox\nColorScheme=Breeze\n";
    let kde_path = fx.write("home/.config/kdeglobals", kde);
    let managed = fx.write("managed/mimeapps.list", LISTS);
    fs::remove_file(fx.path(MIMEAPPS_FILE)).unwrap();
    symlink(managed, fx.path(MIMEAPPS_FILE)).unwrap();
    let before = State {
        kept_default: Some(id("firefox")),
        ..State::default()
    };
    before.save(&state_path(&fx)).unwrap();

    let result = make_default(&fx.xdg, &state_path(&fx), false);
    assert!(matches!(
        result,
        Err(ChangeError::Files(DefaultBrowserError::Managed { .. }))
    ));
    assert_eq!(fs::read_to_string(kde_path).unwrap(), kde);
    assert_eq!(State::load(&state_path(&fx)).unwrap(), before);
    assert_eq!(mimeapps(&fx), LISTS);
}

#[test]
fn def_05_unset_recovers_a_legacy_list_on_an_inactive_desktop() {
    let fx = desktop("");
    let kde = fx.write(
        "home/.config/kde-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=dev.soldunov.wye.desktop\n",
    );
    system_lists(&fx, "etc/xdg/kde-mimeapps.list", &[("https", "chromium")]);
    State {
        previous_default_browser: Some(id("firefox")),
        ..State::default()
    }
    .save(&state_path(&fx))
    .unwrap();

    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");
    assert_eq!(
        fs::read_to_string(kde).unwrap(),
        "[Default Applications]\nx-scheme-handler/https=firefox.desktop\n"
    );
    assert!(!mimeapps(&fx).contains("x-scheme-handler"));
}

#[test]
fn def_05_unset_cleans_the_legacy_list_of_an_inactive_desktop() {
    let mut fx = desktop("");
    fx.xdg.current_desktops = vec!["GNOME".into()];
    system_lists(
        &fx,
        "sys/applications/mimeapps.list",
        &[("http", "firefox"), ("https", "firefox")],
    );
    let kde = fx.xdg.data_home.join("applications/kde-mimeapps.list");
    fs::create_dir_all(kde.parent().unwrap()).unwrap();
    fs::write(
        &kde,
        format!("{ALL_WYE}application/xhtml+xml=dev.soldunov.wye.desktop\n"),
    )
    .unwrap();

    stop_being_default(&fx.xdg, &state_path(&fx)).expect("released");

    assert!(!fs::read_to_string(kde).unwrap().contains(WYE));
}

#[test]
fn def_07_html_opt_out_releases_inactive_lists_and_exposes_inherited_handlers() {
    let mut fx = desktop("");
    fx.xdg.current_desktops = vec!["KDE".into()];
    system_lists(
        &fx,
        "sys/applications/mimeapps.list",
        &[("http", "firefox"), ("https", "firefox")],
    );
    fx.write("sys/applications/kde-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=firefox.desktop\ntext/html=chromium.desktop\napplication/xhtml+xml=chromium.desktop\n");
    let kde = fx.write("home/.config/kde-mimeapps.list",
        "[Default Applications]\ntext/html=removed.desktop\napplication/xhtml+xml=removed.desktop\n");
    make_default(&fx.xdg, &state_path(&fx), true).unwrap();
    let plasma = fx.xdg.clone();
    fx.xdg.current_desktops = vec!["GNOME".into()];

    assert!(follow_html(&fx.xdg, &state_path(&fx), false).unwrap());

    for mime in HTML_TYPES {
        assert_eq!(default_for(&plasma, mime), Some(id("chromium")));
    }
    assert_eq!(default_for(&plasma, HTTPS), Some(wye()));
    assert!(!fs::read_to_string(kde).unwrap().contains(WYE));
}

#[test]
fn def_05_round_trip_preserves_escaped_mime_handlers() {
    let fx = desktop(
        r"[Default Applications]
x-scheme-handler/http=firefox.desktop;browser\;work.desktop;
x-scheme-handler/https=firefox.desktop;browser\;work.desktop;
[Added Associations]
text/html=browser\;work.desktop;
",
    );
    make_default(&fx.xdg, &state_path(&fx), true).unwrap();
    assert!(mimeapps(&fx).contains(r"text/html=dev.soldunov.wye.desktop;browser\;work.desktop;"));
    stop_being_default(&fx.xdg, &state_path(&fx)).unwrap();
    assert!(
        mimeapps(&fx).contains(r"x-scheme-handler/https=firefox.desktop;browser\;work.desktop;")
    );
    assert!(mimeapps(&fx).contains(r"text/html=browser\;work.desktop;"));
}

#[test]
fn def_07_settings_are_read_under_the_registration_lock() {
    let fx = desktop(LISTS);
    let path = state_path(&fx);
    make_default_with(&fx.xdg, &path, || {
        let file = fs::File::open(path.with_extension("toml.lock")).unwrap();
        assert!(matches!(
            file.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        Ok::<_, ChangeError>(true)
    })
    .unwrap();
    assert_eq!(default_for(&fx.xdg, "text/html"), Some(wye()));
}

#[test]
fn def_07_html_fallback_does_not_shadow_another_desktops_inherited_choice() {
    let fx = desktop(ALL_WYE);
    let all =
        format!("{ALL_WYE}text/html={WYE_DESKTOP_ID}\napplication/xhtml+xml={WYE_DESKTOP_ID}\n");
    fx.write(MIMEAPPS_FILE, &all);
    fx.write("sys/applications/kde-mimeapps.list",
        "[Default Applications]\ntext/html=chromium.desktop\napplication/xhtml+xml=chromium.desktop\n");
    State::update(&state_path(&fx), |state| State {
        previous_default_browser: Some(id("firefox")),
        ..state
    })
    .unwrap();

    assert!(follow_html(&fx.xdg, &state_path(&fx), false).unwrap());

    let plasma = XdgDirs {
        current_desktops: vec!["KDE".into()],
        ..fx.xdg.clone()
    };
    for mime in HTML_TYPES {
        assert_eq!(default_for(&plasma, mime), Some(id("chromium")));
    }
}

/// DEF-05: hand-back exposes the latest inherited Plasma value.
#[test]
fn def_05_unset_exposes_the_current_plasma_system_value() {
    let mut fx = desktop(LISTS);
    fx.xdg.current_desktops = vec!["KDE".into()];
    let system = "etc/xdg/kdeglobals";
    fx.write(system, "[General]\nBrowserApplication=firefox.desktop\n");
    make_default(&fx.xdg, &state_path(&fx), false).unwrap();
    assert_eq!(
        State::load(&state_path(&fx))
            .unwrap()
            .previous_kdeglobals_browser,
        None
    );
    fx.write(system, "[General]\nBrowserApplication=chromium.desktop\n");
    stop_being_default(&fx.xdg, &state_path(&fx)).unwrap();

    assert_eq!(
        registration(&fx.xdg, &wye()).plasma,
        Some(PlasmaBrowser::App(id("chromium")))
    );
}

/// DEF-02: a MIME conflict after staging reverses Plasma and state changes.
#[test]
fn def_02_a_late_mime_conflict_rolls_back_plasma_and_state() {
    use std::time::{Duration, Instant};

    let mut fx = desktop(LISTS);
    fx.xdg.current_desktops = vec!["KDE".into()];
    let kde = "[General]\nBrowserApplication[$e]=!/usr/bin/firefox\nColorScheme=Breeze\n";
    let kde_path = fx.write("home/.config/kdeglobals", kde);
    let lock_path = fx.write("home/.config/kdeglobals.lock", "other writer");
    let writer = fs::File::open(&lock_path).unwrap();
    writer.lock().unwrap();
    let path = state_path(&fx);
    let before = State {
        kept_default: Some(id("firefox")),
        ..State::default()
    };
    before.save(&path).unwrap();

    let next = format!("{LISTS}\n[Added Associations]\nimage/png=kate.desktop;\n");
    let result = std::thread::scope(|scope| {
        let setting = scope.spawn(|| make_default(&fx.xdg, &path, false));
        let deadline = Instant::now() + Duration::from_secs(3);
        while State::load(&path)
            .unwrap()
            .previous_kdeglobals_browser
            .is_none()
        {
            assert!(Instant::now() < deadline, "Set did not record its plan");
            std::thread::sleep(Duration::from_millis(5));
        }
        fx.write(MIMEAPPS_FILE, &next);
        fs::remove_file(lock_path).unwrap();
        drop(writer);
        setting.join().unwrap()
    });

    assert!(matches!(result, Err(ChangeError::Files(_))), "{result:?}");
    assert_eq!(fs::read_to_string(kde_path).unwrap(), kde);
    assert_eq!(State::load(&path).unwrap(), before);
    assert_eq!(mimeapps(&fx), next);
}

/// DEF-05: a late Plasma failure reverses the MIME edit.
#[test]
fn def_05_unset_rolls_mime_back_when_the_final_plasma_change_fails() {
    use std::time::{Duration, Instant};

    let fx = desktop(ALL_WYE);
    let kde = fx.write("home/.config/kdeglobals", KDE_WYE);
    let writer = fx.write("home/.config/kdeglobals.lock", "other writer");
    let file = fs::File::open(&writer).unwrap();
    file.lock().unwrap();
    let path = state_path(&fx);
    let before = State {
        previous_kdeglobals_browser: Some("firefox.desktop".into()),
        ..State::default()
    };
    before.save(&path).unwrap();

    let result = std::thread::scope(|scope| {
        let unsetting = scope.spawn(|| stop_being_default(&fx.xdg, &path));
        let deadline = Instant::now() + Duration::from_secs(3);
        while mimeapps(&fx) == ALL_WYE {
            assert!(
                Instant::now() < deadline,
                "MIME did not commit before Plasma"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        unsetting.join().unwrap()
    });

    assert!(matches!(result, Err(ChangeError::Plasma(_))), "{result:?}");
    assert_eq!(fs::read_to_string(kde).unwrap(), KDE_WYE);
    assert_eq!(State::load(&path).unwrap(), before);
    assert_eq!(mimeapps(&fx), ALL_WYE);
}

/// DEF-05: refuses a hand-back that would override a composite session.
#[test]
fn def_05_unset_cannot_shadow_the_composite_sessions_unrelated_default() {
    let mut fx = desktop("");
    fx.xdg.current_desktops = vec!["Ubuntu".into(), "GNOME".into()];
    system_lists(&fx, "etc/xdg/ubuntu-mimeapps.list", &[("https", "firefox")]);
    system_lists(&fx, "etc/xdg/gnome-mimeapps.list", &[("https", WYE)]);
    system_lists(&fx, "etc/xdg/mimeapps.list", &[("https", "chromium")]);

    assert!(stop_being_default(&fx.xdg, &state_path(&fx)).is_err());

    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("firefox")));
    assert!(!fx.path("home/.config/gnome-mimeapps.list").exists());
    assert_eq!(mimeapps(&fx), "");
}

#[test]
fn def_05_unset_from_another_desktop_preserves_inactive_composite_defaults() {
    let mut fx = desktop("");
    fx.xdg.current_desktops = vec!["KDE".into()];
    system_lists(&fx, "etc/xdg/ubuntu-mimeapps.list", &[("https", "firefox")]);
    system_lists(&fx, "etc/xdg/gnome-mimeapps.list", &[("https", WYE)]);
    system_lists(&fx, "etc/xdg/mimeapps.list", &[("https", "chromium")]);

    assert!(stop_being_default(&fx.xdg, &state_path(&fx)).is_err());

    fx.xdg.current_desktops = vec!["Ubuntu".into(), "GNOME".into()];
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("firefox")));
    assert!(!fx.path("home/.config/gnome-mimeapps.list").exists());
    assert_eq!(mimeapps(&fx), "");
}

#[test]
fn def_07_html_cleanup_uses_a_writable_list_for_its_fallback() {
    let wye_html = format!("[Default Applications]\ntext/html={WYE_DESKTOP_ID}\n");
    let mut fx = desktop(&wye_html);
    fx.xdg.current_desktops = vec!["GNOME".into()];
    let managed = format!("[Default Applications]\napplication/xhtml+xml={WYE_DESKTOP_ID}\n");
    let user = fx.write("home/.config/gnome-mimeapps.list", &managed);
    let mut mode = fs::metadata(&user).unwrap().permissions();
    mode.set_readonly(true);
    fs::set_permissions(&user, mode).unwrap();
    fx.write(
        "home/.config/kde-mimeapps.list",
        "[Default Applications]\ntext/html=chromium.desktop\n",
    );
    system_lists(&fx, "etc/xdg/mimeapps.list", &[("https", "firefox")]);
    let path = state_path(&fx);
    State {
        previous_default_browser: Some(id("firefox")),
        ..State::default()
    }
    .save(&path)
    .unwrap();

    assert!(follow_html(&fx.xdg, &path, false).unwrap());
    assert_eq!(default_for(&fx.xdg, "text/html"), Some(id("firefox")));
    fs::write(fx.path(MIMEAPPS_FILE), &wye_html).unwrap();

    make_default(&fx.xdg, &path, false).unwrap();
    assert_eq!(default_for(&fx.xdg, "text/html"), Some(id("firefox")));
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(wye()));
    assert_eq!(fs::read_to_string(user).unwrap(), managed);
    fx.xdg.current_desktops = vec!["KDE".into()];
    assert_eq!(default_for(&fx.xdg, "text/html"), Some(id("chromium")));
}

#[test]
fn def_05_unset_uses_a_generic_fallback_below_another_desktops_forwarder() {
    let mut fx = desktop("");
    fx.xdg.current_desktops = vec!["KDE".into()];
    fx.system_entry(
        "forwarder.desktop",
        "[Desktop Entry]\nType=Application\nName=Forwarder\nExec=xdg-open %u\n",
    );
    fx.write(
        "home/.config/gnome-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=forwarder.desktop;firefox.desktop;\n",
    );
    let html = "[Default Applications]\ntext/html=kate.desktop\n";
    let user = fx.write("home/.config/kde-mimeapps.list", html);
    let mut mode = fs::metadata(&user).unwrap().permissions();
    mode.set_readonly(true);
    fs::set_permissions(&user, mode).unwrap();
    system_lists(&fx, "etc/xdg/kde-mimeapps.list", &[("https", WYE)]);
    system_lists(&fx, "etc/xdg/mimeapps.list", &[("https", "firefox")]);

    stop_being_default(&fx.xdg, &state_path(&fx)).unwrap();

    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("firefox")));
    assert_eq!(fs::read_to_string(user).unwrap(), html);
    fx.xdg.current_desktops = vec!["GNOME".into()];
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("forwarder")));
}

/// DEF-07: managed HTML stays while editable HTML and web keys can change.
#[test]
fn def_07_managed_html_does_not_block_editable_cleanup_or_web_takeover() {
    let mut fx = desktop(LISTS);
    fx.xdg.current_desktops = vec!["GNOME".into()];
    let managed = format!("[Default Applications]\napplication/xhtml+xml={WYE_DESKTOP_ID}\n");
    let system = fx.write("etc/xdg/kde-mimeapps.list", &managed);
    let stale = format!("[Default Applications]\ntext/html={WYE_DESKTOP_ID};firefox.desktop;\n");
    let user = fx.write("home/.config/gnome-mimeapps.list", &stale);
    let path = state_path(&fx);

    assert!(follow_html(&fx.xdg, &path, false).unwrap());
    assert_eq!(default_for(&fx.xdg, "text/html"), Some(id("firefox")));
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("firefox")));
    fs::write(&user, &stale).unwrap();

    make_default(&fx.xdg, &path, false).unwrap();
    assert_eq!(default_for(&fx.xdg, "text/html"), Some(id("firefox")));
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(wye()));
    assert_eq!(fs::read_to_string(system).unwrap(), managed);
}

/// DEF-05: a desktop-specific fallback preserves another desktop's forwarder.
#[test]
fn def_05_fallback_preserves_another_desktops_forwarder() {
    let mut fx = desktop("");
    fx.xdg.current_desktops = vec!["KDE".into()];
    fx.system_entry(
        "forwarder.desktop",
        "[Desktop Entry]\nType=Application\nName=Forwarder\nExec=xdg-open %u\n",
    );
    fx.write(
        "etc/xdg/gnome-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=forwarder.desktop;firefox.desktop;\n",
    );
    system_lists(&fx, "etc/xdg/kde-mimeapps.list", &[("https", WYE)]);
    system_lists(&fx, "etc/xdg/mimeapps.list", &[("https", "firefox")]);
    system_lists(&fx, "home/.config/kde-mimeapps.list", &[("https", WYE)]);

    stop_being_default(&fx.xdg, &state_path(&fx)).unwrap();

    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("firefox")));
    fx.xdg.current_desktops = vec!["GNOME".into()];
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("forwarder")));
    assert_eq!(mimeapps(&fx), "");
}
