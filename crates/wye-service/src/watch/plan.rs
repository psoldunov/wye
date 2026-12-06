//! What to watch and what a changed path means (SET-06 reload, DEF-03,
//! DISC-02, BEXT-04). Pure apart from looking at which directories, symlinks
//! and profile group stores exist.
//!
//! Every directory is watched on its own (not recursively): editors and
//! home-manager replace files by renaming, which the directory sees, and
//! Nix profiles swap symlinks, which only the symlink's parent sees.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::api::link::Environment;

/// Files that name the default browser (DEF-03).
const MIMEAPPS: &str = "mimeapps.list";
/// Files that list a browser's profiles (DISC-02).
const PROFILE_FILES: [&str; 2] = ["Local State", "profiles.ini"];
/// The directory in a Firefox directory that holds the profile group stores
/// (DISC-07).
const GROUP_STORES: &str = "Profile Groups";
/// A group store and its write-ahead log. The `-shm` index is left out: it
/// changes when a store is merely read.
const GROUP_STORE_SUFFIXES: [&str; 2] = [".sqlite", ".sqlite-wal"];
/// How deep `applications` subdirectories are watched: the depth discovery
/// scans (DISC-02).
const NESTING_LIMIT: usize = 8;
/// The most `applications` subdirectories watched, so an odd tree cannot use
/// up the user's inotify watches.
const NESTED_DIRS_LIMIT: usize = 256;

/// What a change means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    /// `config.toml` changed: reload (SET-06).
    Config,
    /// A `mimeapps.list` or `kdeglobals` changed (DEF-03).
    Registration,
    /// Apps changed: rescan (DISC-02).
    Inventory,
    /// A browser's profile files changed: rescan when its profiles did
    /// (DISC-02).
    Profiles,
    /// A browser's directory, or one leading to it, appeared or moved: write the
    /// extension's host manifests (BEXT-04).
    ExtensionHosts,
    /// A watched directory appeared, moved or is gone, or a profile symlink
    /// moved: watch again.
    Rearm,
}

impl Kind {
    /// Every kind: what a change that could be anything means.
    pub(crate) const ALL: [Self; 6] = [
        Self::Config,
        Self::Registration,
        Self::Inventory,
        Self::Profiles,
        Self::ExtensionHosts,
        Self::Rearm,
    ];
}

/// The directories to watch for one environment and how to read events.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Existing directories to watch.
    pub dirs: Vec<PathBuf>,
    config_dir: PathBuf,
    config_file: PathBuf,
    config_home: PathBuf,
    applications: Vec<PathBuf>,
    /// The directories below the applications directories.
    nested: Vec<PathBuf>,
    /// The MIME lists and Plasma configuration, including system files.
    registrations: Vec<PathBuf>,
    /// Symlinks on the way to an applications directory or a `mimeapps.list`
    /// (Nix profiles).
    links: Vec<PathBuf>,
    /// The browsers' configuration directories, present or not.
    pub(super) browser_dirs: Vec<PathBuf>,
    /// For each missing profile directory, the first directory on the way to
    /// it that does not exist yet.
    awaited: BTreeSet<PathBuf>,
    /// The browsers' directories and those leading to them, in the home and
    /// configuration directories (BEXT-04).
    extension_names: Vec<PathBuf>,
}

impl Plan {
    /// The plan for `environment`, with the config directories the installed
    /// browsers may use (`browser_dirs`), present or not. Of a missing one,
    /// the closest existing parent is watched, so its appearance is seen. The
    /// home directory is watched for the browsers' directories that appear in
    /// it; every other change there classifies to nothing.
    pub fn new(environment: &Environment, browser_dirs: &[PathBuf]) -> Self {
        let config_file = environment.config.clone();
        let config_dir = config_file
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        let config_home = environment.xdg.config_home.clone();
        let applications = environment.xdg.applications_dirs();
        let mut registrations = wye_desktop::default_browser::lookup_files(&environment.xdg);
        registrations.extend(wye_desktop::kdeglobals::lookup_files(&environment.xdg));
        let registration_dirs: Vec<PathBuf> = registrations
            .iter()
            .filter_map(|file| file.parent().map(Path::to_path_buf))
            .collect();
        let links: Vec<PathBuf> = applications
            .iter()
            .chain(&registration_dirs)
            .flat_map(|dir| symlinked_ancestors(dir))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let extension_names = wye_desktop::native_messaging::watched_names(&environment.xdg);
        let nested = nested_dirs(&applications);
        let profile_dirs: Vec<PathBuf> = browser_dirs
            .iter()
            .cloned()
            .chain(browser_dirs.iter().map(|dir| dir.join(GROUP_STORES)))
            .collect();
        let awaited: BTreeSet<PathBuf> = profile_dirs
            .iter()
            .filter_map(|dir| first_missing(dir))
            .collect();
        let wanted = [
            config_dir.clone(),
            config_home.clone(),
            environment.xdg.home.clone(),
        ]
        .into_iter()
        .chain(applications.iter().cloned())
        .chain(registration_dirs)
        .chain(nested.iter().cloned())
        .chain(profile_dirs)
        .chain(
            links
                .iter()
                .chain(&awaited)
                .chain(&extension_names)
                .filter_map(|path| path.parent().map(Path::to_path_buf)),
        );
        let mut seen = BTreeSet::new();
        let dirs = wanted
            .filter(|dir| dir.is_dir() && seen.insert(dir.clone()))
            .collect();
        Self {
            dirs,
            config_dir,
            config_file,
            config_home,
            applications,
            nested,
            registrations,
            links,
            browser_dirs: browser_dirs.to_vec(),
            awaited,
            extension_names,
        }
    }

    /// The paths to check for changes when no watcher can be started:
    /// every file Wye reads that is named up front, the application
    /// directories and their subdirectories (their modification time changes
    /// when an entry is added, removed or replaced) with the desktop entries
    /// now in them (an entry written in place changes only its own,
    /// DISC-02), the profile group
    /// directories with the stores now in them, the profile directories still
    /// missing and the browsers' directories (seen when they appear).
    /// [`Plan::classify`] reads each of them.
    pub fn polled(&self) -> Vec<PathBuf> {
        let profiles = self
            .browser_dirs
            .iter()
            .flat_map(|dir| PROFILE_FILES.map(|name| dir.join(name)));
        let entries = self
            .applications
            .iter()
            .chain(&self.nested)
            .flat_map(|dir| children(dir))
            .filter(|path| path.extension().is_some_and(|ext| ext == "desktop"));
        std::iter::once(self.config_file.clone())
            .chain(self.registrations.iter().cloned())
            .chain(self.applications.iter().cloned())
            .chain(profiles)
            .chain(self.nested.iter().cloned())
            .chain(entries)
            .chain(self.browser_dirs.iter().flat_map(|dir| {
                let stores = dir.join(GROUP_STORES);
                let files = children(&stores)
                    .into_iter()
                    .filter(|path| is_group_store(path));
                std::iter::once(stores.clone()).chain(files)
            }))
            .chain(self.awaited.iter().cloned())
            .chain(self.extension_names.iter().cloned())
            .collect()
    }

    /// What a change at `path` means; empty when nothing Wye reads. A watched
    /// directory that is gone took its watch with it, so it means
    /// [`Kind::Rearm`] too.
    pub fn classify(&self, path: &Path) -> BTreeSet<Kind> {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parent = path.parent().unwrap_or(Path::new(""));
        self.settings_kinds(path, &name, parent)
            .into_iter()
            .chain(self.application_kinds(path, &name))
            .chain(self.browser_kinds(path, &name, parent))
            .chain(self.extension_kinds(path))
            .chain(self.vanished_kinds(path))
            .collect()
    }

    /// What `path`, called `name` in `parent`, means for the configuration
    /// (SET-06) and the default-browser registration (DEF-03).
    fn settings_kinds(&self, path: &Path, name: &str, parent: &Path) -> Vec<Kind> {
        let config = (path == self.config_file).then_some(Kind::Config);
        let config_dir: &[Kind] = if path == self.config_dir {
            &[Kind::Config, Kind::Rearm]
        } else {
            &[]
        };
        let in_config_home = parent == self.config_home;
        let beside = (in_config_home || self.applications.iter().any(|dir| dir == parent))
            && is_registration_file(name);
        let registration = (beside || self.registrations.iter().any(|file| file == path))
            .then_some(Kind::Registration);
        config
            .into_iter()
            .chain(config_dir.iter().copied())
            .chain(registration)
            .collect()
    }

    /// What `path`, called `name`, means for the installed apps (DISC-02): a
    /// desktop entry or directory under an applications directory, such a
    /// directory itself, or a symlink leading to one.
    fn application_kinds(&self, path: &Path, name: &str) -> Vec<Kind> {
        let root = self.applications.iter().any(|dir| dir == path)
            || self.links.iter().any(|link| link == path);
        let depth = self
            .applications
            .iter()
            .filter_map(|dir| path.strip_prefix(dir).ok())
            .map(|rest| rest.components().count())
            .find(|depth| *depth > 0);
        let entry =
            depth.is_some_and(|depth| depth <= NESTING_LIMIT + 1) && name.ends_with(".desktop");
        let directory = depth.is_some_and(|depth| depth <= NESTING_LIMIT)
            && (self.nested.iter().any(|dir| dir == path) || path.is_dir());
        if root || directory {
            vec![Kind::Inventory, Kind::Rearm]
        } else if entry {
            vec![Kind::Inventory]
        } else {
            Vec::new()
        }
    }

    /// What `path`, called `name` in `parent`, means for browser profiles
    /// (DISC-02, DISC-07): a profile list, a profile group directory or a
    /// store in one, or a directory on the way to a profile directory that is
    /// still missing.
    fn browser_kinds(&self, path: &Path, name: &str, parent: &Path) -> Vec<Kind> {
        let profiles =
            self.browser_dirs.iter().any(|dir| dir == parent) && PROFILE_FILES.contains(&name);
        let stores = |wanted: &Path| {
            self.browser_dirs
                .iter()
                .any(|dir| dir.join(GROUP_STORES) == wanted)
        };
        if stores(path) || self.awaited.contains(path) {
            vec![Kind::Profiles, Kind::Rearm]
        } else if profiles || (stores(parent) && is_group_store(path)) {
            vec![Kind::Profiles]
        } else {
            Vec::new()
        }
    }

    /// What `path` means for the extension's host manifests (BEXT-04): a
    /// browser's directory, or one leading to it, which then has to be
    /// watched too.
    fn extension_kinds(&self, path: &Path) -> Vec<Kind> {
        if !self.extension_names.iter().any(|dir| dir == path) {
            return Vec::new();
        }
        let leads_further = self
            .extension_names
            .iter()
            .any(|name| name.parent() == Some(path));
        std::iter::once(Kind::ExtensionHosts)
            .chain(leads_further.then_some(Kind::Rearm))
            .collect()
    }

    /// [`Kind::Rearm`] when `path` is a watched directory that is gone.
    fn vanished_kinds(&self, path: &Path) -> Option<Kind> {
        (self.dirs.iter().any(|dir| dir == path) && !path.is_dir()).then_some(Kind::Rearm)
    }
}

/// The highest directory on the way to `dir` that does not exist yet, whose
/// appearance its parent sees; `None` when `dir` exists.
fn first_missing(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .take_while(|ancestor| !ancestor.is_dir())
        .last()
        .map(Path::to_path_buf)
}

/// Whether the file `name` is a generic or desktop-specific MIME list.
fn is_registration_file(name: &str) -> bool {
    name == MIMEAPPS || name.ends_with(&format!("-{MIMEAPPS}"))
}

/// Whether `path` names a profile group store or its write-ahead log.
fn is_group_store(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        GROUP_STORE_SUFFIXES
            .iter()
            .any(|suffix| name.ends_with(suffix))
    })
}

/// The paths in `dir` in stable order for comparing plans; empty when it
/// cannot be listed.
fn children(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    paths.sort_unstable();
    paths
}

/// The directories below `roots`, nearest first, down to [`NESTING_LIMIT`]
/// levels and at most [`NESTED_DIRS_LIMIT`] of them. Symlinked directories
/// count, as discovery follows them.
fn nested_dirs(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut level = roots.to_vec();
    let mut found: Vec<PathBuf> = Vec::new();
    for _ in 0..NESTING_LIMIT {
        level = level
            .iter()
            .flat_map(|dir| children(dir))
            .filter(|path| path.is_dir())
            .take(NESTED_DIRS_LIMIT - found.len())
            .collect();
        found.extend_from_slice(&level);
    }
    found
}

/// The symlinks among `dir` and its ancestors, such as
/// `/run/current-system` or `~/.nix-profile`.
fn symlinked_ancestors(dir: &Path) -> Vec<PathBuf> {
    dir.ancestors()
        .filter(|ancestor| {
            std::fs::symlink_metadata(ancestor).is_ok_and(|meta| meta.file_type().is_symlink())
        })
        .map(Path::to_path_buf)
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use std::ffi::OsString;

    use super::*;

    /// An environment whose XDG directories are all under `root`.
    pub(in crate::watch) fn environment(root: &Path) -> Environment {
        let vars = [
            ("HOME", root.join("home")),
            ("XDG_CONFIG_HOME", root.join("config")),
            ("XDG_DATA_HOME", root.join("data")),
            ("XDG_DATA_DIRS", root.join("profile/share")),
            ("XDG_CONFIG_DIRS", root.join("sysconfig")),
            ("XDG_STATE_HOME", root.join("state")),
        ];
        Environment::from_lookup(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        })
        .expect("home")
    }

    /// What `plan` makes of a change at `path`, in order.
    fn kinds(plan: &Plan, path: &Path) -> Vec<Kind> {
        plan.classify(path).into_iter().collect()
    }

    #[test]
    fn each_file_means_its_own_thing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        for sub in ["config/wye", "data/applications", "browser"] {
            std::fs::create_dir_all(root.join(sub)).expect("dir");
        }
        let plan = Plan::new(&environment(root), &[root.join("browser")]);
        assert!(plan.dirs.contains(&root.join("config/wye")));
        assert!(plan.dirs.contains(&root.join("data/applications")));

        assert_eq!(
            kinds(&plan, &root.join("config/wye/config.toml")),
            [Kind::Config]
        );
        assert_eq!(kinds(&plan, &root.join("config/wye/other.toml")), []);
        assert_eq!(
            kinds(&plan, &root.join("config/mimeapps.list")),
            [Kind::Registration]
        );
        assert_eq!(
            kinds(&plan, &root.join("config/kde-mimeapps.list")),
            [Kind::Registration]
        );
        assert_eq!(
            kinds(&plan, &root.join("config/kdeglobals")),
            [Kind::Registration]
        );
        assert_eq!(kinds(&plan, &root.join("config/other")), []);
        assert_eq!(
            kinds(&plan, &root.join("data/applications/a.desktop")),
            [Kind::Inventory]
        );
        assert_eq!(
            kinds(&plan, &root.join("browser/Local State")),
            [Kind::Profiles]
        );
        assert_eq!(
            kinds(&plan, &root.join("config/wye")),
            [Kind::Config, Kind::Rearm]
        );
    }

    /// DEF-03: inherited Plasma settings are watched for registration changes.
    #[test]
    fn def_03_system_kdeglobals_changes_refresh_registration() {
        let dir = tempfile::tempdir().unwrap();
        let sysconfig = dir.path().join("sysconfig");
        std::fs::create_dir(&sysconfig).unwrap();
        let plan = Plan::new(&environment(dir.path()), &[]);
        assert!(plan.dirs.contains(&sysconfig));
        for file in ["kdeglobals", "system.kdeglobals"] {
            let system = sysconfig.join(file);
            assert_eq!(kinds(&plan, &system), [Kind::Registration]);
            assert!(plan.polled().contains(&system));
        }
    }

    /// A browser's directory, or one leading to it, appearing in the configuration or
    /// home directory means its host manifest can be written; nothing else
    /// in the home directory means anything (BEXT-04).
    #[test]
    fn a_new_browser_directory_means_extension_hosts_bext_04() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        for sub in ["config", "home"] {
            std::fs::create_dir_all(root.join(sub)).expect("dir");
        }
        let plan = Plan::new(&environment(root), &[]);
        assert!(plan.dirs.contains(&root.join("home")), "{:?}", plan.dirs);
        assert!(plan.dirs.contains(&root.join("config")), "{:?}", plan.dirs);

        assert_eq!(
            kinds(&plan, &root.join("config/BraveSoftware")),
            [Kind::ExtensionHosts, Kind::Rearm]
        );
        for browser in [
            "config/BraveSoftware/Brave-Browser",
            "config/chromium",
            "config/google-chrome",
            "home/.mozilla",
            "home/.zen",
            "home/.librewolf",
        ] {
            assert_eq!(
                kinds(&plan, &root.join(browser)),
                [Kind::ExtensionHosts],
                "{browser}"
            );
        }
        for other in [
            "home/.bash_history",
            "home/.zsh_history.new",
            "home/Downloads",
            "home/.config",
            "home/.mozilla/firefox",
        ] {
            assert_eq!(kinds(&plan, &root.join(other)), [], "{other}");
        }
        assert_eq!(
            kinds(&plan, &root.join("config/mimeapps.list")),
            [Kind::Registration]
        );
    }

    #[test]
    fn a_browser_directory_under_an_existing_parent_is_watched_bext_04() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("config/BraveSoftware")).expect("dir");
        let plan = Plan::new(&environment(root), &[]);
        assert!(
            plan.dirs.contains(&root.join("config/BraveSoftware")),
            "{:?}",
            plan.dirs
        );
    }

    #[test]
    fn disc02_polling_checks_the_entries_in_every_applications_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        let applications = dir.path().join("data/applications");
        std::fs::create_dir_all(applications.join("vendor")).expect("dirs");
        let top = applications.join("a.desktop");
        let nested = applications.join("vendor/browser.desktop");
        for file in [&top, &nested] {
            std::fs::write(file, "[Desktop Entry]").expect("written");
        }
        let plan = Plan {
            applications: vec![applications.clone()],
            nested: vec![applications.join("vendor")],
            ..Plan::default()
        };
        let polled = plan.polled();
        assert!(polled.contains(&top) && polled.contains(&nested));
    }

    #[test]
    fn nested_desktop_entries_are_watched_disc_02() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let vendor = root.join("data/applications/vendor");
        std::fs::create_dir_all(&vendor).expect("dir");
        let plan = Plan::new(&environment(root), &[]);
        assert!(plan.dirs.contains(&vendor), "{:?}", plan.dirs);
        assert!(plan.polled().contains(&vendor));
        assert_eq!(
            kinds(&plan, &vendor.join("browser.desktop")),
            [Kind::Inventory]
        );
        assert_eq!(kinds(&plan, &vendor), [Kind::Inventory, Kind::Rearm]);
        assert_eq!(kinds(&plan, &vendor.join("readme.txt")), []);
    }

    #[test]
    fn firefox_group_stores_are_watched_disc_02() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let stores = root.join("browser/Profile Groups");
        std::fs::create_dir_all(&stores).expect("dir");
        std::fs::write(stores.join("a.sqlite"), "").expect("store");
        let plan = Plan::new(&environment(root), &[root.join("browser")]);
        assert!(plan.dirs.contains(&stores), "{:?}", plan.dirs);
        assert!(plan.polled().contains(&stores.join("a.sqlite")));
        assert_eq!(kinds(&plan, &stores), [Kind::Profiles, Kind::Rearm]);
        for name in ["a.sqlite", "a.sqlite-wal"] {
            assert_eq!(kinds(&plan, &stores.join(name)), [Kind::Profiles], "{name}");
        }
        assert_eq!(kinds(&plan, &stores.join("a.sqlite-shm")), []);
    }

    #[test]
    fn every_polled_path_means_something() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let plan = Plan::new(&environment(root), &[root.join("browser")]);
        let polled = plan.polled();
        assert!(polled.contains(&root.join("config/wye/config.toml")));
        assert!(polled.contains(&root.join("browser/profiles.ini")));
        assert!(polled.contains(&root.join("home/.mozilla")));
        for path in polled {
            assert!(!plan.classify(&path).is_empty(), "{}", path.display());
        }
    }

    #[test]
    fn a_profile_symlink_swap_is_seen_in_its_parent() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let generation = root.join("store/gen-1/share/applications");
        std::fs::create_dir_all(&generation).expect("dir");
        std::os::unix::fs::symlink(root.join("store/gen-1"), root.join("profile")).expect("linked");
        let plan = Plan::new(&environment(root), &[]);
        assert!(plan.dirs.contains(&root.to_path_buf()), "{:?}", plan.dirs);
        assert_eq!(
            kinds(&plan, &root.join("profile")),
            [Kind::Inventory, Kind::Rearm]
        );
    }

    /// DEF-03: a system-wide `mimeapps.list` can name the default browser, so
    /// it is watched and polled like the user's.
    #[test]
    fn def03_system_mimeapps_lists_are_watched() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("sysconfig")).expect("dir");
        let plan = Plan::new(&environment(root), &[]);
        let list = root.join("sysconfig/mimeapps.list");
        assert!(
            plan.dirs.contains(&root.join("sysconfig")),
            "{:?}",
            plan.dirs
        );
        assert_eq!(kinds(&plan, &list), [Kind::Registration]);
        assert!(plan.polled().contains(&list));
    }

    /// DISC-02: a browser directory that does not exist yet is awaited, so
    /// the profiles it brings are seen.
    #[test]
    fn disc02_a_missing_browser_directory_is_awaited() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let plan = Plan::new(&environment(root), &[root.join("vendor/browser")]);
        assert!(plan.dirs.contains(&root.to_path_buf()), "{:?}", plan.dirs);
        assert!(plan.polled().contains(&root.join("vendor")));
        assert_eq!(
            kinds(&plan, &root.join("vendor")),
            [Kind::Profiles, Kind::Rearm]
        );
    }

    /// DISC-02: a watched directory that is gone took its watch with it.
    #[test]
    fn disc02_a_vanished_watched_directory_rearms() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("browser")).expect("dir");
        let plan = Plan::new(&environment(root), &[root.join("browser")]);
        std::fs::remove_dir(root.join("browser")).expect("removed");
        assert_eq!(kinds(&plan, &root.join("browser")), [Kind::Rearm]);
    }
}
