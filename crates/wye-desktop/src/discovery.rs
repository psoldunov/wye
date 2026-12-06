//! Finding installed apps and browsers (DISC-01, DISC-03 to DISC-07).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use wye_core::target_menu::{AppEntry, HandlerEntry, ProfileEntry, TargetCatalog};
use wye_core::{Availability, CustomApp, DesktopId, Target};

use crate::entry::{DesktopAction, DesktopEntry};
use crate::exec::ExecTemplate;
use crate::family::{self, BrowserFamily, Packaging};
use crate::loop_guard;
use crate::profiles::{self, Profile};
use crate::xdg::{self, Locale, XdgDirs};

/// How deep `applications` subdirectories are followed; guards against
/// symlink loops.
const MAX_DEPTH: usize = 8;

/// Hints that a desktop action opens a private window.
const PRIVATE_HINTS: &[&str] = &["private", "incognito", "inprivate"];

/// How Wye opens a private window for an app (DISC-05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivateMode {
    /// Run the desktop action with this ID.
    Action(String),
    /// Add this flag to the entry's `Exec`.
    Flag(&'static str),
}

/// A visible, launchable app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    pub entry: DesktopEntry,
    pub family: BrowserFamily,
    /// `MimeType` lists `x-scheme-handler/http` or `https`, and the app is
    /// launchable (see [`InstalledApp::is_launchable`]).
    pub handles_web: bool,
    /// `Exec` runs Wye or a generic opener such as `xdg-open`, which would
    /// send links straight back to Wye (DEF-06). Such an app is never a web
    /// handler, never available as a target and never launched.
    pub forwards_links: bool,
    /// Only web handlers get a private mode.
    pub private: Option<PrivateMode>,
    /// Only Chromium- and Firefox-family web handlers have profiles.
    pub profiles: Vec<Profile>,
    pub packaging: Packaging,
}

impl InstalledApp {
    /// Classifies `entry` and reads its profiles from the directories in
    /// `xdg`. Problems reading a profile store are appended to `warnings`.
    /// Only a web handler gets a browser family: a non-browser whose `Exec`
    /// happens to run a browser (a Chrome web-app shortcut, say) is not one.
    #[must_use]
    pub fn from_entry(entry: DesktopEntry, xdg: &XdgDirs, warnings: &mut Vec<String>) -> Self {
        Self::classify(entry, xdg, warnings).0
    }

    /// Classifies `entry` using `xdg`, appends profile errors to `warnings`,
    /// and returns the app and its launch refusal, if any (TGT-05, LAUNCH-01).
    fn classify(
        entry: DesktopEntry,
        xdg: &XdgDirs,
        warnings: &mut Vec<String>,
    ) -> (Self, Option<String>) {
        let exec = parse_exec(&entry);
        let forwards_links = exec
            .as_ref()
            .is_ok_and(|exec| loop_guard::runs_opener(&exec.words()));
        let handles_web = entry.handles_web() && !forwards_links && !entry.terminal && exec.is_ok();
        let family = if handles_web {
            family::detect_family(&entry.id, exec.as_ref().ok())
        } else {
            BrowserFamily::Other
        };
        let private = handles_web
            .then(|| private_mode(&entry.actions, family))
            .flatten();
        let profiles = if handles_web {
            read_profiles(&entry.id, family, xdg, warnings)
        } else {
            Vec::new()
        };
        let packaging = family::detect_packaging(&entry, exec.as_ref().ok());
        let refusal = if entry.terminal {
            Some("it runs in a terminal".to_owned())
        } else {
            exec.err()
        };
        let app = Self {
            entry,
            family,
            handles_web,
            forwards_links,
            private,
            profiles,
            packaging,
        };
        (app, refusal)
    }

    /// Whether the launcher accepts this app at all (TGT-05, LAUNCH-01):
    /// it does not forward links (DEF-06), does not run in a terminal and
    /// has an `Exec` line that parses.
    #[must_use]
    pub fn is_launchable(&self) -> bool {
        !self.forwards_links && !self.entry.terminal && parse_exec(&self.entry).is_ok()
    }

    #[must_use]
    pub fn id(&self) -> &DesktopId {
        &self.entry.id
    }

    /// The name to show for `locale` (DISC-03): the entry's localised `Name`.
    #[must_use]
    pub fn display_name(&self, locale: &Locale) -> String {
        self.entry.name_in(locale)
    }

    #[must_use]
    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }
}

/// Every visible app, keyed by desktop ID.
#[derive(Debug, Clone, Default)]
pub struct Inventory {
    apps: BTreeMap<DesktopId, InstalledApp>,
    search_path: Vec<PathBuf>,
    warnings: Vec<String>,
}

impl Inventory {
    /// Scans every `applications` directory, leaving out `exclude` (Wye's own
    /// entry, DISC-01).
    #[must_use]
    pub fn scan(xdg: &XdgDirs, exclude: &DesktopId) -> Self {
        let mut warnings = Vec::new();
        let mut apps = BTreeMap::new();
        for (id, path) in entry_files(xdg) {
            if &id == exclude {
                continue;
            }
            match DesktopEntry::load(id, &path) {
                Ok(entry) if is_visible(&entry, xdg) => {
                    let (app, refusal) = InstalledApp::classify(entry, xdg, &mut warnings);
                    if app.entry.handles_web()
                        && !app.forwards_links
                        && let Some(reason) = refusal
                    {
                        warnings.push(format!(
                            "{}: not offered as a browser: {reason}",
                            path.display()
                        ));
                    }
                    apps.insert(app.id().clone(), app);
                }
                Ok(_) => {}
                Err(error) => warnings.push(error.to_string()),
            }
        }
        Self {
            apps,
            search_path: xdg.search_path.clone(),
            warnings,
        }
    }

    /// Builds an inventory from already classified apps.
    #[must_use]
    pub fn from_apps(apps: Vec<InstalledApp>, search_path: Vec<PathBuf>) -> Self {
        Self {
            apps: apps
                .into_iter()
                .map(|app| (app.id().clone(), app))
                .collect(),
            search_path,
            warnings: Vec::new(),
        }
    }

    #[must_use]
    pub fn get(&self, id: &DesktopId) -> Option<&InstalledApp> {
        self.apps.get(id)
    }

    /// Every visible app, ordered by desktop ID.
    pub fn apps(&self) -> impl Iterator<Item = &InstalledApp> {
        self.apps.values()
    }

    /// Apps that handle web links, sorted by name (TGT-05).
    #[must_use]
    pub fn web_handlers(&self) -> Vec<&InstalledApp> {
        let mut handlers: Vec<&InstalledApp> =
            self.apps.values().filter(|app| app.handles_web).collect();
        handlers.sort_by_cached_key(|app| (app.entry.name.to_lowercase(), app.id().clone()));
        handlers
    }

    /// True when the profile files under `xdg` now give some browser other
    /// profiles than this scan read (DISC-02). Only those files are read, so
    /// it is cheap next to [`Inventory::scan`].
    #[must_use]
    pub fn profiles_changed(&self, xdg: &XdgDirs) -> bool {
        self.apps
            .values()
            .filter(|app| app.handles_web)
            .any(|app| read_profiles(app.id(), app.family, xdg, &mut Vec::new()) != app.profiles)
    }

    /// The inventory as the menus and the picker read it (TGT-02, PICK-03):
    /// every web handler with its name in `locale` (DISC-03), icon, private
    /// and new-window support and profiles with their badges (DISC-08).
    /// `extra_apps` lists installed apps to add as plain targets, such as a
    /// service's own desktop app (APP-05); ones that are missing or already
    /// handlers are left out. Added custom apps (TGT-06) are the caller's.
    #[must_use]
    pub fn catalog(&self, locale: &Locale, extra_apps: &[DesktopId]) -> TargetCatalog {
        let handlers = self
            .web_handlers()
            .into_iter()
            .map(|app| HandlerEntry {
                app: app.id().clone(),
                name: app.display_name(locale),
                icon: app.entry.icon.clone(),
                browser: app.family != BrowserFamily::Other,
                private: app.private.is_some(),
                new_window: app.family.new_window_flag().is_some(),
                profiles: app
                    .profiles
                    .iter()
                    .map(|profile| ProfileEntry {
                        id: profile.id.clone(),
                        name: profile.name.clone(),
                        badge: profile.badge.clone(),
                    })
                    .collect(),
            })
            .collect();
        let apps = extra_apps
            .iter()
            .filter_map(|id| self.get(id))
            .filter(|app| !app.handles_web && app.is_launchable())
            .map(|app| AppEntry {
                app: app.id().clone(),
                name: app.display_name(locale),
                icon: app.entry.icon.clone(),
            })
            .collect();
        TargetCatalog {
            handlers,
            apps,
            custom: Vec::new(),
        }
    }

    /// Entries and profile stores that could not be read during the scan.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    #[must_use]
    pub fn search_path(&self) -> &[PathBuf] {
        &self.search_path
    }
}

impl Availability for Inventory {
    /// Whether the launcher can open `target` now (LAUNCH-01, APP-10).
    fn is_available(&self, target: &Target) -> bool {
        match target {
            Target::Picker | Target::Default => true,
            Target::App(id) | Target::Custom(CustomApp::Desktop(id)) => {
                self.get(id).is_some_and(InstalledApp::is_launchable)
            }
            Target::Private(id) => self.get(id).is_some_and(|app| app.private.is_some()),
            Target::Profile { app, id } => {
                self.get(app).is_some_and(|app| app.profile(id).is_some())
            }
            Target::Custom(CustomApp::Executable(program)) => {
                let argv = [program.clone()];
                xdg::find_program(program, &self.search_path).is_some()
                    && !loop_guard::runs_opener(&argv)
                    && !loop_guard::runs_current_exe(&argv, &self.search_path)
            }
        }
    }

    /// DEF-08, DEF-09: an app is a browser when it handles web links, the
    /// test behind the `browser` flag of `GetTargets`.
    fn is_browser(&self, target: &Target) -> bool {
        match target {
            Target::Picker | Target::Default | Target::Custom(CustomApp::Executable(_)) => false,
            Target::App(id) | Target::Custom(CustomApp::Desktop(id)) => {
                self.get(id).is_some_and(|app| app.handles_web)
            }
            Target::Private(_) | Target::Profile { .. } => true,
        }
    }
}

/// Resolves one desktop ID without scanning everything: the first
/// `applications` directory holding it wins. Returns `None` when it is
/// missing, unreadable or `Hidden` (deleted). Other visibility rules are
/// left to the caller.
#[must_use]
pub fn find_entry(xdg: &XdgDirs, id: &DesktopId) -> Option<DesktopEntry> {
    find_entry_with_origin(xdg, id).map(|(entry, _)| entry)
}

/// Resolves `id` in `xdg`, returning the visible entry and the applications
/// directory that supplied it. A hidden or invalid first match masks lower copies.
pub(crate) fn find_entry_with_origin(
    xdg: &XdgDirs,
    id: &DesktopId,
) -> Option<(DesktopEntry, PathBuf)> {
    let (path, dir) = xdg
        .applications_dirs()
        .into_iter()
        .find_map(|dir| resolve_id(&dir, id.as_str(), 0).map(|path| (path, dir)))?;
    let entry = DesktopEntry::load(id.clone(), &path).ok()?;
    (!entry.hidden).then_some((entry, dir))
}

/// Finds the file for `rest` under `dir`, where each `-` in `rest` may stand
/// for a subdirectory separator. Empty, `.` and `..` segments are skipped,
/// so an ID never resolves outside `dir`.
fn resolve_id(dir: &Path, rest: &str, depth: usize) -> Option<PathBuf> {
    if is_plain_segment(rest) {
        let direct = dir.join(rest);
        if direct.is_file() {
            return Some(direct);
        }
    }
    if depth >= MAX_DEPTH {
        return None;
    }
    rest.match_indices('-').find_map(|(index, _)| {
        let segment = rest.get(..index)?;
        if !is_plain_segment(segment) {
            return None;
        }
        let subdir = dir.join(segment);
        if subdir.is_dir() {
            resolve_id(&subdir, rest.get(index + 1..)?, depth + 1)
        } else {
            None
        }
    })
}

/// A single path component that stays inside its directory.
fn is_plain_segment(segment: &str) -> bool {
    !segment.is_empty() && segment != "." && segment != ".." && !segment.contains('/')
}

/// Every desktop file under the `applications` directories of `xdg`, in
/// precedence order, as `(ID, path)` pairs with the first file per ID only. A
/// `Hidden` entry still claims its ID, which hides lower-precedence copies.
fn entry_files(xdg: &XdgDirs) -> Vec<(DesktopId, PathBuf)> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for dir in xdg.applications_dirs() {
        let mut found = Vec::new();
        walk(&dir, "", 0, &mut found);
        for (id, path) in found {
            if seen.insert(id.clone()) {
                files.push((id, path));
            }
        }
    }
    files
}

/// Appends the `.desktop` files under `dir` to `found`; the ID is `prefix`
/// plus the path relative to `dir` with `/` replaced by `-`. `depth` is how
/// many subdirectories deep `dir` already is.
///
/// A directory's own files come before its subdirectories, so that of two
/// files with one ID (`a-b.desktop` and `a/b.desktop`) the one [`find_entry`]
/// resolves is found first (DISC-01).
fn walk(dir: &Path, prefix: &str, depth: usize, found: &mut Vec<(DesktopId, PathBuf)>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<(String, PathBuf)> = read
        .filter_map(Result::ok)
        .filter_map(|child| Some((child.file_name().into_string().ok()?, child.path())))
        .collect();
    children.sort();
    let (subdirs, files): (Vec<_>, Vec<_>) =
        children.into_iter().partition(|(_, path)| path.is_dir());
    found.extend(
        files
            .into_iter()
            .filter(|(name, path)| path.is_file() && name.ends_with(DesktopId::SUFFIX))
            .filter_map(|(name, path)| {
                Some((DesktopId::new(format!("{prefix}{name}")).ok()?, path))
            }),
    );
    if depth < MAX_DEPTH {
        for (name, path) in subdirs {
            walk(&path, &format!("{prefix}{name}-"), depth + 1, found);
        }
    }
}

/// DISC-01: `Type=Application`, not `Hidden` or `NoDisplay`, `TryExec`
/// resolves, and `OnlyShowIn`/`NotShowIn` allow the current desktop.
fn is_visible(entry: &DesktopEntry, xdg: &XdgDirs) -> bool {
    !entry.hidden
        && !entry.no_display
        && entry.entry_type.as_deref() == Some("Application")
        && entry
            .try_exec
            .as_deref()
            .is_none_or(|program| xdg.find_program(program).is_some())
        && entry.shown_in(&xdg.current_desktops)
}

/// Returns the parsed template of `entry` (LAUNCH-01).
///
/// # Errors
///
/// Returns the discovery warning reason if the line is missing or invalid.
fn parse_exec(entry: &DesktopEntry) -> Result<ExecTemplate, String> {
    let line = entry
        .exec
        .as_deref()
        .ok_or_else(|| "it has no Exec line".to_owned())?;
    ExecTemplate::parse(line).map_err(|error| error.to_string())
}

/// Whether `exec`, a desktop action's `Exec` value, is one Wye can launch:
/// present, accepted by [`ExecTemplate::parse`] and not handing the link back
/// to the default browser (DEF-06).
fn launches(exec: Option<&str>) -> bool {
    exec.and_then(|line| ExecTemplate::parse(line).ok())
        .is_some_and(|template| !loop_guard::runs_opener(&template.words()))
}

/// DISC-05: the first private-window desktop action among `actions` that
/// Wye can launch ([`launches`]: a D-Bus-only action or one that forwards the
/// link cannot), else the private flag of `family`. `None` when there is
/// neither.
fn private_mode(actions: &[DesktopAction], family: BrowserFamily) -> Option<PrivateMode> {
    actions
        .iter()
        .filter(|action| launches(action.exec.as_deref()))
        .find(|action| {
            let id = action.id.to_ascii_lowercase();
            let exec = action.exec.as_deref().unwrap_or_default();
            PRIVATE_HINTS.iter().any(|hint| id.contains(hint))
                || [
                    "--private-window",
                    "-private-window",
                    "--incognito",
                    "--inprivate",
                ]
                .iter()
                .any(|flag| exec.split_whitespace().any(|word| word == *flag))
        })
        .map(|action| PrivateMode::Action(action.id.clone()))
        .or_else(|| family.private_flag().map(PrivateMode::Flag))
}

/// Profiles from the first existing config directory (DISC-06, DISC-07).
/// Firefox's profile-group store is read too; trouble with it only adds a
/// warning and leaves the classic profiles.
fn read_profiles(
    id: &DesktopId,
    family: BrowserFamily,
    xdg: &XdgDirs,
    warnings: &mut Vec<String>,
) -> Vec<Profile> {
    for dir in family::config_dirs(id, xdg) {
        let read = match family {
            BrowserFamily::Chromium => profiles::read_chromium(&dir),
            BrowserFamily::Firefox => profiles::read_firefox_with_groups(&dir, warnings),
            BrowserFamily::Other => return Vec::new(),
        };
        match read {
            Ok(found) if !found.is_empty() => return found,
            Ok(_) => {}
            Err(error) => warnings.push(error.to_string()),
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests;
