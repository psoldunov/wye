//! The app chooser (DLG-APP-01 to DLG-APP-04): which rows the sheet lists
//! for a search, and the target a chosen app becomes.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};
use wye_api::apps::{AppInfo, AppList};
use wye_api::targets::{TargetInfo, TargetKind};
use wye_api::{Packaging, TargetCapabilities};

use crate::icons::Icons;

/// What the file name of a desktop entry ends in.
const DESKTOP_SUFFIX: &str = ".desktop";
/// "Recent Sources" (DLG-APP-02).
const RECENT_HEADER: &str = "Recent Sources";
/// "Browsers" (DLG-APP-02).
const BROWSERS_HEADER: &str = "Browsers";
/// "All Apps" (DLG-APP-02).
const ALL_HEADER: &str = "All Apps";

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RowKind {
    Header,
    App,
}

/// One row of the sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub kind: RowKind,
    /// The header text, or the app's name.
    pub label: String,
    /// The desktop ID; empty for a header.
    pub id: String,
    pub icon: String,
    /// "Flatpak" or "Snap", dimmed after the name (DLG-APP-02).
    pub packaging: String,
    pub is_browser: bool,
}

impl Row {
    fn header(label: &str) -> Self {
        Self {
            kind: RowKind::Header,
            label: label.to_owned(),
            id: String::new(),
            icon: String::new(),
            packaging: String::new(),
            is_browser: false,
        }
    }

    /// The row of `app`.
    fn app(app: &AppInfo, icons: Icons) -> Self {
        Self {
            kind: RowKind::App,
            label: app.name.clone(),
            id: app.id.clone(),
            icon: icons.source(app.icon.as_deref()),
            packaging: match app.packaging {
                Some(Packaging::Flatpak) => "Flatpak".to_owned(),
                Some(Packaging::Snap) => "Snap".to_owned(),
                Some(Packaging::Native) | None => String::new(),
            },
            is_browser: app.is_browser,
        }
    }
}

/// Whether `app` matches the search: its name, generic name, desktop ID or
/// a keyword contains every word of `search`, ignoring case (DLG-APP-01).
fn matches(app: &AppInfo, search: &str) -> bool {
    let haystack: Vec<String> = [
        Some(app.name.as_str()),
        app.generic_name.as_deref(),
        Some(app.id.as_str()),
    ]
    .into_iter()
    .flatten()
    .chain(app.keywords.iter().map(String::as_str))
    .map(str::to_lowercase)
    .collect();
    search
        .split_whitespace()
        .map(str::to_lowercase)
        .all(|word| haystack.iter().any(|text| text.contains(&word)))
}

fn by_name(apps: &mut [&AppInfo]) {
    apps.sort_by_key(|app| app.name.to_lowercase());
}

/// The rows for `search` (DLG-APP-01, DLG-APP-02): Recent Sources (only
/// when `recent` is set, choosing source apps), Browsers, All Apps. An app
/// is listed once, in the first section that has it. Empty sections have no
/// header.
#[must_use]
pub fn rows(list: &AppList, search: &str, recent: bool, icons: Icons) -> Vec<Row> {
    let found: Vec<&AppInfo> = list
        .apps
        .iter()
        .filter(|app| matches(app, search))
        .collect();
    let recent_apps: Vec<&AppInfo> = if recent {
        list.recent_sources
            .iter()
            .filter_map(|id| found.iter().copied().find(|app| app.id == *id))
            .collect()
    } else {
        Vec::new()
    };
    let is_recent = |app: &&AppInfo| recent_apps.iter().any(|r| r.id == app.id);
    let mut browsers: Vec<&AppInfo> = found
        .iter()
        .copied()
        .filter(|a| a.is_browser)
        .filter(|a| !is_recent(a))
        .collect();
    let mut others: Vec<&AppInfo> = found
        .iter()
        .copied()
        .filter(|a| !a.is_browser)
        .filter(|a| !is_recent(a))
        .collect();
    by_name(&mut browsers);
    by_name(&mut others);
    [
        (RECENT_HEADER, recent_apps),
        (BROWSERS_HEADER, browsers),
        (ALL_HEADER, others),
    ]
    .into_iter()
    .filter(|(_, apps)| !apps.is_empty())
    .flat_map(|(header, apps)| {
        std::iter::once(Row::header(header)).chain(apps.into_iter().map(|app| Row::app(app, icons)))
    })
    .collect()
}

/// The target a chosen app becomes (TGT-06): a browser is an app target,
/// any other app a custom one.
#[must_use]
pub fn target_for(app: &AppInfo) -> Value {
    if app.is_browser {
        json!({"app": app.id})
    } else {
        json!({"custom": app.id})
    }
}

/// The app of `list` that the desktop file at `path` installs: the one the
/// service reads its entry from, as written or with links resolved (a Nix
/// profile or a Flatpak export links its entries). `None` for any other file,
/// a copy with an installed name included.
fn installed_at<'a>(path: &Path, list: &'a AppList) -> Option<&'a AppInfo> {
    let sources = || {
        list.apps
            .iter()
            .filter_map(|app| Some((app, Path::new(app.desktop_file.as_deref()?))))
    };
    sources()
        .find(|(_, file)| *file == path)
        .or_else(|| {
            let real = path.canonicalize().ok()?;
            sources().find(|(_, file)| file.canonicalize().is_ok_and(|found| found == real))
        })
        .map(|(app, _)| app)
}

fn chosen(target: Value, kind: TargetKind, name: String, icon: Option<String>) -> TargetInfo {
    TargetInfo {
        target,
        kind,
        name,
        short_name: None,
        icon,
        badge: None,
        browser: None,
        capabilities: TargetCapabilities::default(),
        packaging: None,
        missing: false,
    }
}

/// How the service would list the app just chosen (TGT-01, TGT-06), so its
/// row has a name and an icon before the service lists it.
#[must_use]
pub fn chosen_info(app: &AppInfo) -> TargetInfo {
    let kind = if app.is_browser {
        TargetKind::App
    } else {
        TargetKind::Custom
    };
    TargetInfo {
        packaging: app.packaging,
        ..chosen(target_for(app), kind, app.name.clone(), app.icon.clone())
    }
}

/// Why "Browse…" refused a file (DLG-APP-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A `.desktop` file that installs no listed app, which a target cannot
    /// name.
    NotInstalled,
    /// A program file that is not one the system can run: launching it later
    /// would fail.
    NotExecutable,
}

/// Whether `file` is a regular file with an execute bit set.
fn is_executable(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// How the file at `path` picked with "Browse…" is shown (DLG-APP-04,
/// TGT-06), with the target it becomes: a `.desktop` file takes the ID, name
/// and icon of the app in `list` it installs, an executable its path, its
/// file name and no icon, as the service lists it.
///
/// `source` is for a source-app condition (RUL-16): the matcher compares the
/// resolved program's file name, falling back to the picked name.
/// `None` for an empty path; [`Refusal`] for a `.desktop` file that installs
/// no listed app and a program file that cannot be executed.
#[must_use]
pub fn browse_info(
    path: &str,
    list: &AppList,
    source: bool,
) -> Option<Result<TargetInfo, Refusal>> {
    let path = path.trim();
    let file = Path::new(path);
    let name = file.file_name()?.to_string_lossy().into_owned();
    if !name.ends_with(DESKTOP_SUFFIX) {
        if !is_executable(file) {
            return Some(Err(Refusal::NotExecutable));
        }
        let name = if source {
            file.canonicalize()
                .ok()
                .and_then(|resolved| Some(resolved.file_name()?.to_string_lossy().into_owned()))
                .unwrap_or(name)
        } else {
            name
        };
        let program = if source { name.as_str() } else { path };
        return Some(Ok(chosen(
            json!({"custom": program}),
            TargetKind::Custom,
            name.clone(),
            None,
        )));
    }
    let Some(app) = installed_at(file, list) else {
        return Some(Err(Refusal::NotInstalled));
    };
    Some(Ok(TargetInfo {
        packaging: app.packaging,
        ..chosen(
            json!({"custom": app.id}),
            TargetKind::Custom,
            app.name.clone(),
            app.icon.clone(),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::TEST_ICONS;

    fn app(id: &str, name: &str, browser: bool) -> AppInfo {
        AppInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            is_browser: browser,
            ..AppInfo::default()
        }
    }

    fn list() -> AppList {
        AppList {
            apps: vec![
                AppInfo {
                    keywords: vec!["chat".to_owned()],
                    packaging: Some(Packaging::Flatpak),
                    ..app("com.discordapp.Discord.desktop", "Discord", false)
                },
                app("firefox.desktop", "Firefox", true),
                app("slack.desktop", "Slack", false),
                app("thunderbird.desktop", "Thunderbird", false),
                app("chrome.desktop", "Chrome", true),
            ],
            recent_sources: vec!["slack.desktop".to_owned(), "thunderbird.desktop".to_owned()],
        }
    }

    fn shape(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| match row.kind {
                RowKind::Header => format!("# {}", row.label),
                RowKind::App => row.label.clone(),
            })
            .collect()
    }

    #[test]
    fn a_target_chooser_has_browsers_then_all_apps() {
        // DLG-APP-02: no Recent Sources for a target
        let rows = rows(&list(), "", false, TEST_ICONS);
        assert_eq!(
            shape(&rows),
            [
                "# Browsers",
                "Chrome",
                "Firefox",
                "# All Apps",
                "Discord",
                "Slack",
                "Thunderbird"
            ]
        );
    }

    #[test]
    fn source_apps_start_with_recent_sources_in_order() {
        // DLG-APP-02: most recent first, listed once
        let rows = rows(&list(), "", true, TEST_ICONS);
        assert_eq!(
            shape(&rows),
            [
                "# Recent Sources",
                "Slack",
                "Thunderbird",
                "# Browsers",
                "Chrome",
                "Firefox",
                "# All Apps",
                "Discord"
            ]
        );
    }

    #[test]
    fn search_filters_by_name_id_and_keywords() {
        // DLG-APP-01
        assert_eq!(
            shape(&rows(&list(), "fire", false, TEST_ICONS)),
            ["# Browsers", "Firefox"]
        );
        assert_eq!(
            shape(&rows(&list(), "discordapp", false, TEST_ICONS)),
            ["# All Apps", "Discord"]
        );
        assert_eq!(
            shape(&rows(&list(), "CHAT", false, TEST_ICONS)),
            ["# All Apps", "Discord"]
        );
        assert_eq!(rows(&list(), "zzz", false, TEST_ICONS), [] as [Row; 0]);
    }

    #[test]
    fn every_word_of_the_search_must_match() {
        assert_eq!(
            shape(&rows(&list(), "chat disc", false, TEST_ICONS)),
            ["# All Apps", "Discord"]
        );
        assert_eq!(
            rows(&list(), "chat slack", false, TEST_ICONS),
            [] as [Row; 0]
        );
    }

    #[test]
    fn packaging_shows_as_a_badge() {
        // DLG-APP-02
        assert_eq!(
            rows(&list(), "discord", false, TEST_ICONS)[1].packaging,
            "Flatpak"
        );
        assert_eq!(rows(&list(), "slack", false, TEST_ICONS)[1].packaging, "");
    }

    #[test]
    fn a_chosen_browser_is_an_app_target_and_another_app_a_custom_one() {
        // TGT-06
        let apps = list().apps;
        assert_eq!(target_for(&apps[1]), json!({"app": "firefox.desktop"}));
        assert_eq!(target_for(&apps[2]), json!({"custom": "slack.desktop"}));
    }

    #[test]
    fn dlg_app_04_browse_takes_the_id_of_the_installed_file_only() {
        let list = AppList {
            apps: vec![AppInfo {
                desktop_file: Some("/usr/share/applications/sub/ok.desktop".to_owned()),
                ..app("sub-ok.desktop", "Nested", false)
            }],
            ..AppList::default()
        };
        let target = |path: &str| {
            browse_info(path, &list, false)
                .and_then(Result::ok)
                .map(|info| info.target)
        };
        assert_eq!(
            target("/usr/share/applications/sub/ok.desktop"),
            Some(json!({"custom": "sub-ok.desktop"}))
        );
        assert_eq!(
            browse_info("/home/a/Downloads/ok.desktop", &list, false),
            Some(Err(Refusal::NotInstalled))
        );
        assert_eq!(
            browse_info("/home/a/Downloads/sub-ok.desktop", &list, false),
            Some(Err(Refusal::NotInstalled))
        );
        assert_eq!(target("  "), None);
    }

    #[test]
    fn dlg_app_04_browse_follows_links_to_the_installed_file() {
        let dir = std::env::temp_dir().join(format!("wye-chooser-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let (real, link) = (dir.join("real.desktop"), dir.join("link.desktop"));
        std::fs::write(&real, "").expect("written");
        std::os::unix::fs::symlink(&real, &link).expect("linked");
        let list = AppList {
            apps: vec![AppInfo {
                desktop_file: link.to_str().map(str::to_owned),
                ..app("link.desktop", "Linked", false)
            }],
            ..AppList::default()
        };
        let chosen = browse_info(real.to_str().expect("UTF-8"), &list, false)
            .and_then(Result::ok)
            .map(|info| info.target);
        std::fs::remove_dir_all(&dir).expect("removed");
        assert_eq!(chosen, Some(json!({"custom": "link.desktop"})));
    }

    #[test]
    fn a_chosen_app_is_listed_as_the_service_would() {
        // TGT-06: a browser is an app target, any other app a custom one
        let apps = AppList {
            apps: vec![AppInfo {
                icon: Some("discord".to_owned()),
                packaging: Some(Packaging::Flatpak),
                ..app("discord.desktop", "Discord", false)
            }],
            ..AppList::default()
        };
        let info = chosen_info(&apps.apps[0]);
        assert_eq!(info.target, json!({"custom": "discord.desktop"}));
        assert_eq!(info.kind, TargetKind::Custom);
        assert_eq!(
            (info.name.as_str(), info.icon.as_deref(), info.packaging),
            ("Discord", Some("discord"), Some(Packaging::Flatpak))
        );
        assert!(!info.missing);
        let browser = chosen_info(&app("firefox.desktop", "Firefox", true));
        assert_eq!(browser.target, json!({"app": "firefox.desktop"}));
        assert_eq!(browser.kind, TargetKind::App);
    }

    /// A new empty directory for the test `name`, removed by the caller.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("wye-chooser-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// A file named `name` in `dir` with permission bits `mode`; its path.
    fn file(dir: &std::path::Path, name: &str, mode: u32) -> String {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").expect("a file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("a mode");
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn browse_labels_a_desktop_file_from_the_list_and_an_executable_by_its_name() {
        // DLG-APP-04, TGT-06
        let list = AppList {
            apps: vec![AppInfo {
                icon: Some("/icons/foo.png".to_owned()),
                desktop_file: Some("/usr/share/applications/foo.desktop".to_owned()),
                ..app("foo.desktop", "Foo", false)
            }],
            ..AppList::default()
        };
        let desktop = browse_info("/usr/share/applications/foo.desktop", &list, false)
            .and_then(Result::ok)
            .expect("known");
        assert_eq!(desktop.target, json!({"custom": "foo.desktop"}));
        assert_eq!(
            (desktop.name.as_str(), desktop.icon.as_deref()),
            ("Foo", Some("/icons/foo.png"))
        );
        let dir = scratch("exe");
        let path = file(&dir, "tool", 0o755);
        let exe = browse_info(&path, &list, false)
            .and_then(Result::ok)
            .expect("executable");
        assert_eq!(exe.target, json!({"custom": path}));
        assert_eq!((exe.name.as_str(), exe.icon.as_deref()), ("tool", None));
        assert_eq!(
            browse_info("/usr/share/applications/bar.desktop", &list, false),
            Some(Err(Refusal::NotInstalled))
        );
        assert_eq!(browse_info("  ", &list, false), None);
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    /// Browsing a symlink uses the probed executable name for source rules.
    #[test]
    fn rul_16_dlg_app_04_browse_resolves_source_program_links() {
        let dir = scratch("link");
        let real = file(&dir, "konsole", 0o755);
        let link = dir.join("x-terminal-emulator");
        std::os::unix::fs::symlink(real, &link).expect("linked");
        let path = link.to_str().expect("UTF-8");
        let list = AppList::default();
        let target = |source| {
            browse_info(path, &list, source)
                .and_then(Result::ok)
                .expect("executable")
                .target
        };
        assert_eq!(target(true), json!({"custom": "konsole"}));
        assert_eq!(target(false), json!({"custom": path}));
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn dlg_app_04_browse_refuses_a_program_that_cannot_run() {
        let dir = scratch("plain");
        let path = file(&dir, "download.AppImage", 0o644);
        let list = AppList::default();
        assert_eq!(
            browse_info(&path, &list, false),
            Some(Err(Refusal::NotExecutable))
        );
        let missing = dir.join("gone").to_string_lossy().into_owned();
        assert_eq!(
            browse_info(&missing, &list, false),
            Some(Err(Refusal::NotExecutable))
        );
        assert_eq!(
            browse_info(&dir.to_string_lossy(), &list, false),
            Some(Err(Refusal::NotExecutable)),
            "a directory is not a program"
        );
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn rul_16_a_source_app_is_the_program_s_file_name() {
        let dir = scratch("source");
        let path = file(&dir, "mail", 0o755);
        let list = AppList::default();
        let source = browse_info(&path, &list, true)
            .and_then(Result::ok)
            .expect("executable");
        assert_eq!(source.target, json!({"custom": "mail"}));
        std::fs::remove_dir_all(&dir).expect("removed");
    }
}
