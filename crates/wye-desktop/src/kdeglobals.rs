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
//! works in any session. The change goes through
//! `kwriteconfig6` when it is on `PATH` (always on Plasma), which takes
//! `KConfig`'s lock, so a Plasma process saving `kdeglobals` at the same
//! moment loses nothing. Without it, every other line is kept byte for byte
//! and the file is replaced atomically. A symlink or read-only file is
//! managed elsewhere (home-manager, say) and gives
//! [`DefaultBrowserError::Managed`].

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use wye_core::DesktopId;

use crate::default_browser::{
    DefaultBrowserError, ensure_writable, read_existing, remove_key, set_keys,
};
use crate::xdg::XdgDirs;
use crate::{atomic, keyfile};

const FILE: &str = "kdeglobals";
/// Plasma's command-line `KConfig` writer.
const KWRITECONFIG: &str = "kwriteconfig6";
const GROUP: &str = "General";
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
    locked
        .into_iter()
        .chain(groups.iter().filter(|group| group.name == GROUP))
        .find_map(|group| {
            IMMUTABLE_KEYS
                .into_iter()
                .chain([BROWSER_KEY, BROWSER_KEY_EXPANDED])
                .find_map(|key| {
                    let value = group.get(key)?.trim().to_owned();
                    let immutable = locked.is_some() || IMMUTABLE_KEYS.contains(&key);
                    (immutable || !value.is_empty()).then_some(Setting {
                        key,
                        value,
                        immutable,
                    })
                })
        })
        .or_else(|| {
            locked.map(|_| Setting {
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
    let path = path(xdg);
    let text = read_existing(&path)?.unwrap_or_default();
    let current = stored_value(&text);
    let key = current.as_ref().map_or(BROWSER_KEY, |setting| setting.key);
    if plan_for(&path, id, current)? != *plan {
        return Ok(false);
    }
    if matches!(plan, Plan::Set { .. }) {
        match xdg.find_program(KWRITECONFIG) {
            Some(program) => kwriteconfig(&program, &path, Some(id.as_str()))?,
            None => write(&path, &set_keys(&text, GROUP, &[(key, id.as_str())]))?,
        }
    }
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
    let Some((text, key)) = held(xdg, wye)? else {
        return Ok(());
    };
    let path = path(xdg);
    let previous = previous.map(str::trim).filter(|value| !value.is_empty());
    if let Some(expanded) = previous.and_then(|value| value.strip_prefix(EXPANDED_MARK)) {
        let plain = remove_key(&text, GROUP, BROWSER_KEY);
        return write(
            &path,
            &set_keys(&plain, GROUP, &[(BROWSER_KEY_EXPANDED, expanded)]),
        );
    }
    if let Some(program) = xdg.find_program(KWRITECONFIG) {
        return kwriteconfig(&program, &path, previous);
    }
    let updated = match previous {
        Some(previous) => set_keys(&text, GROUP, &[(key, previous)]),
        None => remove_key(&text, GROUP, key),
    };
    write(&path, &updated)
}

/// Set `BrowserApplication` in `path` to `value`, or delete it for `None`,
/// with `kwriteconfig6` at `program`.
fn kwriteconfig(
    program: &Path,
    path: &Path,
    value: Option<&str>,
) -> Result<(), DefaultBrowserError> {
    let mut command = Command::new(program);
    command
        .arg("--file")
        .arg(path)
        .args(["--group", GROUP, "--key", BROWSER_KEY]);
    match value {
        Some(value) => command.arg("--").arg(value),
        None => command.arg("--delete"),
    };
    let failed = |source: io::Error| DefaultBrowserError::Io {
        path: path.to_path_buf(),
        source,
    };
    let output = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(failed)?;
    if output.status.success() {
        return Ok(());
    }
    Err(failed(io::Error::other(format!(
        "{KWRITECONFIG} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    ))))
}

/// Replaces `path` with `text` atomically, keeping its permissions.
///
/// # Errors
///
/// [`DefaultBrowserError::Io`] when writing fails.
fn write(path: &Path, text: &str) -> Result<(), DefaultBrowserError> {
    atomic::write(path, text.as_bytes(), Some(path)).map_err(|source| DefaultBrowserError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests;
