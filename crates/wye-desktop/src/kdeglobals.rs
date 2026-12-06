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
use std::io::{self, BufRead as _, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock};

use wye_core::DesktopId;

use crate::default_browser::{
    DefaultBrowserError, ensure_writable, read_existing, remove_key, set_keys,
};
use crate::xdg::XdgDirs;
use crate::{atomic, keyfile};

const FILE: &str = "kdeglobals";
/// The lower-priority global defaults file also read by `KConfig`.
const SYSTEM_FILE: &str = "system.kdeglobals";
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

/// The local and inherited Plasma settings paths in descending XDG precedence.
pub fn lookup_files(xdg: &XdgDirs) -> impl Iterator<Item = PathBuf> + '_ {
    std::iter::once(path(xdg)).chain(inherited_files(xdg))
}

/// The XDG global defaults read before the local `kdeglobals` in descending priority.
fn inherited_files(xdg: &XdgDirs) -> impl DoubleEndedIterator<Item = PathBuf> + '_ {
    std::iter::once(xdg.config_home.join(SYSTEM_FILE))
        .chain(xdg.config_dirs.iter().map(|dir| dir.join(FILE)))
        .chain(xdg.config_dirs.iter().map(|dir| dir.join(SYSTEM_FILE)))
}

/// True when the session is KDE Plasma.
#[must_use]
pub fn is_kde(xdg: &XdgDirs) -> bool {
    xdg.current_desktops
        .iter()
        .any(|desktop| desktop.eq_ignore_ascii_case("KDE"))
}

/// The effective `BrowserApplication` in the XDG configuration layers,
/// or `None` if no browser is configured.
#[must_use]
pub fn browser(xdg: &XdgDirs) -> Option<String> {
    let found = || -> Result<Option<String>, DefaultBrowserError> {
        let local = read_existing(&path(xdg))?.as_deref().and_then(stored_value);
        let system = inherited(xdg)?;
        Ok(effective(local.as_ref(), system.as_ref())
            .filter(|setting| !setting.value.is_empty())
            .map(|setting| setting.value.clone()))
    };
    found()
        .inspect_err(|error| tracing::warn!(%error, "cannot read Plasma's default browser"))
        .ok()
        .flatten()
}

/// Reads system `kdeglobals` files in `KConfig`'s low-to-high precedence
/// order. An immutable setting blocks overrides by all later layers.
///
/// # Errors
///
/// A system file cannot be read.
fn inherited(xdg: &XdgDirs) -> Result<Option<(PathBuf, Setting)>, DefaultBrowserError> {
    let mut system: Option<(PathBuf, Setting)> = None;
    for path in inherited_files(xdg).rev() {
        let Some(mut setting) = read_existing(&path)?.as_deref().and_then(stored_value) else {
            continue;
        };
        if setting.key.is_none() {
            setting.value = system.map_or_else(String::new, |(_, lower)| lower.value);
        }
        let immutable = setting.immutable;
        system = Some((path, setting));
        if immutable {
            break;
        }
    }
    Ok(system)
}

/// Chooses the effective browser from the local and inherited settings.
fn effective<'a>(
    local: Option<&'a Setting>,
    system: Option<&'a (PathBuf, Setting)>,
) -> Option<&'a Setting> {
    let system = system.map(|(_, setting)| setting);
    system
        .filter(|setting| setting.immutable)
        .or_else(|| local.filter(|setting| setting.key.is_some()))
        .or(system)
        .or(local)
}

/// The stored browser choice and whether `KConfig` prevents editing it.
struct Setting {
    key: Option<&'static str>,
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
                    Some(Setting {
                        key: Some(key),
                        value,
                        immutable,
                    })
                })
        })
        .or_else(|| {
            (file_locked || locked.is_some()).then(|| Setting {
                key: None,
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
    plan_for(xdg, &path, id, stored_value(&text))
}

/// Plans setting `id` at the local path given its current browser key and
/// the inherited settings in the XDG directories. The undo value is local.
///
/// # Errors
///
/// A conflicting immutable key or managed file, or failed file inspection.
fn plan_for(
    xdg: &XdgDirs,
    path: &Path,
    id: &DesktopId,
    local: Option<Setting>,
) -> Result<Plan, DefaultBrowserError> {
    let system = inherited(xdg)?;
    let current = effective(local.as_ref(), system.as_ref());
    if current.is_some_and(|setting| {
        setting.value == id.as_str() || setting.immutable && setting.value.is_empty()
    }) {
        return Ok(Plan::Keep);
    }
    if let Some((path, _)) = system.as_ref().filter(|(_, setting)| setting.immutable) {
        return Err(DefaultBrowserError::Managed { path: path.clone() });
    }
    match check_edit(
        path,
        local.as_ref().is_some_and(|setting| setting.immutable),
    ) {
        Err(DefaultBrowserError::Managed { .. }) if current.is_none() => return Ok(Plan::Keep),
        writable => writable?,
    }
    Ok(Plan::Set {
        previous: local.map(remembered),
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
    let key = current
        .as_ref()
        .and_then(|setting| setting.key)
        .unwrap_or(BROWSER_KEY);
    if plan_for(xdg, &path, id, current)? != *plan {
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
    if key == Some(BROWSER_KEY_EXPANDED) {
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
    let before = read_existing(&path)?;
    let local = before.as_deref().and_then(stored_value);
    let system = inherited(xdg)?;
    let ours = |setting: &Setting| setting.value == wye.as_str();
    if let Some((source, setting)) = system.as_ref().filter(|(_, setting)| ours(setting)) {
        if setting.immutable || local.is_none() {
            return Err(DefaultBrowserError::Managed {
                path: source.clone(),
            });
        }
        if local.as_ref().is_some_and(|setting| setting.key.is_none()) {
            return Err(DefaultBrowserError::Managed { path });
        }
    }
    let Some(setting) = local.filter(ours) else {
        return Ok(None);
    };
    check_edit(&path, setting.immutable)?;
    Ok(before.zip(setting.key))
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
    let previous = previous.map(str::trim);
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
    let system = inherited(xdg)?;
    let local = stored_value(&updated);
    if effective(local.as_ref(), system.as_ref())
        .is_some_and(|setting| setting.value == wye.as_str())
    {
        return Err(DefaultBrowserError::Managed {
            path: system
                .filter(|(_, setting)| setting.value == wye.as_str())
                .map_or_else(|| path.clone(), |(source, _)| source),
        });
    }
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
    ensure_writable(path)?;
    atomic::write_if_unchanged(path, text, before).map_err(failed)
}

/// `KConfig` treats its short-lived writer lock as stale after 20 seconds.
const KCONFIG_STALE_LOCK: Duration = Duration::from_secs(20);

/// How long a registration waits for a concurrent `KConfig` save.
const KCONFIG_LOCK_WAIT: Duration = Duration::from_secs(1);
/// Interval between attempts to publish the writer lock.
const KCONFIG_LOCK_POLL: Duration = Duration::from_millis(50);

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
        let deadline = Instant::now() + KCONFIG_LOCK_WAIT;
        let file = loop {
            match temp.persist_noclobber(&lock_path) {
                Ok(file) => break file,
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    temp = error.file;
                    let cleared = Self::clear_stale(&lock_path).map_err(failed)?;
                    if Instant::now() >= deadline {
                        return Err(failed(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "another process holds KConfig's writer lock; try again",
                        )));
                    }
                    if !cleared {
                        std::thread::sleep(KCONFIG_LOCK_POLL);
                    }
                }
                Err(error) => return Err(failed(error.error)),
            }
        };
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
        let existing = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        if !Self::unowned_and_stale(&existing, &before)? {
            return Ok(false);
        }
        let current = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        let same = |meta: &fs::Metadata| meta.ino() == before.ino() && meta.dev() == before.dev();
        if !same(&existing.metadata()?) || !same(&current) {
            return Ok(false);
        }
        fs::remove_file(path)?;
        Ok(true)
    }
    /// Takes an exclusive flock on `file` when available. Returns true if
    /// the lock is also stale by its observed metadata or its saved owner.
    /// The caller keeps the file open through the unlink.
    ///
    /// # Errors
    ///
    /// The lock cannot be acquired or inspected.
    fn unowned_and_stale(file: &File, before: &fs::Metadata) -> io::Result<bool> {
        match flock(file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        let expired = before
            .modified()?
            .elapsed()
            .is_ok_and(|age| age > KCONFIG_STALE_LOCK);
        Ok(expired || Self::owner_gone(file)?)
    }

    /// Whether a `QLockFile` names a local process that no longer exists.
    ///
    /// # Errors
    ///
    /// The lock cannot be read.
    fn owner_gone(file: &File) -> io::Result<bool> {
        let mut lines = io::BufReader::new(file.take(4096)).lines().take(4);
        let Some(pid) = lines
            .next()
            .transpose()?
            .and_then(|line| line.parse::<u32>().ok())
        else {
            return Ok(false);
        };
        let machine = lines.nth(2).transpose()?.unwrap_or_default();
        let local = machine.is_empty()
            || fs::read_to_string("/etc/machine-id").is_ok_and(|id| id.trim() == machine);
        Ok(local
            && fs::metadata(Path::new("/proc").join(pid.to_string()))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound))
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
