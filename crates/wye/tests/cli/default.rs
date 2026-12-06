//! `wye default` (DEF-02, DEF-05).

use std::process::Command;

use crate::support::{Desktop, ONE, Run, TWO, WYE, is_symlink};

const MIMEAPPS: &str = "config/mimeapps.list";
const STATE: &str = "state/wye/state.toml";

/// A desktop whose `mimeapps.list` lists `id` as the http and https handler.
fn listing(id: &str) -> Desktop {
    let desktop = Desktop::new();
    desktop.write(
        MIMEAPPS,
        &format!(
            "[Default Applications]\nx-scheme-handler/http={id}\nx-scheme-handler/https={id}\n"
        ),
    );
    desktop
}

/// A desktop where Wye is installed and is the default browser.
fn with_wye_default() -> Desktop {
    let desktop = listing(WYE);
    desktop.install_wye();
    desktop
}

fn with_fake_one_default() -> Desktop {
    listing(ONE)
}

/// DEF-05: repeated Set keeps the undo record and Unset restores the browser.
#[test]
fn set_status_unset_round_trip() {
    let desktop = with_fake_one_default();
    desktop.install_wye();

    let status = desktop.wye(&["default"]).expect_code(0);
    assert_eq!(status.stdout, "fake-one.desktop is your default browser\n");

    desktop.wye(&["default", "set"]).expect_code(0);
    let mimeapps = desktop.read(MIMEAPPS);
    assert!(
        mimeapps.contains(&format!("x-scheme-handler/https={WYE}")),
        "{mimeapps}"
    );
    assert!(
        mimeapps.contains(&format!("x-scheme-handler/http={WYE}")),
        "{mimeapps}"
    );
    assert_eq!(
        desktop.read(STATE),
        concat!(
            "previous-default-browser = \"fake-one.desktop\"\n",
            "default-browser-lists = \"preserved\"\n"
        )
    );

    let status = desktop.wye(&["default", "status"]).expect_code(0);
    assert_eq!(status.stdout, "Wye is your default browser\n");

    desktop.wye(&["default", "set"]).expect_code(0);
    assert!(desktop.read(STATE).contains(ONE));

    let unset = desktop.wye(&["default", "unset"]).expect_code(0);
    assert_eq!(
        unset.stdout,
        "Fake One (fake-one.desktop) is your default browser again\n"
    );
    let mimeapps = desktop.read(MIMEAPPS);
    assert!(
        mimeapps.contains(&format!("x-scheme-handler/https={ONE}")),
        "{mimeapps}"
    );
    assert!(!desktop.read(STATE).contains("previous-default-browser"));
}

/// An untouched desktop reports that no default is set.
#[test]
fn status_without_a_default() {
    let status = Desktop::new().wye(&["default", "status"]).expect_code(0);
    assert_eq!(status.stdout, "No default browser is set\n");
}

/// Runs `wye default status` in the fixture's Plasma session.
fn plasma_status(desktop: &Desktop) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_wye"))
        .args(["default", "status"])
        .env_clear()
        .envs(desktop.env())
        .env("XDG_CURRENT_DESKTOP", "KDE")
        .output()
        .unwrap();
    Run::from(output).expect_code(0)
}

/// DEF-03: distinguish Plasma from a different MIME default, including when
/// Plasma alone still sends links to Wye.
#[test]
fn status_reports_plasma_and_mime_defaults() {
    let desktop = listing(ONE);
    for (setting, name) in [(WYE, "Wye"), ("!/usr/bin/fake-two --private", TWO)] {
        desktop.write(
            "config/kdeglobals",
            &format!("[General]\nBrowserApplication={setting}\n"),
        );
        assert_eq!(
            plasma_status(&desktop).stdout,
            format!("Plasma uses {name}. MIME defaults to {ONE}.\n")
        );
    }
}

/// DEF-03: an unknown command takes over without inventing a desktop ID.
#[test]
fn status_reports_an_unknown_plasma_command() {
    let desktop = listing(WYE);
    desktop.write(
        "config/kdeglobals",
        "[General]\nBrowserApplication=!flatpak run org.mozilla.firefox\n",
    );
    assert_eq!(
        plasma_status(&desktop).stdout,
        "Plasma uses a configured command. MIME defaults to Wye.\n"
    );
}

#[test]
fn set_refuses_without_wyes_desktop_entry() {
    let desktop = with_fake_one_default();
    let before = desktop.read(MIMEAPPS);
    let run = desktop.wye(&["default", "set"]).expect_code(1);
    assert!(run.stderr.contains("install Wye first"), "{run:#?}");
    assert_eq!(desktop.read(MIMEAPPS), before);
}

/// An unreadable state file may hold the only record of the previous default
/// (DEF-05): `set` reports it and changes nothing.
#[test]
fn set_refuses_an_unreadable_state_file() {
    let desktop = with_fake_one_default();
    desktop.install_wye();
    desktop.write(STATE, "previous-default-browser = 3\n");
    let mimeapps = desktop.read(MIMEAPPS);
    let run = desktop.wye(&["default", "set"]).expect_code(1);
    assert!(run.stderr.contains("not a valid state file"), "{run:#?}");
    assert_eq!(desktop.read(STATE), "previous-default-browser = 3\n");
    assert_eq!(desktop.read(MIMEAPPS), mimeapps);
}

#[test]
fn set_reports_a_managed_mimeapps_list() {
    let desktop = Desktop::new();
    desktop.install_wye();
    desktop.write("managed/mimeapps.list", "[Default Applications]\n");
    std::os::unix::fs::symlink(
        desktop.path("managed/mimeapps.list"),
        desktop.path(MIMEAPPS),
    )
    .unwrap();
    let run = desktop.wye(&["default", "set"]).expect_code(1);
    assert!(run.stderr.contains("managed by another tool"), "{run:#?}");
    assert!(run.stderr.contains(WYE), "{run:#?}");
    assert!(is_symlink(&desktop.path(MIMEAPPS)));
    assert_eq!(
        desktop.read("managed/mimeapps.list"),
        "[Default Applications]\n"
    );
}

/// DEF-05: give release instructions when a managed MIME file still names Wye.
#[test]
fn unset_reports_how_to_release_a_managed_mimeapps_list() {
    let desktop = with_wye_default();
    desktop.write(STATE, &format!("previous-default-browser = \"{ONE}\"\n"));
    let before = desktop.read(MIMEAPPS);
    desktop.write("managed/mimeapps.list", &before);
    std::fs::remove_file(desktop.path(MIMEAPPS)).unwrap();
    std::os::unix::fs::symlink(
        desktop.path("managed/mimeapps.list"),
        desktop.path(MIMEAPPS),
    )
    .unwrap();

    let run = desktop.wye(&["default", "unset"]).expect_code(1);
    assert!(
        run.stderr
            .contains("Set your preferred browser as the handler"),
        "{run:#?}"
    );
    assert!(!run.stderr.contains(&format!("Set {WYE} as the handler")));
    assert!(is_symlink(&desktop.path(MIMEAPPS)));
    assert_eq!(desktop.read(MIMEAPPS), before);
}

#[test]
fn unset_needs_a_remembered_browser() {
    let desktop = with_wye_default();
    let run = desktop.wye(&["default", "unset"]).expect_code(1);
    assert!(run.stderr.contains("does not remember"), "{run:#?}");
}

#[test]
fn unset_refuses_a_browser_that_is_gone() {
    let desktop = with_wye_default();
    desktop.write(STATE, "previous-default-browser = \"gone.desktop\"\n");
    let run = desktop.wye(&["default", "unset"]).expect_code(1);
    assert!(run.stderr.contains("no longer installed"), "{run:#?}");
    assert!(desktop.read(STATE).contains("gone.desktop"));
}

#[test]
fn unset_keeps_a_default_the_user_changed_since() {
    // DEF-05: Wye took over from Fake One, then the user chose Fake Two.
    let desktop = Desktop::new();
    desktop.install_wye();
    desktop.write(
        MIMEAPPS,
        &format!(
            "[Default Applications]\nx-scheme-handler/http={TWO}\nx-scheme-handler/https={TWO}\n"
        ),
    );
    desktop.write(STATE, &format!("previous-default-browser = \"{ONE}\"\n"));
    let before = desktop.read(MIMEAPPS);
    let run = desktop.wye(&["default", "unset"]).expect_code(0);
    assert_eq!(
        run.stdout,
        "Wye is not your default browser (fake-two.desktop is); nothing changed\n"
    );
    assert_eq!(desktop.read(MIMEAPPS), before);
    assert!(desktop.read(STATE).contains(ONE));

    let empty = Desktop::new();
    let run = empty.wye(&["default", "unset"]).expect_code(0);
    assert_eq!(
        run.stdout,
        "Wye is not your default browser; nothing changed\n"
    );
}

// Wye is listed as the default, but its entry is not visible to this process
// (a different `XDG_DATA_DIRS`, say): `listing(WYE)` without `install_wye`.

#[test]
fn status_sees_wye_as_default_without_its_entry() {
    let status = listing(WYE).wye(&["default", "status"]).expect_code(0);
    assert_eq!(status.stdout, "Wye is your default browser\n");
}

#[test]
fn unset_restores_the_remembered_browser_without_wyes_entry() {
    let desktop = listing(WYE);
    desktop.write(STATE, &format!("previous-default-browser = \"{ONE}\"\n"));
    let unset = desktop.wye(&["default", "unset"]).expect_code(0);
    assert_eq!(
        unset.stdout,
        "Fake One (fake-one.desktop) is your default browser again\n"
    );
    let mimeapps = desktop.read(MIMEAPPS);
    assert!(
        mimeapps.contains(&format!("x-scheme-handler/https={ONE}")),
        "{mimeapps}"
    );
    assert!(!desktop.read(STATE).contains("previous-default-browser"));
}

#[test]
fn set_never_remembers_an_opener() {
    // DEF-06: restoring an entry that runs xdg-open would loop back to Wye.
    let desktop = Desktop::new();
    desktop.install_wye();
    desktop.write(
        "data/applications/opener.desktop",
        "[Desktop Entry]\nType=Application\nName=Opener\nExec=xdg-open %u\n\
         MimeType=x-scheme-handler/http;x-scheme-handler/https;\n",
    );
    desktop.write(
        MIMEAPPS,
        "[Default Applications]\nx-scheme-handler/http=opener.desktop\n\
         x-scheme-handler/https=opener.desktop\n",
    );
    desktop.write(STATE, &format!("previous-default-browser = \"{ONE}\"\n"));
    desktop.wye(&["default", "set"]).expect_code(0);
    assert!(desktop.read(STATE).contains(ONE), "{}", desktop.read(STATE));

    // A remembered opener (from an older Wye) is never restored.
    desktop.write(STATE, "previous-default-browser = \"opener.desktop\"\n");
    let before = desktop.read(MIMEAPPS);
    let run = desktop.wye(&["default", "unset"]).expect_code(1);
    assert!(run.stderr.contains("sends links back"), "{run:#?}");
    assert_eq!(desktop.read(MIMEAPPS), before);
}

#[test]
fn def_05_unset_refuses_a_managed_plasma_default_outside_kde() {
    let desktop = listing(ONE);
    let state = format!("previous-kdeglobals-browser = \"{ONE}\"\n");
    desktop.write(STATE, &state);
    desktop.write(
        "config/kdeglobals",
        &format!("[General]\nBrowserApplication[$i]={WYE}\n"),
    );
    let run = desktop.wye(&["default", "unset"]).expect_code(1);
    assert!(run.stderr.contains("BrowserApplication"), "{run:#?}");
    assert_eq!(desktop.read(STATE), state);
}

#[test]
fn def_07_set_refuses_a_broken_config_without_releasing_html() {
    let desktop = with_wye_default();
    let before = format!("{}text/html={WYE}\n", desktop.read(MIMEAPPS));
    desktop.write(MIMEAPPS, &before);
    desktop.config("[general\n");
    let run = desktop.wye(&["default", "set"]).expect_code(1);
    assert!(run.stderr.contains("config.toml"), "{run:#?}");
    assert_eq!(desktop.read(MIMEAPPS), before);
}

#[test]
fn def_05_unset_guidance_covers_managed_html_associations() {
    let desktop = listing(ONE);
    desktop.write(
        "managed/kde-mimeapps.list",
        &format!("[Added Associations]\napplication/xhtml+xml={WYE};\n"),
    );
    std::os::unix::fs::symlink(
        desktop.path("managed/kde-mimeapps.list"),
        desktop.path("config/kde-mimeapps.list"),
    )
    .unwrap();
    let run = desktop.wye(&["default", "unset"]).expect_code(1);
    assert!(run.stderr.contains("application/xhtml+xml"), "{run:#?}");
    assert!(run.stderr.contains("Added Associations"), "{run:#?}");
}

#[test]
fn def_03_status_ignores_an_uninstalled_plasma_desktop_id() {
    let desktop = with_wye_default();
    desktop.write(
        "config/kdeglobals",
        "[General]\nBrowserApplication=old-firefox.desktop\n",
    );
    assert_eq!(
        plasma_status(&desktop).stdout,
        "Wye is your default browser\n"
    );
}
