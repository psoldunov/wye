//! Plasma's own default-browser setting (DEF-02): `BrowserApplication` in the
//! `[General]` group of `$XDG_CONFIG_HOME/kdeglobals`.
//!
//! KDE applications (KIO's `OpenUrlJob`, and `xdg-settings` on Plasma) read
//! this key before they fall back to the `text/html` association, so on KDE
//! it is set next to `mimeapps.list`. The value is the desktop file name,
//! `firefox.desktop`; older setups hold a command prefixed with `!`. The
//! previous value is returned to the caller, who keeps it (DEF-05) and hands
//! it back to [`restore_browser`] when Wye stops being the default.
//!
//! Only `kdeglobals` itself is touched, and Wye sets the key only when the
//! session is KDE (`XDG_CURRENT_DESKTOP` contains `KDE`); taking it back
//! works in any session. Wye holds `KConfig`'s writer lock from the read
//! through the atomic replacement and preserves all unrelated lines.
//! A symlink or read-only file is
//! managed elsewhere (home-manager, say) and gives
//! [`DefaultBrowserError::Managed`].

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{FlockOperation, flock};

use wye_core::DesktopId;

use crate::default_browser::{
    DefaultBrowserError, ensure_writable, read_existing, remove_key, set_keys,
};
use crate::xdg::XdgDirs;
use crate::{atomic, keyfile};

const FILE: &str = "kdeglobals";
const GROUP: &str = "General";
/// The `KConfig` header marking the whole file immutable.
const IMMUTABLE_FILE: &str = "[$i]";
/// Name produced by the keyfile reader for `[General][$i]`.
const IMMUTABLE_GROUP: &str = "General][$i";
/// The key KDE reads the default browser from.
pub const BROWSER_KEY: &str = "BrowserApplication";
/// The same key with `KConfig`'s "expand variables" flag, which some files
/// carry.
const BROWSER_KEY_EXPANDED: &str = "BrowserApplication[$e]";
/// `KConfig` immutable browser keys, including the expanded forms.
const IMMUTABLE_KEYS: [&str; 3] = [
    "BrowserApplication[$i]",
    "BrowserApplication[$ie]",
    "BrowserApplication[$ei]",
];
/// Marks a remembered value that was stored under [`BROWSER_KEY_EXPANDED`],
/// so restoring it keeps the flag. No browser value starts with `[`.
const EXPANDED_MARK: &str = "[$e]";

/// `$XDG_CONFIG_HOME/kdeglobals`.
#[must_use]
pub fn path(xdg: &XdgDirs) -> PathBuf {
    xdg.config_home.join(FILE)
}

/// True when the session is KDE Plasma.
#[must_use]
pub fn is_kde(xdg: &XdgDirs) -> bool {
    xdg.current_desktops
        .iter()
        .any(|desktop| desktop.eq_ignore_ascii_case("KDE"))
}

/// The value of `BrowserApplication` as stored, or `None` when `kdeglobals`
/// is missing or has no such key.
#[must_use]
pub fn browser(xdg: &XdgDirs) -> Option<String> {
    let text = std::fs::read_to_string(path(xdg)).ok()?;
    stored_value(&text).and_then(|setting| (!setting.value.is_empty()).then_some(setting.value))
}

/// The stored browser choice and whether `KConfig` prevents editing it.
struct Setting {
    key: &'static str,
    value: String,
    immutable: bool,
}

/// The effective browser key and value in `text`, including an immutable
/// empty choice. An immutable group with no key also prevents a write.
fn stored_value(text: &str) -> Option<Setting> {
    let groups = keyfile::parse(text);
    let locked = groups.iter().find(|group| group.name == IMMUTABLE_GROUP);
    let file_locked = text.lines().any(|line| line.trim() == IMMUTABLE_FILE);
    locked
        .into_iter()
        .chain(groups.iter().filter(|group| group.name == GROUP))
        .find_map(|group| {
            IMMUTABLE_KEYS
                .into_iter()
                .chain([BROWSER_KEY, BROWSER_KEY_EXPANDED])
                .find_map(|key| {
                    let value = group.get(key)?.trim().to_owned();
                    let immutable =
                        file_locked || locked.is_some() || IMMUTABLE_KEYS.contains(&key);
                    (immutable || !value.is_empty()).then_some(Setting {
                        key,
                        value,
                        immutable,
                    })
                })
        })
        .or_else(|| {
            (file_locked || locked.is_some()).then(|| Setting {
                key: BROWSER_KEY,
                value: String::new(),
                immutable: true,
            })
        })
}

/// What changing the browser has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Nothing to write: the session is not KDE, `kdeglobals` names the
    /// browser already, or it is managed elsewhere and names none, so KDE
    /// applications follow `mimeapps.list`. The caller's remembered previous
    /// value stays as it is.
    Keep,
    /// `kdeglobals` has to change. `previous` is what it holds now, as
    /// [`restore_browser`] takes it: the stored value, marked when its key
    /// carries the expand flag.
    Set { previous: Option<String> },
}

/// What setting the browser to `id` in the session at `xdg` would do.
///
/// # Errors
///
/// As [`plan_for`] or when the file cannot be read.
pub(crate) fn preview(xdg: &XdgDirs, id: &DesktopId) -> Result<Plan, DefaultBrowserError> {
    if !is_kde(xdg) {
        return Ok(Plan::Keep);
    }
    let path = path(xdg);
    let text = read_existing(&path)?.unwrap_or_default();
    plan_for(&path, id, stored_value(&text))
}

/// Plans setting `id` at `path` given the file's `current` browser key and value.
///
/// # Errors
///
/// A conflicting immutable key or managed file, or failed file inspection.
fn plan_for(
    path: &Path,
    id: &DesktopId,
    current: Option<Setting>,
) -> Result<Plan, DefaultBrowserError> {
    if current.as_ref().is_some_and(|setting| {
        setting.value == id.as_str() || setting.immutable && setting.value.is_empty()
    }) {
        return Ok(Plan::Keep);
    }
    match check_edit(
        path,
        current.as_ref().is_some_and(|setting| setting.immutable),
    ) {
        Err(DefaultBrowserError::Managed { .. }) if current.is_none() => return Ok(Plan::Keep),
        writable => writable?,
    }
    Ok(Plan::Set {
        previous: current.map(remembered),
    })
}

/// Applies the saved `plan` for `id` in `xdg` (DEF-02), using the fresh file
/// text for unrelated keys. Returns false if the plan no longer matches.
///
/// # Errors
///
/// A conflicting immutable or managed setting, or a read or write failure.
pub(crate) fn apply(
    xdg: &XdgDirs,
    id: &DesktopId,
    plan: &Plan,
) -> Result<bool, DefaultBrowserError> {
    if !is_kde(xdg) {
        return Ok(true);
    }
    if *plan == Plan::Keep {
        return Ok(preview(xdg, id)? == *plan);
    }
    let path = path(xdg);
    let _lock = KConfigLock::acquire(&path)?;
    let before = read_existing(&path)?;
    let text = before.as_deref().unwrap_or_default();
    let current = stored_value(text);
    let key = current.as_ref().map_or(BROWSER_KEY, |setting| setting.key);
    if plan_for(&path, id, current)? != *plan {
        return Ok(false);
    }
    write(
        &path,
        before.as_deref(),
        &set_keys(text, GROUP, &[(key, id.as_str())]),
    )?;
    Ok(true)
}

/// Checks whether the setting in `path` can be edited given its `immutable` flag.
///
/// # Errors
///
/// An immutable key, a managed file, or a file inspection failure.
fn check_edit(path: &Path, immutable: bool) -> Result<(), DefaultBrowserError> {
    if immutable {
        return Err(DefaultBrowserError::Managed {
            path: path.to_owned(),
        });
    }
    ensure_writable(path)
}

/// The value to remember for what [`stored_value`] found.
fn remembered(Setting { key, value, .. }: Setting) -> String {
    if key == BROWSER_KEY_EXPANDED {
        format!("{EXPANDED_MARK}{value}")
    } else {
        value
    }
}

/// `kdeglobals` and the key under which it names `wye`, or `None` when it
/// does not: what [`restore_browser`] has to undo, in any session.
///
/// # Errors
///
/// As [`restore_browser`], except for writing.
pub(crate) fn held(
    xdg: &XdgDirs,
    wye: &DesktopId,
) -> Result<Option<(String, &'static str)>, DefaultBrowserError> {
    let path = path(xdg);
    let Some(text) = read_existing(&path)? else {
        return Ok(None);
    };
    let Some(setting) = stored_value(&text).filter(|setting| setting.value == wye.as_str()) else {
        return Ok(None);
    };
    check_edit(&path, setting.immutable)?;
    Ok(Some((text, setting.key)))
}

/// Undoes [`apply`] (DEF-05): puts `previous` back as it was stored,
/// expand flag included, or removes the key when there was none, but only
/// while `kdeglobals` still names `wye`, so a browser the user chose in the
/// meantime is not undone. It runs in any session: what Wye wrote on Plasma
/// has to go even when the user stops from another desktop.
///
/// # Errors
///
/// Returns [`DefaultBrowserError::Managed`] when `kdeglobals` names `wye` and
/// is a symlink or read-only, and [`DefaultBrowserError::Io`] when reading or
/// writing fails.
pub(crate) fn restore_browser(
    xdg: &XdgDirs,
    wye: &DesktopId,
    previous: Option<&str>,
) -> Result<(), DefaultBrowserError> {
    if held(xdg, wye)?.is_none() {
        return Ok(());
    }
    let path = path(xdg);
    let _lock = KConfigLock::acquire(&path)?;
    let Some((text, key)) = held(xdg, wye)? else {
        return Ok(());
    };
    let previous = previous.map(str::trim).filter(|value| !value.is_empty());
    let plain = remove_key(
        &remove_key(&text, GROUP, BROWSER_KEY_EXPANDED),
        GROUP,
        BROWSER_KEY,
    );
    let updated = match previous {
        Some(value) => match value.strip_prefix(EXPANDED_MARK) {
            Some(expanded) => set_keys(
                &remove_key(&text, GROUP, BROWSER_KEY),
                GROUP,
                &[(BROWSER_KEY_EXPANDED, expanded)],
            ),
            None if key == BROWSER_KEY => set_keys(&text, GROUP, &[(key, value)]),
            None => set_keys(&plain, GROUP, &[(BROWSER_KEY, value)]),
        },
        None => plain,
    };
    write(&path, Some(&text), &updated)
}

/// Replaces the file at the path with the new text while it still contains
/// the expected snapshot. The caller holds `KConfig`'s writer lock.
///
/// # Errors
///
/// The file changed outside `KConfig`'s lock or could not be written.
fn write(path: &Path, before: Option<&str>, text: &str) -> Result<(), DefaultBrowserError> {
    let failed = |source| DefaultBrowserError::Io {
        path: path.to_owned(),
        source,
    };
    let temp = atomic::stage(path, text.as_bytes(), Some(path)).map_err(failed)?;
    ensure_writable(path)?;
    if read_existing(path)?.as_deref() != before {
        return Err(failed(io::Error::other(
            "kdeglobals changed during registration; try again",
        )));
    }
    atomic::persist(temp, path, before.is_none()).map_err(failed)
}

/// `KConfig` treats its short-lived writer lock as stale after 20 seconds.
const KCONFIG_STALE_LOCK: Duration = Duration::from_secs(20);

/// The Linux `KConfig` INI backend's sibling lock file. Qt also takes an
/// exclusive flock on the lock's inode when removing stale files.
struct KConfigLock {
    path: PathBuf,
    _file: File,
}

impl KConfigLock {
    /// Takes the lock compatible with `QLockFile` for the supplied config path.
    /// Prepares and flocks the inode before atomically publishing its name.
    ///
    /// # Errors
    ///
    /// A concurrent writer holds the lock or the lock cannot be created.
    fn acquire(path: &Path) -> Result<Self, DefaultBrowserError> {
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let lock_path = PathBuf::from(lock_path);
        let failed = |source| DefaultBrowserError::Io {
            path: lock_path.clone(),
            source,
        };
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(dir).map_err(failed)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
        flock(temp.as_file(), FlockOperation::LockExclusive)
            .map_err(|error| failed(error.into()))?;
        let exe = std::env::current_exe().map_err(failed)?;
        let name = exe.file_name().unwrap_or(exe.as_os_str()).to_string_lossy();
        writeln!(temp, "{}\n{name}\n\n\n", std::process::id()).map_err(failed)?;
        temp.as_file().sync_all().map_err(failed)?;
        let publish = |temp: tempfile::NamedTempFile| temp.persist_noclobber(&lock_path);
        let installed = match publish(temp) {
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                if !Self::clear_stale(&lock_path).map_err(failed)? {
                    return Err(failed(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "another process holds KConfig's writer lock; try again",
                    )));
                }
                publish(error.file)
            }
            result => result,
        };
        let file = installed.map_err(|error| failed(error.error))?;
        Ok(Self {
            path: lock_path,
            _file: file,
        })
    }

    /// Removes an expired lock at the path only if its inode can be locked
    /// and still occupies that path. Returns true if publication can be retried.
    ///
    /// # Errors
    ///
    /// The lock cannot be inspected or an expired lock cannot be removed.
    fn clear_stale(path: &Path) -> io::Result<bool> {
        let before = match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        if !before
            .modified()?
            .elapsed()
            .is_ok_and(|age| age > KCONFIG_STALE_LOCK)
        {
            return Ok(false);
        }
        let existing = match OpenOptions::new()
            .write(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        match flock(&existing, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        let same = |meta: &fs::Metadata| meta.ino() == before.ino() && meta.dev() == before.dev();
        if !same(&existing.metadata()?) || !same(&fs::symlink_metadata(path)?) {
            return Ok(false);
        }
        fs::remove_file(path)?;
        Ok(true)
    }
}

impl Drop for KConfigLock {
    /// Removes our lock name before releasing the flock held by this guard.
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.path) {
            tracing::warn!(path = %self.path.display(), %error, "cannot remove KConfig writer lock");
        }
    }
}

#[cfg(test)]
mod tests;
