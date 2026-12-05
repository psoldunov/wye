//! Reading and setting the default web browser in `mimeapps.list`
//! (DEF-02, DEF-03, DEF-07; [Association between MIME types and applications]).
//!
//! [Association between MIME types and applications]: https://specifications.freedesktop.org/mime-apps-spec/latest/

use std::fs;
use std::path::{Path, PathBuf};

use wye_core::DesktopId;

mod added;
mod registration;

pub use self::added::{release_html, remove_html_association};
pub use self::registration::{
    ChangeError, Registration, Released, make_default, registration, rememberable,
    stop_being_default,
};
use crate::discovery::find_entry;
use crate::launch::WYE_DESKTOP_ID;
use crate::xdg::XdgDirs;
use crate::{atomic, keyfile};

const DEFAULTS_GROUP: &str = "Default Applications";
const MIMEAPPS: &str = "mimeapps.list";
const HTTP: &str = "x-scheme-handler/http";
const HTTPS: &str = "x-scheme-handler/https";
/// Registered only when the user opts in (DEF-07).
const HTML_TYPES: [&str; 2] = ["text/html", "application/xhtml+xml"];

/// Why the default could not be set.
#[derive(Debug, thiserror::Error)]
pub enum DefaultBrowserError {
    /// The file is a symlink (home-manager points it into the read-only Nix
    /// store) or read-only; whatever manages it has to change the default.
    #[error(
        "{path} is managed elsewhere (a symlink or read-only file); change the default browser there"
    )]
    Managed { path: PathBuf },
    #[error("cannot update {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Every `mimeapps.list` in lookup order, most important first: for each of
/// `$XDG_CONFIG_HOME`, `$XDG_CONFIG_DIRS`, `$XDG_DATA_HOME/applications` and
/// `$XDG_DATA_DIRS/*/applications`, the desktop-specific files
/// (`<desktop>-mimeapps.list`, lowercase) and then `mimeapps.list`.
#[must_use]
pub fn lookup_files(xdg: &XdgDirs) -> Vec<PathBuf> {
    let desktops: Vec<String> = xdg
        .current_desktops
        .iter()
        .map(|name| name.to_lowercase())
        .collect();
    let dirs = std::iter::once(xdg.config_home.clone())
        .chain(xdg.config_dirs.iter().cloned())
        .chain(xdg.applications_dirs());
    dirs.flat_map(|dir| {
        desktops
            .iter()
            .map(|desktop| dir.join(format!("{desktop}-{MIMEAPPS}")))
            .chain(std::iter::once(dir.join(MIMEAPPS)))
            .collect::<Vec<_>>()
    })
    .collect()
}

/// The default handler for `mime`: the first installed ID listed under
/// `[Default Applications]`, trying the files in lookup order. As the
/// mime-apps specification says, an ID whose desktop entry cannot be found
/// (or is `Hidden`) is skipped, so `removed.desktop;firefox.desktop;`
/// names Firefox; a file listing only missing apps defers to the next.
#[must_use]
pub fn default_for(xdg: &XdgDirs, mime: &str) -> Option<DesktopId> {
    first_listed(xdg, mime, |id| find_entry(xdg, id).is_some())
}

/// The first ID valid as a desktop ID that `accept` allows, under
/// `[Default Applications]` for `mime`, trying the files in lookup order.
fn first_listed(
    xdg: &XdgDirs,
    mime: &str,
    accept: impl Fn(&DesktopId) -> bool,
) -> Option<DesktopId> {
    lookup_files(xdg).iter().find_map(|path| {
        let text = fs::read_to_string(path).ok()?;
        keyfile::parse(&text)
            .iter()
            .filter(|group| group.name == DEFAULTS_GROUP)
            .find_map(|group| group.get(mime).map(keyfile::unescape_list))?
            .into_iter()
            .filter_map(|id| DesktopId::new(id).ok())
            .find(|id| accept(id))
    })
}

/// The first ID listed as the handler for `mime`, whether or not its desktop
/// entry is installed. This is what the desktop (and `xdg-open`) is told to
/// use, so it answers "is Wye the default?" even when Wye's entry is not
/// visible to this process (a different `XDG_DATA_DIRS`, say); use
/// [`default_for`] to pick a browser that can actually be launched.
#[must_use]
pub fn listed_default_for(xdg: &XdgDirs, mime: &str) -> Option<DesktopId> {
    first_listed(xdg, mime, |_| true)
}

/// The current default web browser (the `https` handler): the first
/// installed one listed.
#[must_use]
pub fn current_default(xdg: &XdgDirs) -> Option<DesktopId> {
    default_for(xdg, HTTPS)
}

/// The first ID listed as the `https` handler, installed or not. See
/// [`listed_default_for`].
#[must_use]
pub fn listed_default(xdg: &XdgDirs) -> Option<DesktopId> {
    listed_default_for(xdg, HTTPS)
}

/// True when `id` is listed as the handler for both `http` and `https`
/// links, whether or not its desktop entry is installed.
#[must_use]
pub fn is_default(xdg: &XdgDirs, id: &DesktopId) -> bool {
    [HTTP, HTTPS]
        .iter()
        .all(|mime| listed_default_for(xdg, mime).as_ref() == Some(id))
}

/// Makes `id` the default browser (DEF-02): puts it first for `http` and
/// `https` (plus the HTML types when `include_html`, DEF-07) in
/// `$XDG_CONFIG_HOME/mimeapps.list`, and for the same keys in any existing
/// `$XDG_CONFIG_HOME/<desktop>-mimeapps.list` that sets them, since that file
/// would shadow ours. The apps already listed stay behind `id`, so giving the
/// type back loses nothing (DEF-05). Every other line is kept byte for byte;
/// files are replaced atomically.
///
/// # Errors
///
/// Returns [`DefaultBrowserError::Managed`] when a file to change is a
/// symlink or read-only, and [`DefaultBrowserError::Io`] when reading or
/// writing fails.
pub fn set_default(
    xdg: &XdgDirs,
    id: &DesktopId,
    include_html: bool,
) -> Result<(), DefaultBrowserError> {
    let mut mimes = vec![HTTP, HTTPS];
    if include_html {
        mimes.extend(HTML_TYPES);
    }
    set_types(xdg, id, &mimes)
}

/// DEF-07: puts `id` first for the local HTML types only, in the files of
/// `xdg` and as [`set_default`] does, leaving the web link types to whoever
/// handles them.
///
/// # Errors
///
/// As [`set_default`].
pub fn set_html_default(xdg: &XdgDirs, id: &DesktopId) -> Result<(), DefaultBrowserError> {
    set_types(xdg, id, &HTML_TYPES)
}

/// [`set_default`] for the types in `mimes`. Every file is checked before any
/// is written, so a managed file fails the whole change instead of leaving it
/// half applied. When all the HTML types are among `mimes` and `id` is Wye,
/// Wye is also added to their associations: `KService` only honours a default
/// the app is associated with, and Wye's desktop entry does not claim HTML
/// files (DEF-07), while another browser claims them itself.
///
/// # Errors
///
/// As [`set_default`].
fn set_types(xdg: &XdgDirs, id: &DesktopId, mimes: &[&str]) -> Result<(), DefaultBrowserError> {
    let main = xdg.config_home.join(MIMEAPPS);
    let mut edits = vec![(main.clone(), mimes.to_vec())];
    for desktop in &xdg.current_desktops {
        let path = xdg
            .config_home
            .join(format!("{}-{MIMEAPPS}", desktop.to_lowercase()));
        let Some(text) = read_existing(&path)? else {
            continue;
        };
        let shadowed = set_keys_in(&text, mimes);
        if !shadowed.is_empty() {
            edits.push((path, shadowed));
        }
    }
    for (path, _) in &edits {
        ensure_writable(path)?;
    }
    for (path, keys) in edits {
        let text = read_existing(&path)?.unwrap_or_default();
        let lists: Vec<(&str, String)> = keys
            .iter()
            .map(|mime| (*mime, added::headed(&text, mime, id)))
            .collect();
        let pairs: Vec<(&str, &str)> = lists
            .iter()
            .map(|(mime, list)| (*mime, list.as_str()))
            .collect();
        let text = set_keys(&text, DEFAULTS_GROUP, &pairs);
        let claims_html = HTML_TYPES.iter().all(|mime| keys.contains(mime));
        let text = if claims_html && path == main && id.as_str() == WYE_DESKTOP_ID {
            added::associate(&text, &HTML_TYPES, id)
        } else {
            text
        };
        atomic::write(&path, text.as_bytes(), Some(&path))
            .map_err(|source| DefaultBrowserError::Io { path, source })?;
    }
    Ok(())
}

/// The `mimes` that `text` sets under `[Default Applications]`.
fn set_keys_in<'a>(text: &str, mimes: &[&'a str]) -> Vec<&'a str> {
    let groups = keyfile::parse(text);
    mimes
        .iter()
        .copied()
        .filter(|mime| {
            groups
                .iter()
                .any(|group| group.name == DEFAULTS_GROUP && group.get(mime).is_some())
        })
        .collect()
}

/// Sets `key=value` pairs in `group`, replacing existing keys in place and
/// adding missing ones after the group's last entry. The group is appended
/// when missing. All other lines are kept unchanged.
#[must_use]
pub fn set_keys(text: &str, group: &str, pairs: &[(&str, &str)]) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + pairs.len() + 2);
    let mut written = vec![false; pairs.len()];
    let mut in_group = false;
    let mut insert_at = None;
    for line in &lines {
        let trimmed = line.trim();
        if let Some(name) = keyfile::group_header(trimmed) {
            in_group = name == group;
            if in_group {
                insert_at = Some(out.len() + 1);
            }
        } else if in_group && !trimmed.is_empty() && !trimmed.starts_with('#') {
            let key = trimmed.split_once('=').map(|(key, _)| key.trim_end());
            let pair =
                key.and_then(|key| pairs.iter().zip(&mut written).find(|((k, _), _)| *k == key));
            if let Some(((key, value), done)) = pair {
                *done = true;
                let ending = if line.ends_with('\n') { "\n" } else { "" };
                out.push(format!("{key}={value}{ending}"));
                insert_at = Some(out.len());
                continue;
            }
            insert_at = Some(out.len() + 1);
        }
        out.push((*line).to_owned());
    }
    let missing: Vec<String> = pairs
        .iter()
        .zip(&written)
        .filter(|(_, done)| !**done)
        .map(|((key, value), _)| format!("{key}={value}\n"))
        .collect();
    if missing.is_empty() {
        return out.concat();
    }
    let at = insert_at.unwrap_or_else(|| {
        if out.last().is_some_and(|line| !line.ends_with('\n')) {
            out.push("\n".to_owned());
        }
        if !out.is_empty() {
            out.push("\n".to_owned());
        }
        out.push(format!("[{group}]\n"));
        out.len()
    });
    if let Some(previous) = at.checked_sub(1).and_then(|index| out.get_mut(index))
        && !previous.ends_with('\n')
    {
        previous.push('\n');
    }
    let tail = out.split_off(at);
    out.into_iter().chain(missing).chain(tail).collect()
}

pub(crate) fn read_existing(path: &Path) -> Result<Option<String>, DefaultBrowserError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(DefaultBrowserError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

pub(crate) fn ensure_writable(path: &Path) -> Result<(), DefaultBrowserError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || meta.permissions().readonly() => {
            Err(DefaultBrowserError::Managed {
                path: path.to_path_buf(),
            })
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(DefaultBrowserError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Removes every `key=` line of `group`, keeping all other lines.
pub(crate) fn remove_key(text: &str, group: &str, key: &str) -> String {
    let mut in_group = false;
    text.split_inclusive('\n')
        .filter(|line| {
            let trimmed = line.trim();
            if let Some(name) = keyfile::group_header(trimmed) {
                in_group = name == group;
                return true;
            }
            let is_key = trimmed
                .split_once('=')
                .is_some_and(|(name, _)| name.trim_end() == key);
            !(in_group && is_key)
        })
        .collect()
}

#[cfg(test)]
mod tests;
