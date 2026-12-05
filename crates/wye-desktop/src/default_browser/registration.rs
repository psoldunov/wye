//! Taking and giving back the default browser (DEF-02, DEF-05): the one
//! transaction behind `MakeDefault`, `StopBeingDefault` and `wye default`,
//! over `mimeapps.list`, Plasma's `kdeglobals` and the state file. Blocking.

use std::path::Path;

use wye_core::DesktopId;

use super::{
    DefaultBrowserError, HTML_TYPES, HTTP, HTTPS, added, current_default, first_listed,
    listed_default_for, release_html, remove_html_association, set_default, set_types,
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
    /// Wye's registrations are gone; `browser` is listed for `https` links
    /// now.
    Restored { browser: Option<DesktopId> },
}

/// Who handles web links (DEF-03, ONB-10): Wye is the default when
/// `mimeapps.list` lists `wye` for both `http` and `https` and, on KDE,
/// Plasma's own setting (DEF-02) does not name another app.
#[must_use]
pub fn registration(xdg: &XdgDirs, wye: &DesktopId) -> Registration {
    let other = [HTTPS, HTTP]
        .into_iter()
        .map(|mime| listed_default_for(xdg, mime))
        .find(|listed| listed.as_ref() != Some(wye));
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

/// True when `id` may be remembered as the browser to give links back to:
/// not `wye`, and not an app that forwards links to the default browser,
/// which would be Wye again (DEF-06).
#[must_use]
pub fn rememberable(xdg: &XdgDirs, id: &DesktopId, wye: &DesktopId) -> bool {
    id != wye && find_entry(xdg, id).is_none_or(|entry| !forwards_links(&entry))
}

/// True when links can be handed to `id`: installed and [`rememberable`].
fn usable(xdg: &XdgDirs, id: &DesktopId, wye: &DesktopId) -> bool {
    find_entry(xdg, id).is_some() && rememberable(xdg, id, wye)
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
/// setting stops the change before `mimeapps.list` is written. With
/// `include_html` off, HTML files Wye still claims from an earlier "on" go
/// back (DEF-07). A `kdeglobals` that cannot be changed and names no other app
/// is only logged; links from KDE apps then follow `mimeapps.list`.
///
/// # Errors
///
/// [`ChangeError::NotInstalled`] without Wye's desktop entry,
/// [`ChangeError::State`] when the state file cannot be read or written
/// (nothing else is changed then), [`ChangeError::Plasma`] when `kdeglobals`
/// names another app and cannot be changed, [`ChangeError::Files`] when
/// `mimeapps.list` cannot be changed.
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
        Ok(kdeglobals::Applied::Set { previous }) => previous,
        _ => before.previous_kdeglobals_browser.clone(),
    };
    lock.save(&State {
        previous_default_browser: previous
            .clone()
            .or_else(|| before.previous_default_browser.clone()),
        previous_kdeglobals_browser: kde,
        kept_default: None,
        ..before.clone()
    })?;
    if let Err(error) = register(xdg, &wye, include_html) {
        if matches!(
            error,
            ChangeError::Plasma(_) | ChangeError::Files(DefaultBrowserError::Managed { .. })
        ) {
            lock.save(&before)?;
        }
        return Err(error);
    }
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
        Ok(applied) => Some(applied),
        Err(error) if plasma_other(xdg, wye).is_some() => return Err(ChangeError::Plasma(error)),
        Err(error) => {
            tracing::warn!(%error, "cannot set Plasma's default browser");
            None
        }
    };
    set_default(xdg, wye, include_html).map_err(|error| {
        if let Some(kdeglobals::Applied::Set { previous }) = &plasma
            && let Err(undo) = kdeglobals::restore_browser(xdg, wye, previous.as_deref())
        {
            tracing::warn!(error = %undo, "cannot restore Plasma's default browser");
        }
        ChangeError::Files(error)
    })
}

/// DEF-05: takes Wye out of every registration it still holds, in
/// `mimeapps.list` and `kdeglobals`, leaving what the user changed since. The
/// apps listed after Wye take over again; the browser recorded in the state
/// file at `state_path` fills in where none is left. Plasma's setting goes back
/// first. The record is dropped only once the files are restored, and the
/// browser now handling links is recorded as kept: the user chose this, so it
/// is no takeover to warn about (ONB-11).
///
/// # Errors
///
/// [`ChangeError::NoPrevious`], [`ChangeError::PreviousGone`] or
/// [`ChangeError::PreviousForwards`] when a link type would be left without a
/// browser, [`ChangeError::Plasma`] when Plasma's setting names Wye and cannot
/// be restored (nothing is changed in either case), [`ChangeError::State`] and
/// [`ChangeError::Files`] when a file cannot be read or written.
pub fn stop_being_default(xdg: &XdgDirs, state_path: &Path) -> Result<Released, ChangeError> {
    let wye = wye_id()?;
    let lock = StateLock::acquire(state_path)?;
    let before = lock.load()?;
    let held: Vec<&str> = [HTTP, HTTPS]
        .into_iter()
        .filter(|mime| listed_default_for(xdg, mime).as_ref() == Some(&wye))
        .collect();
    let plasma = kdeglobals::is_kde(xdg)
        && kdeglobals::browser(xdg).is_some_and(|value| value == wye.as_str());
    if held.is_empty() && !plasma {
        return Ok(Released::NotDefault {
            current: current_default(xdg),
        });
    }
    let previous = before.previous_default_browser.as_ref();
    let to = previous.filter(|id| usable(xdg, id, &wye));
    let stranded = held
        .iter()
        .any(|mime| first_listed(xdg, mime, |id| usable(xdg, id, &wye)).is_none());
    if stranded && to.is_none() {
        return Err(match previous {
            Some(id) if find_entry(xdg, id).is_none() => ChangeError::PreviousGone(id.clone()),
            Some(id) if id != &wye => ChangeError::PreviousForwards(id.clone()),
            _ => ChangeError::NoPrevious,
        });
    }
    if plasma {
        kdeglobals::restore_browser(xdg, &wye, before.previous_kdeglobals_browser.as_deref())
            .map_err(ChangeError::Plasma)?;
    }
    give_back(xdg, &wye, &held, to)?;
    let browser = listed_default_for(xdg, HTTPS);
    lock.save(&State {
        previous_default_browser: None,
        previous_kdeglobals_browser: None,
        kept_default: browser.clone(),
        ..before
    })?;
    Ok(Released::Restored { browser })
}

/// Rewrites the user's `mimeapps.list` files so that `wye` no longer handles
/// the web link types in `held` or any HTML type; `to` fills in where no
/// other browser is left for a link type. Where a file outside the user's own
/// still lists `wye` (a system-wide default), `to` is written into the user's
/// `mimeapps.list`, which overrides it.
///
/// # Errors
///
/// [`DefaultBrowserError`] when a file cannot be read or written.
fn give_back(
    xdg: &XdgDirs,
    wye: &DesktopId,
    held: &[&str],
    to: Option<&DesktopId>,
) -> Result<(), DefaultBrowserError> {
    added::hand_back(xdg, wye, held, to, |id| usable(xdg, id, wye))?;
    added::hand_back(xdg, wye, &HTML_TYPES, None, |id| usable(xdg, id, wye))?;
    let still: Vec<&str> = held
        .iter()
        .copied()
        .filter(|mime| listed_default_for(xdg, mime).as_ref() == Some(wye))
        .collect();
    if let Some(to) = to.filter(|_| !still.is_empty()) {
        set_types(xdg, to, &still)?;
    }
    remove_html_association(xdg, wye)
}

#[cfg(test)]
mod tests;
