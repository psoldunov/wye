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
/// The key KDE reads the default browser from.
pub const BROWSER_KEY: &str = "BrowserApplication";
/// The same key with `KConfig`'s "expand variables" flag, which some files
/// carry.
const BROWSER_KEY_EXPANDED: &str = "BrowserApplication[$e]";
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
    stored_value(&text).map(|(_, value)| value)
}

/// The key of `text` that holds the browser, and its value.
fn stored_value(text: &str) -> Option<(&'static str, String)> {
    let groups = keyfile::parse(text);
    groups
        .iter()
        .filter(|group| group.name == GROUP)
        .find_map(|group| {
            [BROWSER_KEY, BROWSER_KEY_EXPANDED]
                .into_iter()
                .find_map(|key| {
                    let value = group.get(key)?.trim().to_owned();
                    (!value.is_empty()).then_some((key, value))
                })
        })
}

/// What [`set_browser`] has to do.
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
    Set {
        previous: Option<String>,
        key: &'static str,
        text: String,
    },
}

/// What [`set_browser`] with `id` would do, without changing anything.
///
/// # Errors
///
/// As [`set_browser`], except for writing.
pub(crate) fn preview(xdg: &XdgDirs, id: &DesktopId) -> Result<Plan, DefaultBrowserError> {
    if !is_kde(xdg) {
        return Ok(Plan::Keep);
    }
    let path = path(xdg);
    let text = read_existing(&path)?.unwrap_or_default();
    let current = stored_value(&text);
    if current
        .as_ref()
        .is_some_and(|(_, value)| value == id.as_str())
    {
        return Ok(Plan::Keep);
    }
    match ensure_writable(&path) {
        Err(DefaultBrowserError::Managed { .. }) if current.is_none() => return Ok(Plan::Keep),
        writable => writable?,
    }
    Ok(Plan::Set {
        key: current.as_ref().map_or(BROWSER_KEY, |(key, _)| *key),
        previous: current.map(remembered),
        text,
    })
}

/// Sets `BrowserApplication` to `id` on KDE (DEF-02), when it has to change
/// ([`preview`]), and returns what it did.
///
/// # Errors
///
/// Returns [`DefaultBrowserError::Managed`] when `kdeglobals` names another
/// browser and is a symlink or read-only, and [`DefaultBrowserError::Io`]
/// when reading or writing fails.
pub(crate) fn set_browser(xdg: &XdgDirs, id: &DesktopId) -> Result<Plan, DefaultBrowserError> {
    let plan = preview(xdg, id)?;
    if let Plan::Set { key, text, .. } = &plan {
        let path = path(xdg);
        match xdg.find_program(KWRITECONFIG) {
            Some(program) => kwriteconfig(&program, &path, Some(id.as_str()))?,
            None => write(&path, &set_keys(text, GROUP, &[(key, id.as_str())]))?,
        }
    }
    Ok(plan)
}

/// The value to remember for what [`stored_value`] found.
fn remembered((key, value): (&str, String)) -> String {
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
    let Some((key, _)) = stored_value(&text).filter(|(_, value)| value == wye.as_str()) else {
        return Ok(None);
    };
    ensure_writable(&path)?;
    Ok(Some((text, key)))
}

/// Undoes [`set_browser`] (DEF-05): puts `previous` back as it was stored,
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
