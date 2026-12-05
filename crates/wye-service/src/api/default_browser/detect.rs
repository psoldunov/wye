//! Who handles web links now (DEF-03, ONB-10). Blocking file reads.

use wye_core::DesktopId;
use wye_desktop::default_browser::{WEB_TYPES, listed_default_for};
use wye_desktop::{XdgDirs, kdeglobals};

/// The default-browser registration as the desktop sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Registration {
    /// Links go to Wye.
    pub is_default: bool,
    /// The app they go to instead, when known.
    pub current: Option<DesktopId>,
}

/// The registration of the app `wye` in the directories of `xdg`: Wye is the
/// default when `mimeapps.list` lists it for both `https` and `http`
/// (DEF-02, DEF-03) and, on KDE, Plasma's own setting does not name another
/// app. Otherwise `current` is the app that has the links, when known.
pub(crate) fn registration(xdg: &XdgDirs, wye: &DesktopId) -> Registration {
    let other = WEB_TYPES
        .iter()
        .map(|mime| listed_default_for(xdg, mime))
        .find(|listed| listed.as_ref() != Some(wye));
    if let Some(current) = other {
        return Registration {
            is_default: false,
            current,
        };
    }
    match plasma_other(xdg, wye) {
        Some(value) => Registration {
            is_default: false,
            current: named_app(&value),
        },
        None => Registration {
            is_default: true,
            current: None,
        },
    }
}

/// Plasma's `BrowserApplication` as stored in the `kdeglobals` of `xdg`, when
/// the session is KDE and the value is not the app `wye`.
pub(crate) fn plasma_other(xdg: &XdgDirs, wye: &DesktopId) -> Option<String> {
    kdeglobals::is_kde(xdg)
        .then(|| kdeglobals::browser(xdg))
        .flatten()
        .filter(|value| named_app(value).as_ref() != Some(wye))
}

/// The app a `BrowserApplication` `value` names: the desktop entry, or for
/// the `!command` form the program the command starts (`!/usr/bin/firefox -P`
/// is `firefox.desktop`). `None` when neither gives a desktop ID.
fn named_app(value: &str) -> Option<DesktopId> {
    let Some(command) = value.strip_prefix('!') else {
        return DesktopId::new(value).ok();
    };
    let program = command.split_whitespace().next()?;
    DesktopId::new(program.rsplit('/').next()?).ok()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::*;

    /// Directories under `root` for a session of `desktop`.
    fn xdg(root: &Path, desktop: &str) -> XdgDirs {
        let vars = [
            ("HOME", root.join("home")),
            ("XDG_CONFIG_HOME", root.join("config")),
            ("XDG_DATA_HOME", root.join("data")),
            ("XDG_DATA_DIRS", root.join("sysdata")),
            ("XDG_CONFIG_DIRS", root.join("sysconfig")),
            ("XDG_CURRENT_DESKTOP", desktop.into()),
        ];
        XdgDirs::from_lookup(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        })
        .expect("home")
    }

    /// The desktop ID `text`.
    fn id(text: &str) -> DesktopId {
        DesktopId::new(text).expect("valid")
    }

    /// Writes `text` to `file` in the config home under `root`.
    fn write(root: &Path, file: &str, text: &str) {
        let path = root.join("config").join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(path, text).expect("written");
    }

    const WYE_LISTED: &str = "[Default Applications]\nx-scheme-handler/http=dev.soldunov.wye.desktop\nx-scheme-handler/https=dev.soldunov.wye.desktop\n";

    #[test]
    fn another_listed_browser_took_over() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(
            dir.path(),
            "mimeapps.list",
            "[Default Applications]\nx-scheme-handler/https=firefox.desktop\n",
        );
        let found = registration(&xdg(dir.path(), "GNOME"), &id("dev.soldunov.wye.desktop"));
        assert!(!found.is_default);
        assert_eq!(found.current, Some(id("firefox.desktop")));
    }

    #[test]
    fn wye_listed_is_the_default() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(dir.path(), "mimeapps.list", WYE_LISTED);
        let found = registration(&xdg(dir.path(), "GNOME"), &id("dev.soldunov.wye.desktop"));
        assert!(found.is_default);
    }

    #[test]
    fn plasmas_own_setting_can_take_over() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(dir.path(), "mimeapps.list", WYE_LISTED);
        write(
            dir.path(),
            "kdeglobals",
            "[General]\nBrowserApplication=org.kde.falkon.desktop\n",
        );
        let found = registration(&xdg(dir.path(), "KDE"), &id("dev.soldunov.wye.desktop"));
        assert!(!found.is_default, "DEF-03 on Plasma");
        assert_eq!(found.current, Some(id("org.kde.falkon.desktop")));
        let elsewhere = registration(&xdg(dir.path(), "GNOME"), &id("dev.soldunov.wye.desktop"));
        assert!(elsewhere.is_default, "kdeglobals only counts on KDE");
    }

    /// DEF-02, DEF-03: a browser that takes only `http` is a takeover too.
    #[test]
    fn def03_a_takeover_of_http_alone_is_seen() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(
            dir.path(),
            "mimeapps.list",
            "[Default Applications]\nx-scheme-handler/http=firefox.desktop\n\
             x-scheme-handler/https=dev.soldunov.wye.desktop\n",
        );
        let found = registration(&xdg(dir.path(), "GNOME"), &id("dev.soldunov.wye.desktop"));
        assert!(!found.is_default);
        assert_eq!(found.current, Some(id("firefox.desktop")));
    }

    /// DEF-03: Plasma's "with the following command" setting is another app,
    /// whatever the command looks like.
    #[test]
    fn def03_plasmas_command_setting_takes_over() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(dir.path(), "mimeapps.list", WYE_LISTED);
        write(
            dir.path(),
            "kdeglobals",
            "[General]\nBrowserApplication[$e]=!/usr/bin/firefox --private-window\n",
        );
        let found = registration(&xdg(dir.path(), "KDE"), &id("dev.soldunov.wye.desktop"));
        assert!(!found.is_default);
        assert_eq!(found.current, Some(id("firefox.desktop")));
    }
}
