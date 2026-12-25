use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::*;
use crate::default_browser::{DEFAULTS_GROUP, added};

const FORWARDER: &str = "[Desktop Entry]\nType=Application\nName=Forwarder\nExec=xdg-open %u\nMimeType=x-scheme-handler/http;x-scheme-handler/https;\n";
const KDE: &str = "etc/xdg/kde-mimeapps.list";
const GNOME: &str = "etc/xdg/gnome-mimeapps.list";
const SYSTEM: &str = "etc/xdg/mimeapps.list";
const SYSTEM_DATA: &str = "sys/applications/mimeapps.list";
const USER_KDE: &str = "home/.config/kde-mimeapps.list";
const USER_GNOME: &str = "home/.config/gnome-mimeapps.list";
const USER_UBUNTU: &str = "home/.config/ubuntu-mimeapps.list";
const USER_DATA_GNOME: &str = "home/.local/share/applications/gnome-mimeapps.list";
const KATE_PLAIN_TEXT: &[u8] =
    b"[Desktop Entry]\nType=Application\nName=Kate\nExec=kate %f\nMimeType=text/plain;\n";
const WYE_WEB_ONLY: &str =
    include_str!("../../../../../../data/applications/dev.soldunov.wye.desktop");
const FIREFOX_PROFILE: &[u8] =
    b"[Desktop Entry]\nType=Application\nName=Work\nExec=firefox -P Work %u\n";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Unset,
    RoundTrip,
    OptOut,
    WebTakeover,
}

struct Case<'a> {
    name: &'a str,
    operation: Operation,
    running: &'a str,
    files: &'a [(&'a str, &'a str, &'a str)],
    managed: &'a [&'a str],
    previous: Option<&'a str>,
    preserved: bool,
    advertised: Option<&'a str>,
    extra: &'a [(&'a str, &'a [u8])],
    dangling: Option<&'a str>,
    expected: &'a [(&'a str, &'a str, &'a str)],
    written: &'a [(&'a str, &'a str, &'a str)],
    refused: bool,
}

impl Case<'_> {
    const UNSET: Self = Self {
        name: "",
        operation: Operation::Unset,
        running: "KDE",
        files: &[],
        managed: &[],
        previous: None,
        preserved: false,
        advertised: None,
        extra: &[],
        dangling: None,
        expected: &[],
        written: &[],
        refused: false,
    };

    /// Installs this case's MIME lists and state and checks the published
    /// winners using the normal XDG resolver. Returns a diagnostic on mismatch.
    fn check(&self) -> Result<(), String> {
        let mut fx = desktop("");
        fx.xdg = session(&fx.xdg, self.running);
        fx.system_entry("forwarder.desktop", FORWARDER);
        if let Some(names) = self.advertised {
            fx.write(
                "sys/wayland-sessions/ubuntu.desktop",
                &format!(
                    "[Desktop Entry]\nName=Test session\nExec=session\nDesktopNames={names}\n"
                ),
            );
        }
        let mut lists = std::collections::BTreeMap::new();
        for &(path, mime, names) in self.files {
            let ids = names.split(';').map(id).collect::<Vec<_>>();
            let value = ids
                .iter()
                .map(DesktopId::as_str)
                .collect::<Vec<_>>()
                .join(";");
            let text = lists
                .entry(path)
                .or_insert_with(|| "[Default Applications]\n".to_owned());
            writeln!(text, "{mime}={value}").unwrap();
        }
        for (&file, text) in &lists {
            fx.write(file, text);
        }
        for &(file, bytes) in self.extra {
            let path = fx.path(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        if let Some(path) = self.dangling {
            symlink(fx.path("absent.list"), fx.path(path)).unwrap();
        }
        let modes: Vec<_> = self
            .managed
            .iter()
            .map(|file| {
                let path = fx.path(file);
                let mode = fs::metadata(&path).unwrap().permissions();
                let mut readonly = mode.clone();
                readonly.set_readonly(true);
                fs::set_permissions(&path, readonly).unwrap();
                (path, mode)
            })
            .collect();
        let result = self.check_operation(&fx, &lists);
        for (path, mode) in modes {
            fs::set_permissions(path, mode).unwrap();
        }
        result
    }

    /// Runs this case's operation in the fixture, comparing effective winners
    /// before and after and checking any managed files against their inputs.
    fn check_operation(
        &self,
        fx: &Fixture,
        lists: &std::collections::BTreeMap<&str, String>,
    ) -> Result<(), String> {
        let path = state_path(fx);
        State {
            previous_default_browser: self.previous.map(id),
            default_browser_lists: if self.preserved {
                DefaultBrowserLists::Preserved
            } else {
                DefaultBrowserLists::Legacy
            },
            ..State::default()
        }
        .save(&path)
        .unwrap();

        if self.operation == Operation::RoundTrip {
            make_default(&fx.xdg, &path, false)
                .map_err(|error| format!("make default failed: {error}"))?;
        }
        let sessions: BTreeSet<_> = self.expected.iter().map(|(name, _, _)| *name).collect();
        let before: Vec<_> = sessions
            .into_iter()
            .chain(std::iter::once(self.running))
            .flat_map(|name| [HTTP, HTTPS, HTML_TYPES[0], HTML_TYPES[1]].map(|mime| (name, mime)))
            .map(|(name, mime)| (name, mime, default_for(&session(&fx.xdg, name), mime)))
            .collect();
        let result = match self.operation {
            Operation::Unset | Operation::RoundTrip => {
                stop_being_default(&fx.xdg, &path).map(|_| ())
            }
            Operation::OptOut => follow_html(&fx.xdg, &path, false).map(|_| ()),
            Operation::WebTakeover => make_default(&fx.xdg, &path, false),
        };
        if result.is_err() != self.refused {
            return Err(format!("expected refusal={}, got {result:?}", self.refused));
        }
        for (name, mime, old) in before {
            let actual = default_for(&session(&fx.xdg, name), mime);
            self.check_winner(name, mime, old.as_ref(), actual.as_ref())?;
        }
        for &(name, mime, app) in self.expected {
            let actual = default_for(&session(&fx.xdg, name), mime);
            if actual != Some(id(app)) {
                return Err(format!("{name} {mime} expected {app}, got {actual:?}"));
            }
        }
        for &(file, mime, app) in self.written {
            let text = fs::read_to_string(fx.path(file)).map_err(|error| error.to_string())?;
            if added::first_listed(&text, DEFAULTS_GROUP, mime, &|_| true) != Some(id(app)) {
                return Err(format!("{file} does not name {app} first for {mime}"));
            }
        }
        for file in lists
            .keys()
            .filter(|file| self.refused || self.managed.contains(file))
        {
            if fs::read_to_string(fx.path(file)).unwrap() != lists[file] {
                return Err(format!("{file} was modified"));
            }
        }
        Ok(())
    }

    /// Checks the effective handlers `old` and `actual` for `mime` in the
    /// named session against the case's preservation and Unset requirements.
    fn check_winner(
        &self,
        name: &str,
        mime: &str,
        old: Option<&DesktopId>,
        actual: Option<&DesktopId>,
    ) -> Result<(), String> {
        let unchanged = self.refused
            || (self.operation == Operation::OptOut && !HTML_TYPES.contains(&mime))
            || ((self.operation != Operation::WebTakeover || HTML_TYPES.contains(&mime))
                && old.is_some_and(|app| *app != wye()));
        if unchanged && actual != old {
            return Err(format!("{name} {mime} changed from {old:?} to {actual:?}"));
        }
        if matches!(self.operation, Operation::Unset | Operation::RoundTrip)
            && !self.refused
            && actual == Some(&wye())
        {
            return Err(format!("{name} still hands {mime} to Wye"));
        }
        Ok(())
    }
}

#[test]
fn def_05_and_def_07_resolver_hand_back_cases() {
    check_cases(&[
        Case {
            name: "FA5-C01 Sway keeps its inherited profile without an association",
            running: "sway",
            files: &[(MIMEAPPS_FILE, HTTPS, WYE), (SYSTEM, HTTPS, "work")],
            extra: &[("sys/applications/work.desktop", FIREFOX_PROFILE)],
            previous: Some("firefox"),
            preserved: true,
            expected: &[("sway", HTTPS, "work"), ("", HTTPS, "work")],
            ..Case::UNSET
        },
        Case {
            name: "FA5-C02 Sway restores an explicitly listed profile without an association",
            running: "sway",
            files: &[(MIMEAPPS_FILE, HTTPS, "dev.soldunov.wye;work")],
            extra: &[("sys/applications/work.desktop", FIREFOX_PROFILE)],
            previous: Some("work"),
            expected: &[("sway", HTTPS, "work")],
            ..Case::UNSET
        },
        Case {
            name: "FA5-X01 the system KDE default for Wye remains an offer after cleanup",
            files: &[(KDE, HTML_TYPES[0], "dev.soldunov.wye;firefox")],
            managed: &[KDE],
            extra: &[
                ("sys/applications/dev.soldunov.wye.desktop", WYE_WEB_ONLY.as_bytes()),
                (MIMEAPPS_FILE, b"[Added Associations]\ntext/html=dev.soldunov.wye.desktop;\n"),
            ],
            expected: &[("KDE", HTML_TYPES[0], "firefox")],
            written: &[(MIMEAPPS_FILE, HTML_TYPES[0], "firefox")],
            ..Case::UNSET
        },
        Case {
            name: "FA5-X02 GNOME round trip restores the profile launcher",
            operation: Operation::RoundTrip,
            running: "GNOME",
            files: &[(MIMEAPPS_FILE, HTTP, "work"), (MIMEAPPS_FILE, HTTPS, "work")],
            extra: &[("sys/applications/work.desktop", FIREFOX_PROFILE)],
            expected: &[("GNOME", HTTP, "work"), ("GNOME", HTTPS, "work")],
            ..Case::UNSET
        },
        Case {
            name: "FA5-X03 lower removals cannot veto the user desktop entry",
            files: &[(USER_KDE, HTTPS, WYE)],
            extra: &[
                (
                    "home/.local/share/applications/firefox.desktop",
                    b"[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\nMimeType=x-scheme-handler/https;\n",
                ),
                (
                    "sys/applications/mimeapps.list",
                    b"[Removed Associations]\nx-scheme-handler/https=firefox.desktop;\n",
                ),
            ],
            previous: Some("firefox"),
            expected: &[("KDE", HTTPS, "firefox")],
            ..Case::UNSET
        },
    ]);
}

/// Returns the fixture's XDG paths with the desktop order named by `order`.
fn session(xdg: &XdgDirs, order: &str) -> XdgDirs {
    XdgDirs {
        current_desktops: order
            .split(':')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect(),
        ..xdg.clone()
    }
}

#[test]
fn def_05_reports_a_recorded_handler_removed_at_the_entry_layer() {
    let mut fx = desktop("");
    fx.xdg = session(&fx.xdg, "KDE");
    let current = "[Default Applications]\nx-scheme-handler/https=dev.soldunov.wye.desktop;\n";
    let user_list = fx.write(USER_KDE, current);
    fx.write(
        SYSTEM_DATA,
        "[Removed Associations]\nx-scheme-handler/https=firefox.desktop;\n",
    );
    State {
        previous_default_browser: Some(id("firefox")),
        ..State::default()
    }
    .save(&state_path(&fx))
    .unwrap();
    assert!(matches!(
        stop_being_default(&fx.xdg, &state_path(&fx)),
        Err(ChangeError::PreviousUnsupported(app, mime)) if app == id("firefox") && mime == HTTPS
    ));
    assert_eq!(fs::read_to_string(user_list).unwrap(), current);
}

#[test]
fn def_05_reports_the_restored_kde_offer_instead_of_the_lower_default() {
    let mut fx = desktop(concat!(
        "[Default Applications]\nx-scheme-handler/https=dev.soldunov.wye.desktop;\n",
        "[Added Associations]\nx-scheme-handler/https=firefox.desktop;\n",
    ));
    fx.xdg = session(&fx.xdg, "KDE");
    fx.write(
        SYSTEM,
        "[Default Applications]\nx-scheme-handler/https=chromium.desktop;\n",
    );
    let path = state_path(&fx);
    assert!(matches!(
        stop_being_default(&fx.xdg, &path).unwrap(),
        Released::Restored { browser: Some(browser) } if browser == id("firefox")
    ));
    assert_eq!(
        State::load(&path).unwrap().kept_default,
        Some(id("firefox"))
    );
}

#[test]
fn def_05_mime_planner_preserves_real_session_choices() {
    let cases: Vec<_> = a3_cases()
        .into_iter()
        .chain(composite_cases())
        .chain(writable_layer_cases())
        .collect();
    check_cases(&cases);
}

#[test]
fn def_05_and_def_07_final_hand_back_cases() {
    check_cases(&[
        Case {
            name: "FA4-C01 remembered browser overrides system Wye",
            files: &[(KDE, HTTPS, WYE), (SYSTEM, HTTPS, "chromium")],
            previous: Some("firefox"),
            preserved: true,
            expected: &[("KDE", HTTPS, "firefox"), ("", HTTPS, "chromium")],
            ..Case::UNSET
        },
        Case {
            name: "FA4-C02 advertised session without DesktopNames",
            files: &[
                (KDE, HTTPS, "dev.soldunov.wye;firefox"),
                (SYSTEM_DATA, HTTPS, "chromium"),
            ],
            extra: &[(
                "sys/wayland-sessions/custom.desktop",
                b"[Desktop Entry]\nName=Custom\nExec=session\n",
            )],
            expected: &[("KDE", HTTPS, "firefox"), ("", HTTPS, "chromium")],
            ..Case::UNSET
        },
        Case {
            name: "FA4-X01 standalone startx without XDG_CURRENT_DESKTOP",
            files: &[
                (KDE, HTTPS, "dev.soldunov.wye;chromium"),
                (SYSTEM, HTTPS, "firefox"),
            ],
            expected: &[("KDE", HTTPS, "chromium"), ("", HTTPS, "firefox")],
            ..Case::UNSET
        },
        Case {
            name: "FA4-X02 a fresh Plasma override needs an associated HTML handler",
            files: &[(KDE, HTML_TYPES[0], "dev.soldunov.wye;kate;firefox")],
            extra: &[
                ("sys/applications/dev.soldunov.wye.desktop", WYE_WEB_ONLY.as_bytes()),
                (
                    SYSTEM,
                    b"[Added Associations]\ntext/html=dev.soldunov.wye.desktop;\n",
                ),
                ("sys/applications/kate.desktop", KATE_PLAIN_TEXT),
                (
                    "sys/applications/firefox.desktop",
                    b"[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\nMimeType=text/html;\n",
                ),
            ],
            expected: &[("KDE", HTML_TYPES[0], "firefox")],
            ..Case::UNSET
        },
        Case {
            name: "DEF-07 explicit HTML association allows a listed replacement",
            files: &[(KDE, HTML_TYPES[0], "dev.soldunov.wye;firefox;kate")],
            extra: &[
                (
                    SYSTEM,
                    b"[Added Associations]\ntext/html=dev.soldunov.wye.desktop;kate.desktop;\n",
                ),
                (
                    MIMEAPPS_FILE,
                    b"[Removed Associations]\ntext/html=firefox.desktop;\n",
                ),
                ("sys/applications/kate.desktop", KATE_PLAIN_TEXT),
            ],
            expected: &[("KDE", HTML_TYPES[0], "kate")],
            ..Case::UNSET
        },
        Case {
            name: "DEF-07 refuses if the only HTML replacements are hidden or unassociated",
            files: &[(KDE, HTML_TYPES[0], "dev.soldunov.wye;firefox;kate")],
            extra: &[
                (
                    SYSTEM,
                    b"[Added Associations]\ntext/html=dev.soldunov.wye.desktop;firefox.desktop;\n",
                ),
                (
                    "home/.local/share/applications/firefox.desktop",
                    b"[Desktop Entry]\nType=Application\nHidden=true\n",
                ),
                ("sys/applications/kate.desktop", KATE_PLAIN_TEXT),
            ],
            expected: &[("KDE", HTML_TYPES[0], WYE)],
            refused: true,
            ..Case::UNSET
        },
        Case {
            name: "FA4-X03 invalid UTF-8 session descriptor",
            operation: Operation::WebTakeover,
            running: "GNOME",
            files: &[(MIMEAPPS_FILE, HTTP, "firefox"), (MIMEAPPS_FILE, HTTPS, "firefox")],
            extra: &[("home/.local/share/wayland-sessions/old.desktop", b"\xff")],
            expected: &[("GNOME", HTTP, WYE), ("GNOME", HTTPS, WYE)],
            ..Case::UNSET
        },
    ]);
}

#[test]
fn def_07_refuses_to_leave_an_inherited_html_offer_on_wye() {
    let user = "[Added Associations]\ntext/html=dev.soldunov.wye.desktop;\n";
    let mut fx = desktop(user);
    fx.xdg = session(&fx.xdg, "KDE");
    fx.system_entry(WYE_DESKTOP_ID, WYE_WEB_ONLY);
    let system = "[Default Applications]\ntext/html=dev.soldunov.wye.desktop;\n";
    let system_list = fx.write(KDE, system);

    assert!(matches!(
        stop_being_default(&fx.xdg, &state_path(&fx)),
        Err(ChangeError::Files(DefaultBrowserError::Managed { path })) if path == system_list
    ));
    assert_eq!(mimeapps(&fx), user);
    assert_eq!(fs::read_to_string(system_list).unwrap(), system);
}

#[test]
fn def_05_shared_placement_bypasses_an_unusable_desktop_path() {
    let long_name = "d".repeat(256);
    check_cases(&[Case {
        name: "I3 a generic data-home list satisfies both lookup orders",
        running: "",
        advertised: Some(&long_name),
        files: &[
            (MIMEAPPS_FILE, "image/png", "kate"),
            (SYSTEM_DATA, HTTPS, "dev.soldunov.wye;firefox"),
        ],
        managed: &[MIMEAPPS_FILE],
        expected: &[("", HTTPS, "firefox"), (&long_name, HTTPS, "firefox")],
        ..Case::UNSET
    }]);
}

#[test]
fn def_05_refuses_an_impossible_hand_back_without_exhaustive_search() {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let paths: Vec<_> = (0..16)
            .map(|index| format!("sys/applications/d{index:02}-mimeapps.list"))
            .collect();
        let files: Vec<_> = paths
            .iter()
            .map(|path| (path.as_str(), HTTPS, "dev.soldunov.wye;firefox"))
            .chain([
                (MIMEAPPS_FILE, "image/png", "kate"),
                (
                    "home/.local/share/applications/mimeapps.list",
                    "image/png",
                    "kate",
                ),
                ("home/.config/zzz-mimeapps.list", "image/png", "kate"),
                (
                    "etc/xdg/zzz-mimeapps.list",
                    HTTPS,
                    "dev.soldunov.wye;firefox",
                ),
            ])
            .collect();
        send.send(
            Case {
                name: "FA4-X04 sixteen independent repairs and one impossible target",
                running: "d00",
                files: &files,
                managed: &[
                    MIMEAPPS_FILE,
                    "home/.local/share/applications/mimeapps.list",
                    "home/.config/zzz-mimeapps.list",
                ],
                expected: &[("d00", HTTPS, WYE), ("zzz", HTTPS, WYE)],
                refused: true,
                ..Case::UNSET
            }
            .check(),
        )
        .unwrap();
    });
    let result = receive.recv_timeout(std::time::Duration::from_secs(10));
    assert_eq!(result, Ok(Ok(())), "FA4-X04");
}

/// Returns the three audit regressions that fail on the root revision.
fn a3_cases() -> [Case<'static>; 3] {
    [
        Case {
            name: "FA3-C01 system-only KDE and GNOME lists",
            files: &[
                (KDE, HTTPS, WYE),
                (GNOME, HTTPS, "forwarder;firefox"),
                (SYSTEM, HTTPS, "firefox"),
            ],
            expected: &[("KDE", HTTPS, "firefox"), ("GNOME", HTTPS, "forwarder")],
            ..Case::UNSET
        },
        Case {
            name: "FA3-X01 legacy record is ineligible in GNOME",
            files: &[
                (MIMEAPPS_FILE, HTTPS, WYE),
                (SYSTEM_DATA, HTTPS, "chromium"),
                (USER_DATA_GNOME, HTTPS, "chromium"),
            ],
            previous: Some("firefox"),
            expected: &[("KDE", HTTPS, "firefox"), ("GNOME", HTTPS, "chromium")],
            ..Case::UNSET
        },
        Case {
            name: "FA3-X02 hand back to the browser behind GNOME's forwarder",
            files: &[
                (MIMEAPPS_FILE, HTTPS, WYE),
                (USER_DATA_GNOME, HTTPS, "forwarder;chromium"),
            ],
            previous: Some("firefox"),
            preserved: true,
            expected: &[("KDE", HTTPS, "firefox"), ("GNOME", HTTPS, "chromium")],
            ..Case::UNSET
        },
    ]
}

/// Returns the earlier composite cases, plus a case with no writable protection.
fn composite_cases() -> [Case<'static>; 3] {
    let composite = &[
        ("etc/xdg/ubuntu-mimeapps.list", HTTPS, "firefox"),
        (GNOME, HTTPS, WYE),
        (SYSTEM, HTTPS, "chromium"),
    ];
    [
        Case {
            name: "FA-X02 running composite",
            running: "Ubuntu:GNOME",
            files: composite,
            expected: &[
                ("Ubuntu:GNOME", HTTPS, "firefox"),
                ("GNOME", HTTPS, "chromium"),
            ],
            ..Case::UNSET
        },
        Case {
            name: "FA-X02 advertised inactive composite",
            files: composite,
            advertised: Some("Ubuntu;GNOME;"),
            expected: &[
                ("KDE", HTTPS, "chromium"),
                ("Ubuntu:GNOME", HTTPS, "firefox"),
                ("GNOME", HTTPS, "chromium"),
            ],
            ..Case::UNSET
        },
        Case {
            name: "FA-X02 refuses when the user Ubuntu list is managed",
            files: &[
                ("etc/xdg/ubuntu-mimeapps.list", HTTPS, "firefox"),
                (GNOME, HTTPS, WYE),
                (SYSTEM, HTTPS, "chromium"),
                (USER_UBUNTU, HTML_TYPES[0], "kate"),
            ],
            advertised: Some("Ubuntu:GNOME"),
            managed: &[USER_UBUNTU],
            expected: &[("Ubuntu:GNOME", HTTPS, "firefox"), ("GNOME", HTTPS, WYE)],
            refused: true,
            ..Case::UNSET
        },
    ]
}

/// Returns the fixtures that require a particular reachable user layer.
fn writable_layer_cases() -> [Case<'static>; 6] {
    [
        Case {
            name: "FA2-X01 writable generic list below an unrelated forwarder",
            files: &[
                (KDE, HTTPS, WYE),
                (USER_GNOME, HTTPS, "forwarder;firefox"),
                (USER_KDE, HTML_TYPES[0], "kate"),
                (SYSTEM, HTTPS, "firefox"),
            ],
            managed: &[USER_KDE],
            expected: &[("KDE", HTTPS, "firefox"), ("GNOME", HTTPS, "forwarder")],
            ..Case::UNSET
        },
        Case {
            name: "I1 advertised standalone without its own MIME list",
            files: &[
                (KDE, HTTPS, "firefox"),
                (SYSTEM, HTTPS, "dev.soldunov.wye;chromium"),
            ],
            advertised: Some("XFCE;"),
            expected: &[("KDE", HTTPS, "firefox"), ("XFCE", HTTPS, "chromium")],
            ..Case::UNSET
        },
        Case {
            name: "I1 HTML override for a system list",
            files: &[
                (GNOME, HTML_TYPES[0], WYE),
                (KDE, HTML_TYPES[0], "chromium"),
                (SYSTEM_DATA, HTML_TYPES[0], "firefox"),
            ],
            expected: &[
                ("KDE", HTML_TYPES[0], "chromium"),
                ("GNOME", HTML_TYPES[0], "firefox"),
            ],
            ..Case::UNSET
        },
        Case {
            name: "I3 a dangling preferred list leaves the data-home candidate",
            files: &[(SYSTEM_DATA, HTTPS, "dev.soldunov.wye;firefox")],
            managed: &[MIMEAPPS_FILE],
            dangling: Some(USER_KDE),
            expected: &[("KDE", HTTPS, "firefox")],
            ..Case::UNSET
        },
        Case {
            name: "DEF-05 full Unset reports a managed user list",
            running: "GNOME",
            files: &[
                (USER_DATA_GNOME, HTTPS, "dev.soldunov.wye;firefox"),
                (USER_DATA_GNOME, HTML_TYPES[0], "dev.soldunov.wye;chromium"),
            ],
            managed: &[USER_DATA_GNOME],
            expected: &[("GNOME", HTTPS, WYE), ("GNOME", HTML_TYPES[0], WYE)],
            refused: true,
            ..Case::UNSET
        },
        Case {
            name: "I3 staging uses data home if config home is managed",
            files: &[(SYSTEM_DATA, HTTPS, "dev.soldunov.wye;firefox")],
            managed: &["home/.config"],
            expected: &[("KDE", HTTPS, "firefox")],
            ..Case::UNSET
        },
    ]
}

#[test]
fn def_07_html_cleanup_preserves_real_session_choices() {
    let managed_fallback = &[
        (MIMEAPPS_FILE, HTML_TYPES[0], WYE),
        (USER_GNOME, HTML_TYPES[1], WYE),
        (USER_KDE, HTML_TYPES[0], "chromium"),
        (SYSTEM, HTTPS, "firefox"),
    ];
    let managed_cleanup = &[
        (MIMEAPPS_FILE, HTTPS, "firefox"),
        (KDE, HTML_TYPES[1], WYE),
        (USER_GNOME, HTML_TYPES[0], "dev.soldunov.wye;firefox"),
    ];
    let managed_directory = &[
        (MIMEAPPS_FILE, HTTPS, "firefox"),
        (USER_DATA_GNOME, HTML_TYPES[1], "dev.soldunov.wye;firefox"),
        (USER_GNOME, HTML_TYPES[0], "dev.soldunov.wye;firefox"),
    ];
    for operation in [Operation::OptOut, Operation::WebTakeover] {
        let web = if operation == Operation::OptOut {
            "firefox"
        } else {
            WYE
        };
        for (name, files, managed, kde) in [
            (
                "FA-X03 managed fallback",
                &managed_fallback[..],
                USER_GNOME,
                ("KDE", HTML_TYPES[0], "chromium"),
            ),
            (
                "FA-X03 managed cleanup",
                &managed_cleanup[..],
                KDE,
                ("KDE", HTML_TYPES[1], WYE),
            ),
            (
                "DEF-07 parent directory prevents atomic cleanup",
                &managed_directory[..],
                "home/.local/share/applications",
                ("GNOME", HTML_TYPES[1], WYE),
            ),
        ] {
            let expected = [
                ("GNOME", HTML_TYPES[0], "firefox"),
                ("GNOME", HTTPS, web),
                kde,
            ];
            let case = Case {
                name,
                operation,
                files,
                running: "GNOME",
                managed: &[managed],
                previous: Some("firefox"),
                expected: &expected,
                ..Case::UNSET
            };
            let result = case.check();
            assert!(result.is_ok(), "{name}: {result:?}");
        }
    }
}

/// Runs every supplied planner case and reports all mismatches together.
fn check_cases(cases: &[Case<'_>]) {
    let errors: Vec<_> = cases
        .iter()
        .filter_map(|case| {
            case.check()
                .err()
                .map(|error| format!("{}: {error}", case.name))
        })
        .collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
