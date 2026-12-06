use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;
use crate::test_support::Fixture;

fn id(value: &str) -> DesktopId {
    DesktopId::new(value).unwrap()
}

fn wye() -> DesktopId {
    id("dev.soldunov.wye")
}

/// Installs the fixture's handler IDs with the MIME types their lists assign.
fn install(fx: &Fixture, ids: &[&str]) {
    for id in ids {
        let mimes = if *id == "kate" {
            "text/html;"
        } else {
            "x-scheme-handler/http;x-scheme-handler/https;"
        };
        fx.system_entry(
            &format!("{id}.desktop"),
            &format!(
                "[Desktop Entry]\nType=Application\nName={id}\nExec={id} %u\nMimeType={mimes}\n"
            ),
        );
    }
}

#[test]
fn follows_lookup_order() {
    let fx = Fixture::new();
    install(&fx, &["chromium", "firefox", "brave", "google-chrome"]);
    fx.write(
        "sys/applications/mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=chromium.desktop\n",
    );
    assert_eq!(current_default(&fx.xdg), Some(id("chromium")));

    fx.write(
        "etc/xdg/mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=bad id;firefox.desktop;\n",
    );
    assert_eq!(current_default(&fx.xdg), Some(id("firefox")));

    fx.write(
        "home/.config/mimeapps.list",
        "[Added Associations]\nx-scheme-handler/https=brave.desktop\n\
         [Default Applications]\ntext/html=brave.desktop\n",
    );
    assert_eq!(current_default(&fx.xdg), Some(id("firefox")));

    fx.write(
        "home/.config/gnome-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=google-chrome.desktop\n",
    );
    assert_eq!(current_default(&fx.xdg), Some(id("google-chrome")));
    assert_eq!(default_for(&fx.xdg, "text/html"), Some(id("brave")));
    assert_eq!(default_for(&fx.xdg, "x-scheme-handler/mailto"), None);
}

#[test]
fn sets_default_preserving_other_lines() {
    let fx = Fixture::new();
    let original = "# managed by hand\n[Added Associations]\nx-scheme-handler/http=firefox.desktop;\n\n\
                    [Default Applications]\n# browsers\nx-scheme-handler/http=firefox.desktop\n\
                    image/png=eog.desktop\n\n[Removed Associations]\ntext/plain=x.desktop\n";
    let path = fx.write("home/.config/mimeapps.list", original);
    install(&fx, &["dev.soldunov.wye"]);

    set_default(&fx.xdg, &wye(), false).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        "# managed by hand\n[Added Associations]\nx-scheme-handler/http=firefox.desktop;\n\n\
         [Default Applications]\n# browsers\n\
         x-scheme-handler/http=dev.soldunov.wye.desktop;firefox.desktop;\n\
         image/png=eog.desktop\nx-scheme-handler/https=dev.soldunov.wye.desktop\n\n\
         [Removed Associations]\ntext/plain=x.desktop\n"
    );
    assert!(registration(&fx.xdg, &wye()).is_default);
    assert_eq!(default_for(&fx.xdg, "text/html"), None);
}

#[test]
fn creates_file_and_group() {
    let fx = Fixture::new();
    set_default(&fx.xdg, &wye(), true).unwrap();
    let path = fx.xdg.config_home.join("mimeapps.list");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "[Default Applications]\n\
         x-scheme-handler/http=dev.soldunov.wye.desktop\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop\n\
         text/html=dev.soldunov.wye.desktop\n\
         application/xhtml+xml=dev.soldunov.wye.desktop\n\n\
         [Added Associations]\n\
         text/html=dev.soldunov.wye.desktop;\n\
         application/xhtml+xml=dev.soldunov.wye.desktop;\n",
        "DEF-07: KService needs the association too"
    );
    registration::release_html(&fx.xdg, &wye(), None).unwrap();
    assert!(
        !fs::read_to_string(&path)
            .unwrap()
            .contains("[Added Associations]\ntext/html"),
        "removed again"
    );

    fs::write(&path, "[Added Associations]\ntext/html=a.desktop").unwrap();
    set_default(&fx.xdg, &wye(), false).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "[Added Associations]\ntext/html=a.desktop\n\n[Default Applications]\n\
         x-scheme-handler/http=dev.soldunov.wye.desktop\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop\n"
    );
}

#[test]
fn updates_shadowing_desktop_file() {
    let fx = Fixture::new();
    let gnome = fx.write(
        "home/.config/gnome-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=google-chrome.desktop\nimage/png=eog.desktop\n",
    );
    let unrelated = fx.write(
        "home/.config/kde-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=konqueror.desktop\n",
    );
    install(&fx, &["dev.soldunov.wye"]);
    set_default(&fx.xdg, &wye(), false).unwrap();
    assert_eq!(
        fs::read_to_string(&gnome).unwrap(),
        "[Default Applications]\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop;google-chrome.desktop;\n\
         image/png=eog.desktop\n"
    );
    assert!(
        fs::read_to_string(&unrelated)
            .unwrap()
            .contains("konqueror")
    );
    assert!(registration(&fx.xdg, &wye()).is_default);
}

#[test]
fn refuses_managed_files() {
    let fx = Fixture::new();
    let store = fx.write("nix/store/mimeapps.list", "[Default Applications]\n");
    fs::create_dir_all(&fx.xdg.config_home).unwrap();
    let link = fx.xdg.config_home.join("mimeapps.list");
    symlink(&store, &link).unwrap();
    assert!(matches!(
        set_default(&fx.xdg, &wye(), false),
        Err(DefaultBrowserError::Managed { .. })
    ));
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(&store).unwrap(),
        "[Default Applications]\n"
    );

    fs::remove_file(&link).unwrap();
    fs::write(&link, "").unwrap();
    fs::set_permissions(&link, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(matches!(
        set_default(&fx.xdg, &wye(), false),
        Err(DefaultBrowserError::Managed { .. })
    ));
}

#[test]
fn keeps_permissions_and_leaves_no_temp_files() {
    let fx = Fixture::new();
    let path = fx.write("home/.config/mimeapps.list", "");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    set_default(&fx.xdg, &wye(), false).unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
    let entries: Vec<_> = fs::read_dir(&fx.xdg.config_home).unwrap().collect();
    assert_eq!(entries.len(), 1);
}

#[test]
fn set_keys_handles_missing_trailing_newline() {
    assert_eq!(set_keys("[G]\na=1", "G", &[("b", "2")]), "[G]\na=1\nb=2\n");
    assert_eq!(set_keys("[G]\na=1", "G", &[("a", "2")]), "[G]\na=2");
    assert_eq!(set_keys("", "G", &[("a", "1")]), "[G]\na=1\n");
}

#[test]
fn skips_listed_apps_that_are_not_installed() {
    let fx = Fixture::new();
    install(&fx, &["firefox", "chromium"]);
    fx.user_entry("hidden.desktop", "[Desktop Entry]\nHidden=true\n");
    fx.write(
        "home/.config/mimeapps.list",
        "[Default Applications]\n\
         x-scheme-handler/https=removed.desktop;hidden.desktop;firefox.desktop;\n\
         x-scheme-handler/http=removed.desktop;\n",
    );
    assert_eq!(current_default(&fx.xdg), Some(id("firefox")));
    // Only missing apps in the first file: the next file decides.
    assert_eq!(default_for(&fx.xdg, HTTP), None);
    fx.write(
        "etc/xdg/mimeapps.list",
        "[Default Applications]\nx-scheme-handler/http=chromium.desktop\n",
    );
    assert_eq!(default_for(&fx.xdg, HTTP), Some(id("chromium")));
}

/// DEF-03: Wye still holds HTTP when its desktop entry is missing.
#[test]
fn def_03_wye_holds_even_when_its_entry_is_not_visible() {
    let fx = Fixture::new();
    install(&fx, &["firefox"]);
    fx.write(
        "home/.config/mimeapps.list",
        "[Default Applications]\n\
         x-scheme-handler/https=dev.soldunov.wye.desktop;firefox.desktop;\n\
         x-scheme-handler/http=dev.soldunov.wye.desktop\n",
    );
    assert_eq!(current_default(&fx.xdg), Some(id("firefox")));
    assert!(registration(&fx.xdg, &wye()).is_default);
    fx.write(
        "home/.config/gnome-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=bad id;firefox.desktop\n",
    );
    let found = registration(&fx.xdg, &wye());
    assert_eq!(
        (found.is_default, found.current),
        (false, Some(id("firefox")))
    );
    assert_eq!(registration(&fx.xdg, &wye()).http, Some(wye()));
}

// DEF-05, DEF-07: giving links back associates nothing new; the previous
// browser claims HTML files in its own entry.
#[test]
fn another_browser_gets_no_added_association() {
    let fx = Fixture::new();
    let firefox = DesktopId::new("firefox.desktop").unwrap();
    set_default(&fx.xdg, &firefox, true).unwrap();
    let text = fs::read_to_string(fx.xdg.config_home.join("mimeapps.list")).unwrap();
    assert!(text.contains("text/html=firefox.desktop"), "{text}");
    assert!(!text.contains("[Added Associations]"), "{text}");
}

const MIMEAPPS_FILE: &str = "home/.config/mimeapps.list";
const HTML_LISTS: &str = "[Default Applications]\nx-scheme-handler/http=firefox.desktop\n\
    x-scheme-handler/https=firefox.desktop\ntext/html=kate.desktop\n";

/// DEF-07: HTML opt-out still applies after another browser takes HTTPS.
#[test]
fn def_07_opt_out_releases_html_after_https_changes_hands() {
    let fx = Fixture::new();
    install(&fx, &["dev.soldunov.wye", "firefox", "kate"]);
    fx.write(MIMEAPPS_FILE, HTML_LISTS);
    make_default(&fx.xdg, &fx.path("state/wye/state.toml"), true).unwrap();
    let taken = fs::read_to_string(fx.path(MIMEAPPS_FILE)).unwrap().replace(
        "x-scheme-handler/https=dev.soldunov.wye.desktop;firefox.desktop;",
        "x-scheme-handler/https=firefox.desktop;",
    );
    fx.write(MIMEAPPS_FILE, &taken);
    assert!(follow_html(&fx.xdg, &fx.path("state/wye/state.toml"), false).unwrap());
    assert_eq!(default_for(&fx.xdg, "text/html"), Some(id("kate")));
    assert_eq!(default_for(&fx.xdg, HTTPS), Some(id("firefox")));
    assert!(!follow_html(&fx.xdg, &fx.path("state/wye/state.toml"), false).unwrap());
}

/// DEF-05: refuses hand-back when a system HTML default still names Wye.
#[test]
fn def_05_unset_refuses_a_system_html_default_it_cannot_release() {
    let override_html = format!("{HTML_LISTS}application/xhtml+xml={}\n", wye());
    for local in [override_html.as_str(), ""] {
        let fx = Fixture::new();
        install(&fx, &["dev.soldunov.wye", "firefox", "kate"]);
        fx.write(MIMEAPPS_FILE, local);
        let system = fx.write(
            "etc/xdg/mimeapps.list",
            "[Default Applications]\nx-scheme-handler/https=firefox.desktop\n\
             application/xhtml+xml=dev.soldunov.wye.desktop\n\
             [Added Associations]\napplication/xhtml+xml=dev.soldunov.wye.desktop;\n",
        );
        let result = stop_being_default(&fx.xdg, &fx.path("state/wye/state.toml"));
        assert!(
            matches!(result, Err(ChangeError::Files(DefaultBrowserError::Managed { path })) if path == system)
        );
        assert_eq!(fs::read_to_string(fx.path(MIMEAPPS_FILE)).unwrap(), local);
    }
}

/// DEF-05: a web fallback preserves an unrelated inherited desktop default.
#[test]
fn def_05_web_fallback_keeps_the_other_desktops_system_choice() {
    let fx = Fixture::new();
    install(&fx, &["dev.soldunov.wye", "firefox", "chromium"]);
    let system = "etc/xdg/mimeapps.list";
    fx.write(system, HTML_LISTS);
    make_default(&fx.xdg, &fx.path("state/wye/state.toml"), false).unwrap();
    fs::remove_file(fx.path(system)).unwrap();
    fx.write(
        "etc/xdg/kde-mimeapps.list",
        &HTML_LISTS.replace("firefox", "chromium"),
    );

    stop_being_default(&fx.xdg, &fx.path("state/wye/state.toml")).unwrap();

    let plasma = XdgDirs {
        current_desktops: vec!["KDE".into()],
        ..fx.xdg.clone()
    };
    for mime in [HTTP, HTTPS] {
        assert_eq!(default_for(&fx.xdg, mime), Some(id("firefox")));
        assert_eq!(default_for(&plasma, mime), Some(id("chromium")));
    }
}
/// DEF-02: respects an inherited, immutable Plasma browser choice.
#[test]
fn def_02_inherited_immutable_plasma_choice_controls_status_and_set() {
    let mut fx = Fixture::new();
    install(&fx, &["dev.soldunov.wye", "firefox"]);
    let list = "[Default Applications]\nx-scheme-handler/http=dev.soldunov.wye.desktop\n\
        x-scheme-handler/https=dev.soldunov.wye.desktop\n";
    let mime = fx.write(MIMEAPPS_FILE, list);
    let state = fx.path("state/wye/state.toml");
    fx.xdg.current_desktops = vec!["KDE".into()];
    let system = fx.write(
        "etc/xdg/kdeglobals",
        "[General]\nBrowserApplication[$i]=firefox.desktop\n",
    );
    let found = registration(&fx.xdg, &wye());
    assert!(!found.is_default);
    assert_eq!(found.plasma, Some(PlasmaBrowser::App(id("firefox"))));
    let refused = make_default(&fx.xdg, &state, false);
    assert!(
        matches!(refused, Err(ChangeError::Plasma(DefaultBrowserError::Managed { path })) if path == system)
    );
    assert!(!crate::kdeglobals::path(&fx.xdg).exists());
    assert_eq!(fs::read_to_string(mime).unwrap(), list);
    assert!(!state.exists());
}
/// DEF-05: refuses to remove registrations when Plasma is locked on Wye.
#[test]
fn def_05_unset_refuses_inherited_immutable_plasma_wye() {
    let fx = Fixture::new();
    let mime = fx.write(MIMEAPPS_FILE, HTML_LISTS);
    let system = fx.write(
        "etc/xdg/kdeglobals",
        "[General][$i]\nBrowserApplication=dev.soldunov.wye.desktop\n",
    );
    let refused = stop_being_default(&fx.xdg, &fx.path("state/wye/state.toml"));
    assert!(
        matches!(refused, Err(ChangeError::Plasma(DefaultBrowserError::Managed { path })) if path == system)
    );
    assert!(!crate::kdeglobals::path(&fx.xdg).exists());
    assert_eq!(fs::read_to_string(mime).unwrap(), HTML_LISTS);
}

/// DEF-05: checks the standalone desktop even in a composite session.
#[test]
fn def_05_unset_checks_a_desktop_also_named_in_a_composite_session() {
    let mut fx = Fixture::new();
    install(&fx, &["dev.soldunov.wye", "firefox"]);
    fx.xdg.current_desktops = vec!["ubuntu".into(), "GNOME".into()];
    fx.write("etc/xdg/ubuntu-mimeapps.list", HTML_LISTS);
    fx.write(
        "etc/xdg/gnome-mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=dev.soldunov.wye.desktop\n",
    );
    fx.write("sys/applications/mimeapps.list", HTML_LISTS);
    let gnome = XdgDirs {
        current_desktops: vec!["GNOME".into()],
        ..fx.xdg.clone()
    };
    assert_eq!(current_default(&fx.xdg), Some(id("firefox")));
    assert_eq!(current_default(&gnome), Some(wye()));

    assert!(matches!(
        stop_being_default(&fx.xdg, &fx.path("state/wye/state.toml")).unwrap(),
        Released::Restored { .. }
    ));
    assert_eq!(current_default(&gnome), Some(id("firefox")));
}
