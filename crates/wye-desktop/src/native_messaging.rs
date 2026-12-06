//! Native-messaging host manifests for Wye's browser extension (BEXT-04).
//!
//! A browser starts `wye-native-host` for the extension only when it finds a
//! manifest named after the host in its own directory: `NativeMessagingHosts/`
//! under a Chromium-family browser's config directory, `native-messaging-hosts/`
//! under a Firefox-family browser's home directory. Wye writes one per
//! browser whose directory exists. Flatpak and Snap browsers are not
//! supported: their sandbox cannot run a host outside it.
//!
//! Directories marked `// verify` come from the browsers' documentation or
//! packaging conventions rather than from an inspected installation.
//!
//! Zen is detected by `~/.zen` but reads `~/.mozilla/native-messaging-hosts/`,
//! the directory Firefox uses; a manifest under `~/.zen` is never read. Wye 1.0.0
//! wrote one there, and [`remove`] deletes it.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::atomic;
use crate::xdg::{XdgDirs, find_program};

/// The host's name; the manifest file is `<HOST_NAME>.json`.
pub const HOST_NAME: &str = "dev.soldunov.wye";

/// The program the browsers start.
pub const HOST_PROGRAM: &str = "wye-native-host";

/// The Firefox extension's ID (`browser_specific_settings.gecko.id` in
/// `frontends/extension/manifest.firefox.json`).
pub const FIREFOX_EXTENSION_ID: &str = "wye@soldunov.dev";

/// The Chromium extension's ID: the Chrome Web Store item's, which the `key` in
/// `frontends/extension/manifest.chromium.json` fixes for the unpacked and the
/// sideloaded build too (the first 128 bits of the key's SHA-256, written with
/// the letters `a` to `p`). The store's own build carries no `key` and gets
/// the same ID from the item's key (BEXT-04).
pub const CHROMIUM_EXTENSION_ID: &str = "jdcifhpoallkdjnbflfienpboodjfjei";

/// The ID of the unpacked Chromium extension Wye 1.0.0 shipped, whose key is
/// lost. Still allowed, so a browser that has that build loaded keeps working
/// after an upgrade (BEXT-04).
pub const LEGACY_CHROMIUM_EXTENSION_ID: &str = "lphepmclmllmbbkjkdhjbdgbjfpmmdnn";

const DESCRIPTION: &str = "Wye: send links from the browser to Wye";

/// The manifest dialect a browser reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Chrome, Chromium, Brave, Vivaldi, Edge: `allowed_origins`.
    Chromium,
    /// Firefox and its forks (Waterfox, Floorp, Zen and others): `allowed_extensions`.
    Firefox,
}

/// Where a location's directory is relative to.
#[derive(Debug, Clone, Copy)]
enum Base {
    Home,
    ConfigHome,
}

/// A browser's host-manifest directory.
#[derive(Debug, Clone, Copy)]
struct Location {
    browser: &'static str,
    dialect: Dialect,
    base: Base,
    /// The browser's own directory; the manifest is only written when it
    /// exists (the browser is installed and has run).
    root: &'static str,
    /// The browser directory that holds the manifest directory, when it is not
    /// `root` (a fork that reads another browser's directory).
    hosts_root: Option<&'static str>,
    /// The manifest directory inside `hosts_root`, or `root` without one.
    hosts: &'static str,
}

const CHROMIUM_HOSTS: &str = "NativeMessagingHosts";
const FIREFOX_HOSTS: &str = "native-messaging-hosts";

const fn chromium(browser: &'static str, root: &'static str) -> Location {
    Location {
        browser,
        dialect: Dialect::Chromium,
        base: Base::ConfigHome,
        root,
        hosts_root: None,
        hosts: CHROMIUM_HOSTS,
    }
}

const fn firefox(browser: &'static str, base: Base, root: &'static str) -> Location {
    Location {
        browser,
        dialect: Dialect::Firefox,
        base,
        root,
        hosts_root: None,
        hosts: FIREFOX_HOSTS,
    }
}

/// A Firefox fork detected by `root` that reads the manifests Firefox reads,
/// from `hosts_root`.
const fn firefox_reading(
    browser: &'static str,
    root: &'static str,
    hosts_root: &'static str,
) -> Location {
    Location {
        hosts_root: Some(hosts_root),
        ..firefox(browser, Base::Home, root)
    }
}

#[rustfmt::skip]
const LOCATIONS: &[Location] = &[
    chromium("Google Chrome", "google-chrome"),
    chromium("Google Chrome Beta", "google-chrome-beta"),
    chromium("Google Chrome Dev", "google-chrome-unstable"),
    chromium("Chromium", "chromium"),
    chromium("Brave", "BraveSoftware/Brave-Browser"),
    chromium("Vivaldi", "vivaldi"),
    chromium("Microsoft Edge", "microsoft-edge"),
    chromium("Microsoft Edge Beta", "microsoft-edge-beta"),
    chromium("Microsoft Edge Dev", "microsoft-edge-dev"),
    chromium("Thorium", "thorium"), // verify
    chromium("Helium", "net.imput.helium"), // verify
    // Firefox and the forks that keep Mozilla's directory.
    firefox("Firefox", Base::Home, ".mozilla"),
    // Firefox with the XDG layout. // verify
    firefox("Firefox", Base::ConfigHome, "mozilla"),
    firefox("LibreWolf", Base::Home, ".librewolf"),
    firefox("Waterfox", Base::Home, ".waterfox"), // verify
    firefox("Floorp", Base::Home, ".floorp"), // verify
    // Detected by `~/.zen`, reads `~/.mozilla/native-messaging-hosts/`: verified
    // with Zen 1.22.3b (2026-10-04); a manifest under `~/.zen` is ignored.
    firefox_reading("Zen", ".zen", ".mozilla"),
];

/// What happened to one manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Written now: it was missing, named another host or lacked a field or
    /// extension Wye needs.
    Written,
    /// Already there with everything Wye needs; not touched.
    Current,
    /// Deleted.
    Removed,
    /// A symlink is in its place, so something else (home-manager, for
    /// example) owns the file: left alone, neither written nor deleted.
    Symlink,
    /// A read-only manifest was left alone.
    ReadOnly,
}

/// One manifest Wye wrote, found current, removed or left alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The browser it is for, for example `Firefox`.
    pub browser: &'static str,
    /// The manifest file.
    pub path: PathBuf,
    /// What happened to it.
    pub outcome: Outcome,
}

/// Why the manifests could not be written or removed.
#[derive(Debug, thiserror::Error)]
pub enum NativeMessagingError {
    /// The host program's path is not absolute; browsers need one.
    #[error("the native host path {0} is not absolute")]
    RelativeHost(PathBuf),
    /// Some manifests could not be written; `done` holds the others, and
    /// `failed` names each file with its error.
    #[error("cannot write {failed}")]
    Unwritten { done: Vec<Manifest>, failed: String },
    /// Some manifests could not be removed. `done` holds the removals and
    /// skipped symlinks, and `failed` names each failed path with its error.
    #[error("cannot remove {failed}")]
    Unremoved { done: Vec<Manifest>, failed: String },
}

/// The manifest `dialect` browsers read, starting `host`.
#[must_use]
pub fn manifest(dialect: Dialect, host: &Path) -> Value {
    let base = json!({
        "name": HOST_NAME,
        "description": DESCRIPTION,
        "path": host.to_string_lossy(),
        "type": "stdio",
    });
    let allowed = match dialect {
        Dialect::Chromium => json!({
            "allowed_origins": [
                format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/"),
                format!("chrome-extension://{LEGACY_CHROMIUM_EXTENSION_ID}/"),
            ],
        }),
        Dialect::Firefox => json!({ "allowed_extensions": [FIREFOX_EXTENSION_ID] }),
    };
    merge(base, allowed)
}

/// Merges two manifest objects, taking fields from `extra` over `base`.
fn merge(base: Value, extra: Value) -> Value {
    match (base, extra) {
        (Value::Object(base), Value::Object(extra)) => {
            Value::Object(base.into_iter().chain(extra).collect())
        }
        (base, _) => base,
    }
}

/// Make sure every browser whose directory exists has a manifest starting
/// `host`; returns every such browser's manifest with its [`Outcome`]:
/// written now, already current, or left alone as managed (BEXT-04).
///
/// A manifest is written only where it is missing, names another host or
/// lacks a field or extension Wye needs, so a run that changes nothing
/// touches no file. A rewrite preserves custom fields and allowed extensions.
/// Symlinks and read-only files are left alone.
///
/// # Errors
///
/// [`NativeMessagingError::RelativeHost`] for a relative `host`, else
/// [`NativeMessagingError::Unwritten`] after every browser was tried, so one
/// unwritable directory keeps no other browser from its manifest.
pub fn install(xdg: &XdgDirs, host: &Path) -> Result<Vec<Manifest>, NativeMessagingError> {
    if !host.is_absolute() {
        return Err(NativeMessagingError::RelativeHost(host.to_path_buf()));
    }
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for (location, path) in detected(xdg) {
        match write_if_changed(&path, location.dialect, host) {
            Ok(outcome) => done.push(Manifest {
                browser: location.browser,
                path,
                outcome,
            }),
            Err(error) => failed.push(format!("{}: {error}", path.display())),
        }
    }
    if failed.is_empty() {
        Ok(done)
    } else {
        Err(NativeMessagingError::Unwritten {
            done,
            failed: failed.join("; "),
        })
    }
}

/// Like [`install`], returning only the manifests written now (BEXT-04).
///
/// # Errors
///
/// As [`install`].
pub fn refresh(xdg: &XdgDirs, host: &Path) -> Result<Vec<Manifest>, NativeMessagingError> {
    Ok(install(xdg, host)?
        .into_iter()
        .filter(|manifest| manifest.outcome == Outcome::Written)
        .collect())
}

/// Updates the manifest at `path` for `dialect` and `host`, returning what
/// happened. Symlinks and read-only files are left alone.
///
/// # Errors
///
/// When inspecting, reading, parsing, or writing the manifest fails.
fn write_if_changed(path: &Path, dialect: Dialect, host: &Path) -> io::Result<Outcome> {
    let before = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => return Ok(Outcome::Symlink),
        Ok(meta) if !meta.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        Ok(meta) if meta.permissions().readonly() => return Ok(Outcome::ReadOnly),
        Ok(_) => Some(std::fs::read_to_string(path)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let current = before
        .as_deref()
        .map(serde_json::from_str::<serde_json::Map<String, Value>>)
        .transpose()
        .map_err(io::Error::other)?
        .map(Value::Object);
    let Some(text) = rewrite(dialect, host, current) else {
        return Ok(Outcome::Current);
    };
    atomic::write_if_unchanged(path, &text, before.as_deref()).map(|()| Outcome::Written)
}

/// Returns replacement text for the `dialect` manifest so it starts `host`
/// (BEXT-04), preserving custom fields and allowed IDs from `current`.
/// A missing or non-string description is replaced with Wye's description.
/// Returns `None` if the existing manifest already has the required values.
fn rewrite(dialect: Dialect, host: &Path, current: Option<Value>) -> Option<String> {
    let wanted = manifest(dialect, host);
    let Some(current) = current else {
        return Some(format!("{wanted:#}\n"));
    };
    let key = match dialect {
        Dialect::Chromium => "allowed_origins",
        Dialect::Firefox => "allowed_extensions",
    };
    let ours = list(&wanted, key);
    let theirs = list(&current, key);
    let names_host = ["name", "path", "type"]
        .iter()
        .all(|field| current.get(field) == wanted.get(field));
    let description = current["description"].as_str();
    if names_host && description.is_some() && ours.iter().all(|id| theirs.contains(id)) {
        return None;
    }
    let extra: Vec<Value> = theirs.into_iter().filter(|id| !ours.contains(id)).collect();
    let allowed: Vec<Value> = ours.into_iter().chain(extra).collect();
    let required = json!({
        "name": wanted["name"],
        "description": description.unwrap_or(DESCRIPTION),
        "path": wanted["path"],
        "type": wanted["type"],
        key: allowed,
    });
    let updated = merge(merge(wanted, current), required);
    Some(format!("{updated:#}\n"))
}

/// The entries of the array `manifest` holds under `key`; empty without one.
fn list(manifest: &Value, key: &str) -> Vec<Value> {
    manifest
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Remove Wye's manifests in `xdg` (BEXT-04), including the stale Zen
/// location Wye 1.0.0 used. Returns the removals and managed files left in place.
///
/// # Errors
///
/// [`NativeMessagingError::Unremoved`] if any manifest could not be deleted,
/// after attempting every location.
pub fn remove(xdg: &XdgDirs) -> Result<Vec<Manifest>, NativeMessagingError> {
    let mut done = Vec::new();
    let mut failed = Vec::new();
    let mut seen = Vec::new();
    for (location, path) in LOCATIONS
        .iter()
        .flat_map(|location| {
            let stale = location.hosts_root.map(|_| Location {
                hosts_root: None,
                ..*location
            });
            [Some(*location), stale]
        })
        .flatten()
        .map(|location| (location, manifest_path(xdg, &location)))
    {
        if seen.contains(&path) {
            continue;
        }
        seen.push(path.clone());
        let outcome = match remove_manifest(&path) {
            Ok(Some(outcome)) => outcome,
            Ok(None) => continue,
            Err(error) => {
                failed.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        done.push(Manifest {
            browser: location.browser,
            path,
            outcome,
        });
    }
    if failed.is_empty() {
        Ok(done)
    } else {
        Err(NativeMessagingError::Unremoved {
            done,
            failed: failed.join("; "),
        })
    }
}

/// Removes the manifest at this path, returning the result or absence.
///
/// # Errors
///
/// The path cannot be inspected or the manifest cannot be deleted.
fn remove_manifest(path: &Path) -> io::Result<Option<Outcome>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => return Ok(Some(Outcome::Symlink)),
        Ok(meta) if meta.is_file() && meta.permissions().readonly() => {
            return Ok(Some(Outcome::ReadOnly));
        }
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(io::Error::other("expected a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let before = match atomic::read_for_removal(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match atomic::remove_if_unchanged(path, &before) {
        Ok(()) => Ok(Some(Outcome::Removed)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The directories whose appearance may bring a browser to write a
/// manifest for: each browser's directory under its base and every
/// directory between them, such as `~/.mozilla`, `~/.config/BraveSoftware`
/// and `~/.config/BraveSoftware/Brave-Browser`. The service watches for them
/// so a browser installed while it runs gets its manifest without a restart
/// (BEXT-04).
#[must_use]
pub fn watched_names(xdg: &XdgDirs) -> Vec<PathBuf> {
    let mut names: Vec<PathBuf> = Vec::new();
    for location in LOCATIONS {
        let mut name = base_dir(xdg, location);
        for component in Path::new(location.root).components() {
            name.push(component);
            if !names.contains(&name) {
                names.push(name.clone());
            }
        }
    }
    names
}

/// The manifests Wye would write: one per browser directory that exists.
fn detected(xdg: &XdgDirs) -> impl Iterator<Item = (&'static Location, PathBuf)> + '_ {
    let mut seen = Vec::new();
    LOCATIONS
        .iter()
        .filter(|location| root(xdg, location).is_dir())
        .map(|location| (location, manifest_path(xdg, location)))
        .filter(move |(_, path)| {
            // Firefox and Zen share a manifest: the first browser keeps it.
            let fresh = !seen.contains(path);
            seen.push(path.clone());
            fresh
        })
}

fn base_dir(xdg: &XdgDirs, location: &Location) -> PathBuf {
    match location.base {
        Base::Home => xdg.home.clone(),
        Base::ConfigHome => xdg.config_home.clone(),
    }
}

fn root(xdg: &XdgDirs, location: &Location) -> PathBuf {
    base_dir(xdg, location).join(location.root)
}

fn manifest_path(xdg: &XdgDirs, location: &Location) -> PathBuf {
    base_dir(xdg, location)
        .join(location.hosts_root.unwrap_or(location.root))
        .join(location.hosts)
        .join(format!("{HOST_NAME}.json"))
}

/// The host program to name in the manifests: the first executable
/// `wye-native-host` on the search path, as found there (a profile link such
/// as `/etc/profiles/per-user/…/bin` survives upgrades where the resolved
/// store path would not), else the executable one next to `current_exe`.
#[must_use]
pub fn find_host(xdg: &XdgDirs, current_exe: Option<&Path>) -> Option<PathBuf> {
    let dirs: Vec<PathBuf> = xdg
        .search_path
        .iter()
        .map(PathBuf::as_path)
        .chain(current_exe.and_then(Path::parent))
        .filter(|dir| dir.is_absolute())
        .map(Path::to_path_buf)
        .collect();
    find_program(HOST_PROGRAM, &dirs)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::test_support::Fixture;

    const HOST: &str = "/usr/bin/wye-native-host";

    /// Chromium names the extension by its fixed origin (the current ID first,
    /// then the one Wye 1.0.0 shipped), Firefox by its gecko ID; each manifest
    /// carries only its own family's key.
    #[test]
    fn each_family_allows_only_its_own_extension_id_bext_04() {
        let families = [
            (
                Dialect::Chromium,
                "allowed_origins",
                json!([
                    "chrome-extension://jdcifhpoallkdjnbflfienpboodjfjei/",
                    "chrome-extension://lphepmclmllmbbkjkdhjbdgbjfpmmdnn/",
                ]),
                "allowed_extensions",
            ),
            (
                Dialect::Firefox,
                "allowed_extensions",
                json!(["wye@soldunov.dev"]),
                "allowed_origins",
            ),
        ];
        for (dialect, allowed, ids, absent) in families {
            let manifest = manifest(dialect, Path::new(HOST));
            assert_eq!(manifest["name"], HOST_NAME);
            assert_eq!(manifest["path"], HOST);
            assert_eq!(manifest["type"], "stdio");
            assert_eq!(manifest[allowed], ids, "{dialect:?}");
            assert!(manifest.get(absent).is_none(), "{dialect:?}");
        }
    }

    #[test]
    fn install_writes_only_for_browsers_that_are_there_bext_04() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.xdg.config_home.join("google-chrome")).unwrap();
        fs::create_dir_all(fixture.xdg.home.join(".mozilla/firefox")).unwrap();

        let written = install(&fixture.xdg, Path::new(HOST)).unwrap();

        let browsers: Vec<_> = written.iter().map(|manifest| manifest.browser).collect();
        assert_eq!(browsers, ["Google Chrome", "Firefox"]);
        let chrome = fixture
            .xdg
            .config_home
            .join("google-chrome/NativeMessagingHosts/dev.soldunov.wye.json");
        let firefox = fixture
            .xdg
            .home
            .join(".mozilla/native-messaging-hosts/dev.soldunov.wye.json");
        assert_eq!(written[0].path, chrome);
        assert_eq!(written[1].path, firefox);
        let text: Value = serde_json::from_str(&fs::read_to_string(&firefox).unwrap()).unwrap();
        assert_eq!(text, manifest(Dialect::Firefox, Path::new(HOST)));
        assert!(!fixture.xdg.config_home.join("chromium").exists());
    }

    #[test]
    fn bext_04_an_unwritable_browser_keeps_no_other_from_its_manifest() {
        let fixture = Fixture::new();
        let locked = fixture
            .xdg
            .config_home
            .join("chromium/NativeMessagingHosts");
        fs::create_dir_all(&locked).unwrap();
        fs::create_dir_all(fixture.xdg.home.join(".mozilla/firefox")).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();

        let result = install(&fixture.xdg, Path::new(HOST));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        let Err(NativeMessagingError::Unwritten { done, failed }) = result else {
            panic!("expected a partial write: {result:?}");
        };
        let browsers: Vec<_> = done.iter().map(|manifest| manifest.browser).collect();
        assert_eq!(browsers, ["Firefox"]);
        assert!(done[0].path.is_file());
        assert!(failed.contains("chromium/NativeMessagingHosts"), "{failed}");
    }

    #[test]
    fn installing_again_replaces_the_host_path() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.xdg.config_home.join("chromium")).unwrap();
        install(&fixture.xdg, Path::new("/old/wye-native-host")).unwrap();
        let written = install(&fixture.xdg, Path::new(HOST)).unwrap();
        let text: Value =
            serde_json::from_str(&fs::read_to_string(&written[0].path).unwrap()).unwrap();
        assert_eq!(text["path"], HOST);
    }

    /// The service refreshes the manifests at every start; one that is
    /// already current is not rewritten, so a start that changes nothing
    /// touches nothing.
    #[test]
    fn refresh_writes_only_what_is_missing_or_different_bext_04() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.xdg.config_home.join("chromium")).unwrap();
        fs::create_dir_all(fixture.xdg.home.join(".mozilla")).unwrap();

        let first = refresh(&fixture.xdg, Path::new(HOST)).unwrap();
        assert_eq!(first.len(), 2);
        let chromium = first[0].path.clone();
        let stamp = fs::metadata(&chromium).unwrap().modified().unwrap();

        assert_eq!(
            refresh(&fixture.xdg, Path::new(HOST)).unwrap(),
            [] as [crate::native_messaging::Manifest; 0]
        );
        assert_eq!(
            fs::metadata(&chromium).unwrap().modified().unwrap(),
            stamp,
            "a current manifest is not rewritten"
        );
        assert_eq!(
            install(&fixture.xdg, Path::new(HOST)).unwrap().len(),
            2,
            "install still lists every browser it covers"
        );

        fs::write(&chromium, "{}").unwrap();
        let changed = refresh(&fixture.xdg, Path::new(HOST)).unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].path, chromium);
        let moved = refresh(&fixture.xdg, Path::new("/new/wye-native-host")).unwrap();
        assert_eq!(moved.len(), 2, "a new host path rewrites both");
    }

    /// A symlinked manifest belongs to whatever made the link: install
    /// reports it left alone, refresh skips it, remove keeps it.
    #[test]
    fn a_symlinked_manifest_is_left_alone_bext_04() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.xdg.home.join(".mozilla/native-messaging-hosts")).unwrap();
        let target = fixture.path("managed.json");
        fs::write(&target, "{\"managed\":true}").unwrap();
        let link = fixture
            .xdg
            .home
            .join(".mozilla/native-messaging-hosts/dev.soldunov.wye.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert_eq!(
            refresh(&fixture.xdg, Path::new(HOST)).unwrap(),
            [] as [crate::native_messaging::Manifest; 0]
        );
        let installed = install(&fixture.xdg, Path::new(HOST)).unwrap();
        assert_eq!(
            installed,
            [Manifest {
                browser: "Firefox",
                path: link.clone(),
                outcome: Outcome::Symlink,
            }]
        );
        let removed = remove(&fixture.xdg).unwrap();
        assert_eq!(removed, installed);

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "{\"managed\":true}");
    }

    #[test]
    fn install_tells_written_from_current_bext_04() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.xdg.config_home.join("chromium")).unwrap();
        let outcomes = |host: &str| -> Vec<Outcome> {
            install(&fixture.xdg, Path::new(host))
                .unwrap()
                .into_iter()
                .map(|manifest| manifest.outcome)
                .collect()
        };
        assert_eq!(outcomes(HOST), [Outcome::Written]);
        assert_eq!(outcomes(HOST), [Outcome::Current]);
        assert_eq!(outcomes("/new/wye-native-host"), [Outcome::Written]);
    }

    /// A manifest Wye 1.0.0 wrote (the old origin only) is rewritten, so an
    /// upgrade adds the store ID.
    #[test]
    fn install_rewrites_a_wye_1_0_0_manifest_bext_04() {
        let fixture = Fixture::new();
        let hosts = fixture
            .xdg
            .config_home
            .join("chromium/NativeMessagingHosts");
        fs::create_dir_all(&hosts).unwrap();
        let path = hosts.join(format!("{HOST_NAME}.json"));
        let old = json!({
            "name": HOST_NAME,
            "description": DESCRIPTION,
            "path": HOST,
            "type": "stdio",
            "allowed_origins": [format!("chrome-extension://{LEGACY_CHROMIUM_EXTENSION_ID}/")],
        });
        fs::write(&path, format!("{old:#}\n")).unwrap();

        let installed = install(&fixture.xdg, Path::new(HOST)).unwrap();
        assert_eq!(installed[0].outcome, Outcome::Written);
        let text = fs::read_to_string(&path).unwrap();
        let written: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            written["allowed_origins"],
            json!([
                format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/"),
                format!("chrome-extension://{LEGACY_CHROMIUM_EXTENSION_ID}/"),
            ])
        );
    }

    #[test]
    fn refresh_reports_unreadable_or_malformed_manifests_bext_04() {
        let fixture = Fixture::new();
        let hosts = fixture.xdg.home.join(".mozilla/native-messaging-hosts");
        fs::create_dir_all(&hosts).unwrap();
        let path = hosts.join(format!("{HOST_NAME}.json"));

        for invalid in [b"{".as_slice(), b"[]", b"\xff"] {
            fs::write(&path, invalid).unwrap();
            let result = refresh(&fixture.xdg, Path::new(HOST));
            assert!(
                matches!(result, Err(NativeMessagingError::Unwritten { failed, .. })
                    if failed.contains(&path.display().to_string()))
            );
            assert_eq!(fs::read(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn refresh_preserves_read_only_manifests_bext_04() {
        let fixture = Fixture::new();
        let hosts = fixture.xdg.home.join(".mozilla/native-messaging-hosts");
        fs::create_dir_all(&hosts).unwrap();
        let path = hosts.join(format!("{HOST_NAME}.json"));
        let custom = r#"{"path": "/custom/wye-native-host"}"#;
        fs::write(&path, custom).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();

        assert_eq!(
            refresh(&fixture.xdg, Path::new(HOST)).unwrap(),
            [] as [crate::native_messaging::Manifest; 0]
        );
        let installed = install(&fixture.xdg, Path::new(HOST)).unwrap();
        assert_eq!(installed[0].outcome, Outcome::ReadOnly);
        assert_eq!(remove(&fixture.xdg).unwrap(), installed);
        assert_eq!(fs::read_to_string(path).unwrap(), custom);
    }

    /// A manifest that already starts this host is kept byte for byte, and a
    /// rewrite keeps the extensions the user allowed besides Wye's (BEXT-04).
    /// Install repairs missing or non-string descriptions in existing manifests.
    #[test]
    fn refresh_keeps_what_the_user_added_bext_04() {
        let fixture = Fixture::new();
        let path = fixture
            .xdg
            .config_home
            .join(format!("chromium/NativeMessagingHosts/{HOST_NAME}.json"));
        let local = "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/";
        let without_description = json!({
            "type": "stdio",
            "name": HOST_NAME,
            "path": HOST,
            "custom": {"channel": "local"},
            "allowed_origins": [
                local,
                format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/"),
                format!("chrome-extension://{LEGACY_CHROMIUM_EXTENSION_ID}/"),
            ],
        });
        let custom = merge(
            without_description.clone(),
            json!({"description": "Development host"}),
        )
        .to_string();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &custom).unwrap();

        assert_eq!(
            refresh(&fixture.xdg, Path::new(HOST)).unwrap(),
            [] as [crate::native_messaging::Manifest; 0]
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), custom);

        let moved = "/new/wye-native-host";
        assert_eq!(refresh(&fixture.xdg, Path::new(moved)).unwrap().len(), 1);
        let written: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["path"], moved);
        assert_eq!(written["description"], "Development host");
        assert_eq!(written["custom"], json!({"channel": "local"}));
        assert_eq!(
            written["allowed_origins"],
            json!([
                format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/"),
                format!("chrome-extension://{LEGACY_CHROMIUM_EXTENSION_ID}/"),
                local,
            ])
        );

        for invalid in [
            without_description.clone(),
            merge(without_description, json!({"description": 42})),
        ] {
            fs::write(&path, invalid.to_string()).unwrap();

            let installed = install(&fixture.xdg, Path::new(HOST)).unwrap();
            assert_eq!(installed[0].outcome, Outcome::Written);
            let repaired: Value =
                serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(
                repaired["description"],
                "Wye: send links from the browser to Wye"
            );
            assert_eq!(repaired["custom"], json!({"channel": "local"}));
        }
    }

    /// The directories the service watches: each browser directory and the
    /// ones leading to it, each listed once (BEXT-04).
    #[test]
    fn watched_names_are_the_browser_directories_and_their_parents_bext_04() {
        let fixture = Fixture::new();
        let names = watched_names(&fixture.xdg);
        let config = &fixture.xdg.config_home;
        let home = &fixture.xdg.home;
        for expected in [
            config.join("BraveSoftware"),
            config.join("BraveSoftware/Brave-Browser"),
            config.join("chromium"),
            config.join("mozilla"),
            home.join(".mozilla"),
            home.join(".zen"),
        ] {
            assert!(names.contains(&expected), "{}", expected.display());
        }
        let unique: std::collections::BTreeSet<_> = names.iter().collect();
        assert_eq!(unique.len(), names.len(), "{names:?}");
    }

    #[test]
    fn a_relative_host_is_refused() {
        let fixture = Fixture::new();
        assert!(matches!(
            install(&fixture.xdg, Path::new("wye-native-host")),
            Err(NativeMessagingError::RelativeHost(_))
        ));
    }

    #[test]
    fn remove_deletes_what_install_wrote_and_nothing_else() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.xdg.home.join(".librewolf")).unwrap();
        let other = fixture
            .xdg
            .home
            .join(".librewolf/native-messaging-hosts/other.json");
        fs::create_dir_all(other.parent().unwrap()).unwrap();
        fs::write(&other, "{}").unwrap();
        install(&fixture.xdg, Path::new(HOST)).unwrap();

        let removed = remove(&fixture.xdg).unwrap();

        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].browser, "LibreWolf");
        assert!(!removed[0].path.exists());
        assert!(other.exists());
        assert_eq!(
            remove(&fixture.xdg).unwrap(),
            [] as [crate::native_messaging::Manifest; 0]
        );
    }

    /// Installs the host for a user whose home holds the browser directories
    /// `dirs`; returns the fixture and the manifests written.
    fn installed_for(dirs: &[&str]) -> (Fixture, Vec<Manifest>) {
        let fixture = Fixture::new();
        for dir in dirs {
            fs::create_dir_all(fixture.xdg.home.join(dir)).unwrap();
        }
        let written = install(&fixture.xdg, Path::new(HOST)).unwrap();
        (fixture, written)
    }

    /// Zen is detected by `~/.zen` but reads Firefox's directory (verified
    /// with Zen 1.22.3b): the manifest goes there, not under `~/.zen`
    /// (BEXT-04).
    #[test]
    fn zen_alone_gets_its_manifest_in_the_mozilla_directory_bext_04() {
        let (fixture, written) = installed_for(&[".zen"]);

        let path = fixture
            .xdg
            .home
            .join(".mozilla/native-messaging-hosts/dev.soldunov.wye.json");
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].browser, "Zen");
        assert_eq!(written[0].path, path);
        assert!(path.is_file());
        assert!(
            !fixture
                .xdg
                .home
                .join(".zen/native-messaging-hosts")
                .exists()
        );
    }

    /// With both browsers present, install and refresh each list the shared
    /// manifest once (BEXT-04).
    #[test]
    fn firefox_and_zen_share_one_manifest_listed_once_bext_04() {
        let (fixture, written) = installed_for(&[".mozilla", ".zen"]);

        assert_eq!(written.len(), 1);
        assert_eq!(written[0].browser, "Firefox");
        assert_eq!(
            refresh(&fixture.xdg, Path::new("/new/host")).unwrap().len(),
            1
        );
    }

    /// A manifest an older Wye left under `~/.zen` goes with the shared one
    /// (BEXT-04).
    #[test]
    fn remove_deletes_the_shared_manifest_and_the_stale_zen_one_bext_04() {
        let (fixture, _) = installed_for(&[".mozilla"]);
        let stale = fixture
            .xdg
            .home
            .join(".zen/native-messaging-hosts/dev.soldunov.wye.json");
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        fs::write(&stale, "{}").unwrap();

        let removed = remove(&fixture.xdg).unwrap();

        let browsers: Vec<_> = removed.iter().map(|manifest| manifest.browser).collect();
        assert_eq!(browsers, ["Firefox", "Zen"]);
        assert_eq!(removed[1].path, stale);
        assert!(!stale.exists());
        assert_eq!(
            remove(&fixture.xdg).unwrap(),
            [] as [crate::native_messaging::Manifest; 0]
        );
    }

    #[test]
    fn the_host_is_found_on_the_path_before_next_to_wye() {
        let fixture = Fixture::new();
        let beside = fixture.path("store/bin");
        fs::create_dir_all(&beside).unwrap();
        let sibling = beside.join(HOST_PROGRAM);
        fs::write(&sibling, "").unwrap();
        let exe = beside.join("wye");
        assert_eq!(find_host(&fixture.xdg, Some(&exe)), None, "not executable");
        fs::set_permissions(&sibling, fs::Permissions::from_mode(0o755)).unwrap();
        fixture.write(&format!("bin/{HOST_PROGRAM}"), "");
        assert_eq!(
            find_host(&fixture.xdg, Some(&exe)),
            Some(beside.join(HOST_PROGRAM))
        );
        let on_path = fixture.program(HOST_PROGRAM);
        assert_eq!(find_host(&fixture.xdg, Some(&exe)), Some(on_path));
        assert_eq!(
            find_host(&fixture.xdg, None).map(|p| p.is_file()),
            Some(true)
        );
    }
}
