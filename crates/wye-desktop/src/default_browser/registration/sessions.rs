//! XDG session orders whose MIME choices must survive a hand-back (DEF-05).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::{DefaultBrowserError, XdgDirs, list_desktop};
use crate::default_browser::read_existing;
use crate::keyfile;

/// Returns the active XDG session, the generic lookup, standalones with MIME
/// lists, and advertised login sessions for `xdg`, without duplicates (DEF-05).
///
/// # Errors
///
/// A MIME list or session directory cannot be inspected.
pub(super) fn release_sessions(xdg: &XdgDirs) -> Result<Vec<XdgDirs>, DefaultBrowserError> {
    let mut orders = BTreeSet::from([Vec::new()]);
    for dir in std::iter::once(xdg.config_home.clone())
        .chain(xdg.config_dirs.iter().cloned())
        .chain(xdg.applications_dirs())
    {
        for path in directory_paths(&dir)? {
            if let Some(desktop) = list_desktop(&path) {
                orders.insert(vec![desktop.to_lowercase()]);
            }
        }
    }
    orders.extend(advertised_orders(xdg)?);
    let running: Vec<_> = xdg
        .current_desktops
        .iter()
        .map(|name| name.to_lowercase())
        .collect();
    orders.remove(&running);
    Ok(std::iter::once(xdg.clone())
        .chain(orders.into_iter().map(|current_desktops| XdgDirs {
            current_desktops,
            ..xdg.clone()
        }))
        .collect())
}

/// Reads desktop orders advertised by login sessions under `xdg`'s data
/// directories. A higher-priority descriptor shadows the same filename.
///
/// # Errors
///
/// An XDG session directory cannot be inspected.
fn advertised_orders(xdg: &XdgDirs) -> Result<BTreeSet<Vec<String>>, DefaultBrowserError> {
    let mut orders = BTreeSet::new();
    for kind in ["wayland-sessions", "xsessions"] {
        let mut seen = BTreeSet::new();
        for dir in std::iter::once(&xdg.data_home).chain(&xdg.data_dirs) {
            for path in directory_paths(&dir.join(kind))? {
                if path.extension().is_none_or(|ext| ext != "desktop")
                    || !seen.insert(path.file_name().unwrap_or_default().to_owned())
                    || !path.is_file()
                {
                    continue;
                }
                let Some(text) = read_existing(&path)
                    .inspect_err(
                        |error| tracing::warn!(%error, "skipping unreadable login session"),
                    )
                    .ok()
                    .flatten()
                else {
                    continue;
                };
                for group in keyfile::parse(&text)
                    .iter()
                    .filter(|group| group.name == "Desktop Entry")
                {
                    let Some(names) = group.get("DesktopNames").filter(|_| !group.bool("Hidden"))
                    else {
                        continue;
                    };
                    let names: Vec<_> = names
                        .split([';', ':'])
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_lowercase)
                        .collect();
                    if !names.is_empty() && names.iter().all(|name| !name.contains('/')) {
                        orders.insert(names);
                    }
                }
            }
        }
    }
    Ok(orders)
}

/// Reads the paths directly in `dir`, treating an absent XDG directory as empty.
///
/// # Errors
///
/// An existing directory or one of its entries cannot be read.
fn directory_paths(dir: &Path) -> Result<Vec<PathBuf>, DefaultBrowserError> {
    let failed = |source| DefaultBrowserError::Io {
        path: dir.to_owned(),
        source,
    };
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.path()).map_err(failed))
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(failed(error)),
    }
}
