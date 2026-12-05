//! What to watch and what a changed path means (SET-06 reload, DEF-03,
//! DISC-02, BEXT-04). Pure apart from looking at which directories and
//! profile databases exist.
//!
//! Every directory is watched on its own (not recursively): editors and
//! home-manager replace files by renaming, which the directory sees, and
//! Nix profiles swap symlinks, which only the symlink's parent sees.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::api::link::Environment;

/// Files that name the default browser (DEF-03).
const MIMEAPPS: &str = "mimeapps.list";
const KDEGLOBALS: &str = "kdeglobals";
/// Files that list a browser's profiles (DISC-02).
const PROFILE_FILES: [&str; 2] = ["Local State", "profiles.ini"];
/// Where Firefox keeps its profile group databases, which list profiles
/// `profiles.ini` does not (DISC-07).
const PROFILE_GROUPS: &str = "Profile Groups";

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
    /// A browser's top-level directory appeared or moved: write the
    /// extension's host manifests (BEXT-04).
    ExtensionHosts,
    /// A watched directory or a profile symlink appeared or moved: watch
    /// again.
    Rearm,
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
    /// Every `mimeapps.list` the lookup reads, `$XDG_CONFIG_DIRS` included.
    registrations: Vec<PathBuf>,
    /// Symlinks on the way to an applications directory or a `mimeapps.list`
    /// (Nix profiles).
    links: Vec<PathBuf>,
    /// The browsers' configuration directories, present or not.
    browser_dirs: Vec<PathBuf>,
    /// For each missing profile directory, the first directory on the way to
    /// it that does not exist yet.
    awaited: BTreeSet<PathBuf>,
    /// The profile group databases there are now.
    databases: Vec<PathBuf>,
    /// The browsers' top-level directories, in the home and configuration
    /// directories (BEXT-04).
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
        let registrations = wye_desktop::default_browser::lookup_files(&environment.xdg);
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
        let stores: Vec<PathBuf> = browser_dirs
            .iter()
            .map(|dir| dir.join(PROFILE_GROUPS))
            .collect();
        let profile_dirs: Vec<&PathBuf> = browser_dirs.iter().chain(&stores).collect();
        let awaited: BTreeSet<PathBuf> = profile_dirs
            .iter()
            .filter_map(|dir| first_missing(dir))
            .collect();
        let databases = stores.iter().flat_map(|dir| databases_in(dir)).collect();
        let extension_names = wye_desktop::native_messaging::watched_names(&environment.xdg);
        let wanted = [
            config_dir.clone(),
            config_home.clone(),
            environment.xdg.home.clone(),
        ]
        .into_iter()
        .chain(applications.iter().cloned())
        .chain(registration_dirs.iter().cloned())
        .chain(
            links
                .iter()
                .chain(&awaited)
                .filter_map(|path| path.parent().map(Path::to_path_buf)),
        )
        .chain(profile_dirs.into_iter().cloned());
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
            registrations,
            links,
            browser_dirs: browser_dirs.to_vec(),
            awaited,
            databases,
            extension_names,
        }
    }

    /// The paths to check for changes when no watcher can be started:
    /// every file Wye reads that is named up front, the application and
    /// profile database directories (their modification time changes when an
    /// entry is added, removed or replaced), the directories still missing
    /// and the browsers' top-level directories (seen when they appear).
    /// [`Plan::classify`] reads each of them.
    pub fn polled(&self) -> Vec<PathBuf> {
        let profiles = self.browser_dirs.iter().flat_map(|dir| {
            PROFILE_FILES
                .into_iter()
                .chain([PROFILE_GROUPS])
                .map(move |name| dir.join(name))
        });
        std::iter::once(self.config_file.clone())
            .chain(std::iter::once(self.config_home.join(KDEGLOBALS)))
            .chain(self.registrations.iter().cloned())
            .chain(self.applications.iter().cloned())
            .chain(profiles)
            .chain(self.databases.iter().cloned())
            .chain(self.awaited.iter().cloned())
            .chain(self.extension_names.iter().cloned())
            .collect()
    }

    /// What a change at `path` means; empty when nothing Wye reads. A watched
    /// directory that is gone took its watch with it, so it means
    /// [`Kind::Rearm`] too.
    pub fn classify(&self, path: &Path) -> BTreeSet<Kind> {
        let mut kinds: BTreeSet<Kind> = self.settings_kinds(path).into_iter().collect();
        kinds.extend(self.app_kinds(path));
        kinds.extend(self.profile_kinds(path));
        if self.dirs.iter().any(|dir| dir == path) && !path.is_dir() {
            kinds.insert(Kind::Rearm);
        }
        if self.extension_names.iter().any(|dir| dir == path) {
            kinds.insert(Kind::ExtensionHosts);
        }
        kinds
    }

    /// What a change at `path` means for the settings Wye reads:
    /// `config.toml` and its directory (SET-06), and the files that name the
    /// default browser (DEF-03).
    fn settings_kinds(&self, path: &Path) -> Vec<Kind> {
        let mut kinds = Vec::new();
        if path == self.config_file {
            kinds.push(Kind::Config);
        }
        if path == self.config_dir {
            kinds.extend([Kind::Config, Kind::Rearm]);
        }
        if self.is_registration(path) {
            kinds.push(Kind::Registration);
        }
        kinds
    }

    /// What a change at `path` means for the installed apps (DISC-02).
    fn app_kinds(&self, path: &Path) -> Vec<Kind> {
        if self.is_applications(path) || self.links.iter().any(|link| link == path) {
            return vec![Kind::Inventory, Kind::Rearm];
        }
        let entry = path.parent().is_some_and(|dir| self.is_applications(dir))
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".desktop"));
        if entry {
            vec![Kind::Inventory]
        } else {
            Vec::new()
        }
    }

    /// What a change at `path` means for the browsers' profiles (DISC-02,
    /// DISC-07).
    fn profile_kinds(&self, path: &Path) -> Vec<Kind> {
        if self.awaited.contains(path) {
            return vec![Kind::Profiles, Kind::Rearm];
        }
        if self.is_profile_source(path) {
            vec![Kind::Profiles]
        } else {
            Vec::new()
        }
    }

    /// True when `path` is a file that names the default browser: one the
    /// lookup reads, or such a file in the configuration home or an
    /// applications directory.
    fn is_registration(&self, path: &Path) -> bool {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        let parent = path.parent().unwrap_or(Path::new(""));
        let in_config_home = parent == self.config_home;
        ((in_config_home || self.is_applications(parent))
            && is_registration_file(&name, in_config_home))
            || self.registrations.iter().any(|file| file == path)
    }

    /// True when `path` is a profile file or profile group database of a
    /// browser, or the directory of those databases.
    fn is_profile_source(&self, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        let listed = self.is_browser_dir(parent)
            && path
                .file_name()
                .is_some_and(|name| PROFILE_FILES.iter().any(|file| name == *file));
        listed || self.is_store(path) || (self.is_store(parent) && is_database(path))
    }

    /// True when `path` is one of the applications directories.
    fn is_applications(&self, path: &Path) -> bool {
        self.applications.iter().any(|dir| dir == path)
    }

    /// True when `path` is one of the browsers' configuration directories.
    fn is_browser_dir(&self, path: &Path) -> bool {
        self.browser_dirs.iter().any(|dir| dir == path)
    }

    /// True when `path` is a browser's profile group database directory.
    fn is_store(&self, path: &Path) -> bool {
        path.file_name().is_some_and(|name| name == PROFILE_GROUPS)
            && path.parent().is_some_and(|dir| self.is_browser_dir(dir))
    }
}

/// True when `path` names a profile group database.
fn is_database(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "sqlite")
}

/// The profile group databases in `dir`; none when it cannot be read.
fn databases_in(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| is_database(path))
        .collect()
}

/// The highest directory on the way to `dir` that does not exist yet, whose
/// appearance its parent sees; `None` when `dir` exists.
fn first_missing(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .take_while(|ancestor| !ancestor.is_dir())
        .last()
        .map(Path::to_path_buf)
}

/// `mimeapps.list`, `<desktop>-mimeapps.list`, and `kdeglobals` in the
/// configuration home.
fn is_registration_file(name: &str, in_config_home: bool) -> bool {
    name == MIMEAPPS
        || name.ends_with(&format!("-{MIMEAPPS}"))
        || (in_config_home && name == KDEGLOBALS)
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
mod tests {
    use std::ffi::OsString;

    use super::*;

    /// An environment whose directories are all under `root`.
    fn environment(root: &Path) -> Environment {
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

    /// What `plan` makes of a change at `path`.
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

    /// A browser's top-level directory appearing in the configuration or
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

        for browser in [
            "config/BraveSoftware",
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
            "config/BraveSoftware/Brave-Browser",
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

    /// DISC-02, DISC-07: profile group databases and browser directories that
    /// do not exist yet are profile sources too.
    #[test]
    fn disc02_every_profile_source_is_watched() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let store = root.join("firefox/Profile Groups");
        std::fs::create_dir_all(&store).expect("dir");
        std::fs::write(store.join("abc.sqlite"), "").expect("written");
        let missing = root.join("vendor/browser");
        let plan = Plan::new(&environment(root), &[root.join("firefox"), missing]);

        assert!(plan.dirs.contains(&store), "{:?}", plan.dirs);
        assert_eq!(kinds(&plan, &store.join("abc.sqlite")), [Kind::Profiles]);
        assert!(plan.polled().contains(&store.join("abc.sqlite")));
        assert!(plan.dirs.contains(&root.to_path_buf()), "{:?}", plan.dirs);
        assert_eq!(
            kinds(&plan, &root.join("vendor")),
            [Kind::Profiles, Kind::Rearm]
        );
    }
}
