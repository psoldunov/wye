//! Reading and setting the default web browser in `mimeapps.list`
//! (DEF-02, DEF-03, DEF-07; [Association between MIME types and applications]).
//!
//! [Association between MIME types and applications]: https://specifications.freedesktop.org/mime-apps-spec/latest/

use std::fs;
use std::path::{Path, PathBuf};

use wye_core::DesktopId;

mod added;
mod draft;
mod registration;

#[cfg(test)]
use self::draft::Draft;
pub use self::registration::{
    ChangeError, PlasmaBrowser, Registration, Released, follow_html, make_default,
    make_default_with, managed_mimeapps_message, registration, rememberable, stop_being_default,
};
use crate::discovery::find_entry;
use crate::keyfile;
use crate::xdg::XdgDirs;

const DEFAULTS_GROUP: &str = "Default Applications";
const MIMEAPPS: &str = "mimeapps.list";
const HTTP: &str = "x-scheme-handler/http";
const HTTPS: &str = "x-scheme-handler/https";
/// Registered only when the user opts in (DEF-07).
const HTML_TYPES: [&str; 2] = ["text/html", "application/xhtml+xml"];

/// Why the default could not be set.
#[derive(Debug, thiserror::Error)]
pub enum DefaultBrowserError {
    /// The file is a symlink or read-only, or the setting is immutable.
    #[error("{path} is managed elsewhere; change the setting in the tool that manages it")]
    Managed { path: PathBuf },
    #[error("cannot update {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// A failed transaction left some changes that could not be reversed.
    #[error("{error}; some registration changes could not be rolled back: {failures}")]
    Rollback { error: String, failures: String },
}

impl DefaultBrowserError {
    /// Classifies a write error at `path`, keeping incomplete rollback distinct
    /// so the registration transaction can preserve its undo record.
    pub(crate) fn update(path: &Path, source: std::io::Error) -> Self {
        if source
            .get_ref()
            .is_some_and(|error| error.is::<crate::atomic::RetainedCopy>())
        {
            Self::Rollback {
                error: format!("{} changed during the update", path.display()),
                failures: source.to_string(),
            }
        } else {
            Self::Io {
                path: path.to_owned(),
                source,
            }
        }
    }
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
    lookup_files(xdg)
        .iter()
        .find_map(|path| listed_in(&fs::read_to_string(path).ok()?, mime, &accept))
}

/// [`first_listed`] within one file, whose contents are `text`.
fn listed_in(text: &str, mime: &str, accept: &impl Fn(&DesktopId) -> bool) -> Option<DesktopId> {
    keyfile::parse(text)
        .iter()
        .filter(|group| group.name == DEFAULTS_GROUP)
        .find_map(|group| group.get(mime).map(keyfile::unescape_list))?
        .into_iter()
        .filter_map(|id| DesktopId::new(id).ok())
        .find(|id| accept(id))
}

/// The app `mimeapps.list` hands `mime` to, as far as `wye` is concerned: the
/// first listed ID that is `wye`, whether or not its entry is visible to this
/// process (another `XDG_DATA_DIRS`, or Wye already uninstalled), or is
/// installed. Apps removed since are skipped, as the desktop skips them.
fn holder(xdg: &XdgDirs, mime: &str, wye: &DesktopId) -> Option<DesktopId> {
    first_listed(xdg, mime, |id| id == wye || find_entry(xdg, id).is_some())
}

/// The current default web browser (the `https` handler): the first
/// installed one listed.
#[must_use]
pub fn current_default(xdg: &XdgDirs) -> Option<DesktopId> {
    default_for(xdg, HTTPS)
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
#[cfg(test)]
fn set_default(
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

/// Sets `id` first for the types in `mimes` in the XDG session. Every file
/// is checked before any is written.
///
/// # Errors
///
/// A MIME file cannot be read or changed.
#[cfg(test)]
fn set_types(xdg: &XdgDirs, id: &DesktopId, mimes: &[&str]) -> Result<(), DefaultBrowserError> {
    Draft::read(xdg)?.headed(mimes, id).write()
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
