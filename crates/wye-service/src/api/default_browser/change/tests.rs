use std::ffi::OsString;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use super::*;

const ONE: &str = "fake-one.desktop";
const TWO: &str = "fake-two.desktop";

/// A throwaway desktop with Wye and two browsers installed.
struct Desktop {
    root: tempfile::TempDir,
}

impl Desktop {
    /// A fresh desktop.
    fn new() -> Self {
        let desktop = Self {
            root: tempfile::tempdir().expect("temp dir"),
        };
        for id in [WYE_DESKTOP_ID, ONE, TWO] {
            desktop.write(
                &format!("data/applications/{id}"),
                &format!("[Desktop Entry]\nType=Application\nName={id}\nExec=browser %u\n"),
            );
        }
        desktop
    }

    /// The directories of a session of `session` on this desktop.
    fn xdg(&self, session: &str) -> XdgDirs {
        let root = self.root.path();
        let vars = [
            ("HOME", root.join("home")),
            ("XDG_CONFIG_HOME", root.join("config")),
            ("XDG_DATA_HOME", root.join("data")),
            ("XDG_DATA_DIRS", root.join("sysdata")),
            ("XDG_CONFIG_DIRS", root.join("sysconfig")),
            ("XDG_CURRENT_DESKTOP", session.into()),
        ];
        XdgDirs::from_lookup(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        })
        .expect("home")
    }

    /// The path of `file` on this desktop.
    fn path(&self, file: &str) -> PathBuf {
        self.root.path().join(file)
    }

    /// Writes `text` to `file`, creating its directory.
    fn write(&self, file: &str, text: &str) {
        let path = self.path(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(path, text).expect("written");
    }

    /// The text of `file`.
    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.path(file)).expect("readable")
    }
}

/// A `mimeapps.list` handing `http` to the first ID and `https` to the second.
fn listing(http: &str, https: &str) -> String {
    format!(
        "[Default Applications]\nx-scheme-handler/http={http}\nx-scheme-handler/https={https}\n"
    )
}

#[test]
fn def05_a_state_file_that_cannot_be_saved_changes_nothing() {
    let desktop = Desktop::new();
    desktop.write("config/mimeapps.list", &listing(ONE, ONE));
    desktop.write("managed.toml", "");
    desktop.write("state/keep", "");
    let state = desktop.path("state/state.toml");
    symlink(desktop.path("managed.toml"), &state).expect("linked");

    let refused = make_default(&desktop.xdg("GNOME"), &state, false);

    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(desktop.read("config/mimeapps.list"), listing(ONE, ONE));
}

#[test]
fn def02_a_managed_kdeglobals_naming_another_browser_changes_nothing() {
    let desktop = Desktop::new();
    desktop.write("config/mimeapps.list", &listing(ONE, ONE));
    let kde = "[General]\nBrowserApplication=fake-one.desktop\n";
    desktop.write("managed-kdeglobals", kde);
    symlink(
        desktop.path("managed-kdeglobals"),
        desktop.path("config/kdeglobals"),
    )
    .expect("linked");
    let state = desktop.path("state/state.toml");

    let refused = make_default(&desktop.xdg("KDE"), &state, false);

    assert!(matches!(refused, Err(Error::ReadOnly(_))), "{refused:?}");
    assert_eq!(desktop.read("config/mimeapps.list"), listing(ONE, ONE));
    assert_eq!(State::load(&state).expect("state"), State::default());
}

#[test]
fn def05_only_what_wye_still_holds_is_given_back() {
    let desktop = Desktop::new();
    desktop.write("config/mimeapps.list", &listing(TWO, WYE_DESKTOP_ID));
    desktop.write(
        "state/state.toml",
        &format!("previous-default-browser = \"{ONE}\"\n"),
    );

    stop_being_default(&desktop.xdg("GNOME"), &desktop.path("state/state.toml"))
        .expect("given back");

    assert_eq!(desktop.read("config/mimeapps.list"), listing(TWO, ONE));
}

#[test]
fn def05_plasmas_setting_is_restored_when_only_it_names_wye() {
    let desktop = Desktop::new();
    desktop.write("config/mimeapps.list", &listing(TWO, TWO));
    desktop.write(
        "config/kdeglobals",
        &format!("[General]\nBrowserApplication={WYE_DESKTOP_ID}\n"),
    );
    desktop.write(
        "state/state.toml",
        &format!("previous-kdeglobals-browser = \"{ONE}\"\n"),
    );

    stop_being_default(&desktop.xdg("KDE"), &desktop.path("state/state.toml")).expect("restored");

    assert!(
        desktop
            .read("config/kdeglobals")
            .contains(&format!("BrowserApplication={ONE}"))
    );
    assert_eq!(desktop.read("config/mimeapps.list"), listing(TWO, TWO));
}
