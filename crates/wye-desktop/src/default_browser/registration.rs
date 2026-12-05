//! Taking and giving back the default browser (DEF-02, DEF-05): the one
//! transaction behind `MakeDefault`, `StopBeingDefault`, the "Also open local
//! HTML files" switch (DEF-07) and `wye default`, over `mimeapps.list`,
//! Plasma's `kdeglobals` and the state file. Blocking.

use std::path::Path;

use wye_core::DesktopId;

use super::draft::{Draft, usable};
use super::{
    DefaultBrowserError, HTML_TYPES, HTTP, HTTPS, current_default, first_listed, holder,
    set_default, set_types,
};
use crate::discovery::find_entry;
use crate::kdeglobals;
use crate::launch::WYE_DESKTOP_ID;
use crate::loop_guard::forwards_links;
use crate::state::{State, StateError, StateLock};
use crate::xdg::XdgDirs;

/// The default-browser registration as the desktop sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    /// Web links go to Wye.
    pub is_default: bool,
    /// The app some or all of them go to instead, when known.
    pub current: Option<DesktopId>,
}

/// Why the default browser could not be taken or given back.
#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    /// Wye's own desktop entry cannot be found.
    #[error(
        "Wye's desktop entry ({WYE_DESKTOP_ID}) is not installed, so links sent to Wye would \
         fail; install Wye first"
    )]
    NotInstalled,
    /// No browser to give links back to was recorded.
    #[error(
        "Wye does not remember which browser was the default before it; choose one in your \
         desktop's settings"
    )]
    NoPrevious,
    /// The recorded browser is no longer installed.
    #[error(
        "{0}, the default browser before Wye, is no longer installed; choose another in your \
         desktop's settings"
    )]
    PreviousGone(DesktopId),
    /// The recorded browser would send links back to Wye (DEF-06).
    #[error(
        "{0}, the default browser before Wye, sends links back to the default browser; choose \
         another in your desktop's settings"
    )]
    PreviousForwards(DesktopId),
    /// A desktop file could not be changed.
    #[error(transparent)]
    Files(#[from] DefaultBrowserError),
    /// Plasma's own setting, which names another app or Wye, could not be
    /// changed.
    #[error(
        "cannot change Plasma's default browser ({key} in the [General] group of kdeglobals): {0}",
        key = kdeglobals::BROWSER_KEY
    )]
    Plasma(DefaultBrowserError),
    /// The state file, which records how to undo the change, cannot be used.
    #[error(transparent)]
    State(#[from] StateError),
}

/// What [`stop_being_default`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Released {
    /// Wye handled nothing, so nothing changed. `current` is the default
    /// browser.
    NotDefault { current: Option<DesktopId> },
    /// Wye's registrations are gone; `browser` handles `https` links now.
    Restored { browser: Option<DesktopId> },
}

/// Who handles web links (DEF-03, ONB-10): Wye is the default when
/// `mimeapps.list` hands both `http` and `https` to `wye` (apps removed since
/// do not count) and, on KDE, Plasma's own setting (DEF-02) names nothing
/// else, be it a desktop entry or a command.
#[must_use]
pub fn registration(xdg: &XdgDirs, wye: &DesktopId) -> Registration {
    let other = [HTTPS, HTTP]
        .into_iter()
        .map(|mime| holder(xdg, mime, wye))
        .find(|held| held.as_ref() != Some(wye));
    if let Some(current) = other {
        return Registration {
            is_default: false,
            current,
        };
    }
    let plasma = plasma_other(xdg, wye);
    Registration {
        is_default: plasma.is_none(),
        current: plasma.as_deref().and_then(named_app),
    }
}

/// Plasma's `BrowserApplication` as stored in the `kdeglobals` of `xdg`, when
/// the session is KDE and the value is not the app `wye`.
fn plasma_other(xdg: &XdgDirs, wye: &DesktopId) -> Option<String> {
    kdeglobals::is_kde(xdg)
        .then(|| kdeglobals::browser(xdg))
        .flatten()
        .filter(|value| named_app(value).as_ref() != Some(wye))
}

/// The app a `BrowserApplication` `value` names: the desktop entry, or for
/// the `!command` form the program the command starts (`!/usr/bin/firefox -P`
/// is `firefox.desktop`). `None` when neither gives a desktop ID.
fn named_app(value: &str) -> Option<DesktopId> {
    let Some(command) = value.strip_prefix('!') else {
        return DesktopId::new(value).ok();
    };
    let program = command.split_whitespace().next()?;
    DesktopId::new(program.rsplit('/').next()?).ok()
}

/// True when `mimeapps.list` hands `http` or `https` links to `wye`.
#[must_use]
pub fn holds_web(xdg: &XdgDirs, wye: &DesktopId) -> bool {
    [HTTP, HTTPS]
        .into_iter()
        .any(|mime| holder(xdg, mime, wye).as_ref() == Some(wye))
}

/// True when `id` may be remembered as the browser to give links back to:
/// not `wye`, and not an app that forwards links to the default browser,
/// which would be Wye again (DEF-06).
#[must_use]
pub fn rememberable(xdg: &XdgDirs, id: &DesktopId, wye: &DesktopId) -> bool {
    id != wye && find_entry(xdg, id).is_none_or(|entry| !forwards_links(&entry))
}

/// Wye's desktop ID.
///
/// # Errors
///
/// [`ChangeError::NotInstalled`] when the built-in ID is invalid (a bug).
fn wye_id() -> Result<DesktopId, ChangeError> {
    DesktopId::new(WYE_DESKTOP_ID).map_err(|_| ChangeError::NotInstalled)
}

/// DEF-02: Wye handles `http` and `https` (and HTML files when
/// `include_html`, DEF-07) in `mimeapps.list`, and in Plasma's own setting on
/// KDE. What it replaces is saved to the state file at `state_path` first,
/// under that file's lock, so a change that fails or is cut short can still
/// be undone (DEF-05); the record is put back when a managed file or Plasma's
/// setting stops the change before `mimeapps.list` is written. The app the
/// user chose to keep (ONB-11) is forgotten only once Wye is registered. With
/// `include_html` off, HTML files Wye still claims from an earlier "on" go
/// back (DEF-07). A `kdeglobals` that cannot be changed and names no other app
/// is only logged; links from KDE apps then follow `mimeapps.list`.
///
/// # Errors
///
/// [`ChangeError::NotInstalled`] without Wye's desktop entry,
/// [`ChangeError::State`] when the state file cannot be read or written,
/// [`ChangeError::Plasma`] when `kdeglobals` names another app and cannot be
/// changed, [`ChangeError::Files`] when `mimeapps.list` cannot be changed.
pub fn make_default(
    xdg: &XdgDirs,
    state_path: &Path,
    include_html: bool,
) -> Result<(), ChangeError> {
    let wye = wye_id()?;
    if find_entry(xdg, &wye).is_none() {
        return Err(ChangeError::NotInstalled);
    }
    let lock = StateLock::acquire(state_path)?;
    let before = lock.load()?;
    let previous = current_default(xdg).filter(|id| rememberable(xdg, id, &wye));
    let kde = match kdeglobals::preview(xdg, &wye) {
        Ok(kdeglobals::Plan::Set { previous, .. }) => previous,
        _ => before.previous_kdeglobals_browser.clone(),
    };
    let record = State {
        previous_default_browser: previous
            .clone()
            .or_else(|| before.previous_default_browser.clone()),
        previous_kdeglobals_browser: kde,
        ..before.clone()
    };
    lock.save(&record)?;
    if let Err(error) = register(xdg, &wye, include_html) {
        if matches!(
            error,
            ChangeError::Plasma(_) | ChangeError::Files(DefaultBrowserError::Managed { .. })
        ) {
            lock.save(&before)?;
        }
        return Err(error);
    }
    lock.save(&State {
        kept_default: None,
        ..record
    })?;
    if !include_html && let Err(error) = release_html(xdg, &wye, previous.as_ref()) {
        tracing::warn!(%error, "cannot hand Wye's HTML types back");
    }
    Ok(())
}

/// Registers `wye` in the files of `xdg`: Plasma's setting first, so that a
/// failure there stops the change before anything is written, then
/// `mimeapps.list` (the HTML types too when `include_html`), whose failure
/// puts Plasma's value back. A `kdeglobals` that cannot be changed but names
/// no other app is only logged.
///
/// # Errors
///
/// [`ChangeError::Plasma`] and [`ChangeError::Files`], as [`make_default`].
fn register(xdg: &XdgDirs, wye: &DesktopId, include_html: bool) -> Result<(), ChangeError> {
    let plasma = match kdeglobals::set_browser(xdg, wye) {
        Ok(done) => Some(done),
        Err(error) if plasma_other(xdg, wye).is_some() => return Err(ChangeError::Plasma(error)),
        Err(error) => {
            tracing::warn!(%error, "cannot set Plasma's default browser");
            None
        }
    };
    set_default(xdg, wye, include_html).map_err(|error| {
        if let Some(kdeglobals::Plan::Set { previous, .. }) = &plasma
            && let Err(undo) = kdeglobals::restore_browser(xdg, wye, previous.as_deref())
        {
            tracing::warn!(error = %undo, "cannot restore Plasma's default browser");
        }
        ChangeError::Files(error)
    })
}

/// DEF-07: "Also open local HTML files" changed to `include_html`. While
/// `mimeapps.list` hands `https` links to Wye (whatever Plasma's own setting
/// names, which says nothing about HTML files), only the HTML types follow, at
/// once and under the lock of the state file at `state_path`: Wye registers
/// for them, or hands them to the browser it replaced when that is still one
/// to give links back to, else drops its own keys. Returns false, changing
/// nothing, while Wye does not handle `https`.
///
/// # Errors
///
/// [`ChangeError::State`] when the state file cannot be locked,
/// [`ChangeError::Files`] when a file cannot be read or written.
pub fn follow_html(
    xdg: &XdgDirs,
    state_path: &Path,
    include_html: bool,
) -> Result<bool, ChangeError> {
    let wye = wye_id()?;
    let lock = StateLock::acquire(state_path)?;
    if holder(xdg, HTTPS, &wye).as_ref() != Some(&wye) {
        return Ok(false);
    }
    if include_html {
        set_types(xdg, &wye, &HTML_TYPES)?;
    } else {
        let previous = lock
            .load()
            .inspect_err(|error| tracing::warn!(%error, "no browser to give HTML files back to"))
            .ok()
            .and_then(|state| state.previous_default_browser)
            .filter(|id| usable(xdg, id, &wye));
        release_html(xdg, &wye, previous.as_ref())?;
    }
    Ok(true)
}

/// DEF-07: Wye stops handling HTML files. Wherever the user's files hand an
/// HTML type to `wye`, `wye` leaves that list: the apps listed after it take
/// over, `to` fills in when none of them is installed, and a list left empty
/// is removed, so the desktop's own default applies. Wye's `[Added
/// Associations]` for the HTML types go too. Web links are left alone.
///
/// # Errors
///
/// [`DefaultBrowserError`] as [`Draft::write`].
pub(super) fn release_html(
    xdg: &XdgDirs,
    wye: &DesktopId,
    to: Option<&DesktopId>,
) -> Result<(), DefaultBrowserError> {
    Draft::read(xdg)?.released(xdg, wye, &[], to).write()
}

/// DEF-05: takes Wye out of every registration it still holds, in
/// `mimeapps.list` (web links, HTML files and their associations) and
/// `kdeglobals`, in any session, leaving what the user changed since. Plasma's
/// setting goes back first. The
/// apps listed after Wye, in the same file or a lower one, take over again;
/// the browser recorded in the state file at `state_path` is written in only
/// where a link type would otherwise stay on Wye or go without a browser, or
/// where an earlier Wye replaced the user's list. The record is dropped only
/// once the files are restored, and the browser now handling links is
/// recorded as kept: the user chose this, so it is no takeover to warn about
/// (ONB-11).
///
/// # Errors
///
/// [`ChangeError::NoPrevious`], [`ChangeError::PreviousGone`] or
/// [`ChangeError::PreviousForwards`] when a link type would be left without a
/// browser, [`ChangeError::Plasma`] when Plasma's setting names Wye and cannot
/// be restored on KDE (nothing is changed in either case),
/// [`ChangeError::State`] and
/// [`ChangeError::Files`] when a file cannot be read or written.
pub fn stop_being_default(xdg: &XdgDirs, state_path: &Path) -> Result<Released, ChangeError> {
    let wye = wye_id()?;
    let lock = StateLock::acquire(state_path)?;
    let before = lock.load()?;
    let held: Vec<&str> = [HTTP, HTTPS]
        .into_iter()
        .filter(|mime| holder(xdg, mime, &wye).as_ref() == Some(&wye))
        .collect();
    let files = release_plan(xdg, &wye, &held, before.previous_default_browser.as_ref())?;
    let plasma_held = match kdeglobals::held(xdg, &wye) {
        Ok(Some(_)) => PlasmaHold::Ours,
        Ok(None) => PlasmaHold::NotOurs,
        Err(error @ DefaultBrowserError::Managed { .. }) if !kdeglobals::is_kde(xdg) => {
            tracing::warn!(%error, "leaving Plasma's default browser to be restored later");
            PlasmaHold::Locked
        }
        Err(error) => return Err(ChangeError::Plasma(error)),
    };
    if held.is_empty() && !files.changes() && plasma_held != PlasmaHold::Ours {
        return Ok(Released::NotDefault {
            current: current_default(xdg),
        });
    }
    files.check()?;
    if plasma_held == PlasmaHold::Ours {
        kdeglobals::restore_browser(xdg, &wye, before.previous_kdeglobals_browser.as_deref())
            .map_err(ChangeError::Plasma)?;
    }
    files.write()?;
    let browser = current_default(xdg);
    lock.save(&State {
        previous_default_browser: None,
        previous_kdeglobals_browser: before
            .previous_kdeglobals_browser
            .clone()
            .filter(|_| plasma_held == PlasmaHold::Locked),
        kept_default: browser.clone(),
        ..before
    })?;
    Ok(Released::Restored { browser })
}

/// Where Plasma's setting stands when Wye stops being the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlasmaHold {
    /// `kdeglobals` does not name Wye.
    NotOurs,
    /// It names Wye and can be restored now.
    Ours,
    /// It names Wye, is managed elsewhere and the session is not KDE: the
    /// record is kept for a later restore.
    Locked,
}

/// The user's files as [`stop_being_default`] will write them: `wye` out of
/// every HTML registration and of the web link types in `held`, with a browser
/// written in where [`fallbacks`] names one.
///
/// # Errors
///
/// As [`fallbacks`], and [`ChangeError::Files`] when a file cannot be read.
fn release_plan(
    xdg: &XdgDirs,
    wye: &DesktopId,
    held: &[&str],
    previous: Option<&DesktopId>,
) -> Result<Draft, ChangeError> {
    let files = Draft::read(xdg)?;
    let nobody: Vec<(&str, Option<DesktopId>)> = held.iter().map(|mime| (*mime, None)).collect();
    let bare = files.clone().released(xdg, wye, &nobody, None);
    let web = fallbacks(xdg, wye, &bare, held, previous)?;
    let released = files.released(xdg, wye, &web, None);
    Ok(web.iter().fold(released, |files, &(mime, ref to)| {
        let Some(to) = to else {
            return files;
        };
        let accept = |id: &DesktopId| id == wye || usable(xdg, id, wye);
        if files
            .resolve(xdg, mime, accept)
            .is_some_and(|(id, _)| id == *to)
        {
            files
        } else {
            files.headed(&[mime], to)
        }
    }))
}

/// For each web link type in `held`, the browser to write in when `wye`
/// leaves, judged on `bare`, the user's files without Wye. A type that still
/// resolves to a usable app gets none (DEF-05). A type left on Wye (a
/// system-wide default) or on nothing gets `previous`, or else a browser a
/// file lists. Wye 1.1.2 and older replaced the user's list instead of
/// heading it: when the user's files no longer say who gets `https` and the
/// files below name another app than `previous`, `previous` is written back.
///
/// # Errors
///
/// [`ChangeError::NoPrevious`], [`ChangeError::PreviousGone`] or
/// [`ChangeError::PreviousForwards`] when a type would be left without a
/// browser.
fn fallbacks<'a>(
    xdg: &XdgDirs,
    wye: &DesktopId,
    bare: &Draft,
    held: &[&'a str],
    previous: Option<&DesktopId>,
) -> Result<Vec<(&'a str, Option<DesktopId>)>, ChangeError> {
    let accept = |id: &DesktopId| id == wye || usable(xdg, id, wye);
    let known = previous.filter(|id| usable(xdg, id, wye));
    let replaced = held.contains(&HTTPS)
        && known.is_some_and(|known| {
            bare.resolve(xdg, HTTPS, accept)
                .is_some_and(|(id, own)| !own && id != *known)
        });
    held.iter()
        .map(|&mime| {
            let found = bare.resolve(xdg, mime, accept);
            if found.as_ref().is_some_and(|(id, _)| id != wye) {
                let inherited = found.is_some_and(|(_, own)| !own);
                return Ok((mime, known.filter(|_| replaced && inherited).cloned()));
            }
            known
                .cloned()
                .or_else(|| {
                    std::iter::once(&mime)
                        .chain(held)
                        .find_map(|mime| first_listed(xdg, mime, |id| usable(xdg, id, wye)))
                })
                .map(|to| (mime, Some(to)))
                .ok_or_else(|| unrestorable(xdg, wye, previous))
        })
        .collect()
}

/// Why `previous` cannot take links back.
fn unrestorable(xdg: &XdgDirs, wye: &DesktopId, previous: Option<&DesktopId>) -> ChangeError {
    match previous {
        Some(id) if find_entry(xdg, id).is_none() => ChangeError::PreviousGone(id.clone()),
        Some(id) if id != wye => ChangeError::PreviousForwards(id.clone()),
        _ => ChangeError::NoPrevious,
    }
}

#[cfg(test)]
mod tests;
