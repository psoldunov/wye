use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::*;

const FORWARDER: &str = "[Desktop Entry]\nType=Application\nName=Forwarder\nExec=xdg-open %u\n";
const KDE: &str = "etc/xdg/kde-mimeapps.list";
const GNOME: &str = "etc/xdg/gnome-mimeapps.list";
const SYSTEM: &str = "etc/xdg/mimeapps.list";
const SYSTEM_DATA: &str = "sys/applications/mimeapps.list";
const USER_KDE: &str = "home/.config/kde-mimeapps.list";
const USER_GNOME: &str = "home/.config/gnome-mimeapps.list";
const USER_UBUNTU: &str = "home/.config/ubuntu-mimeapps.list";
const USER_DATA_GNOME: &str = "home/.local/share/applications/gnome-mimeapps.list";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Unset,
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
    dangling: Option<&'a str>,
    expected: &'a [(&'a str, &'a str, &'a str)],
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
        dangling: None,
        expected: &[],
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

        let sessions: BTreeSet<_> = self.expected.iter().map(|(name, _, _)| *name).collect();
        let before: Vec<_> = sessions
            .into_iter()
            .chain(std::iter::once(self.running))
            .flat_map(|name| [HTTP, HTTPS, HTML_TYPES[0], HTML_TYPES[1]].map(|mime| (name, mime)))
            .map(|(name, mime)| (name, mime, default_for(&session(&fx.xdg, name), mime)))
            .collect();
        let result = match self.operation {
            Operation::Unset => stop_being_default(&fx.xdg, &path).map(|_| ()),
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
        if self.operation == Operation::Unset && !self.refused && actual == Some(&wye()) {
            return Err(format!("{name} still hands {mime} to Wye"));
        }
        Ok(())
    }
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
fn def_05_mime_planner_preserves_real_session_choices() {
    let cases: Vec<_> = a3_cases()
        .into_iter()
        .chain(composite_cases())
        .chain(writable_layer_cases())
        .collect();
    check_cases(&cases);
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

/// Checks every row and reports all disagreements in the supplied test table.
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
