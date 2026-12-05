//! Changing the default browser (DEF-02, DEF-05): the file work behind
//! `MakeDefault` and `StopBeingDefault`. Blocking.
//!
//! Each change holds the state file's lock from reading the registration to
//! recording it, so changes never interleave, and what Wye is about to
//! replace is saved before a desktop file is touched (DEF-05).

use std::path::Path;

use wye_api::Error;
use wye_core::DesktopId;
use wye_desktop::default_browser::{WEB_TYPES, listed_default_for, release_html, set_handlers};
use wye_desktop::kdeglobals::{self, Applied};
use wye_desktop::{
    DefaultBrowserError, State, StateError, StateLock, WYE_DESKTOP_ID, XdgDirs, current_default,
    find_entry, forwards_links, listed_default, set_default,
};

use super::detect;

/// Wye's desktop ID.
///
/// # Errors
///
/// `Failed` when the built-in ID is invalid (a bug).
pub(crate) fn wye_id() -> Result<DesktopId, Error> {
    DesktopId::new(WYE_DESKTOP_ID)
        .map_err(|error| Error::failed(format!("Wye's desktop ID is invalid: {error}")))
}

/// DEF-02: Wye handles `http` and `https` (and HTML files when
/// `include_html`, DEF-07) in the `mimeapps.list` of `xdg`, and in Plasma's
/// own setting on KDE. What it replaces is recorded in the state file at
/// `state` first (DEF-05); when the change fails, the record is taken back.
///
/// # Errors
///
/// `Failed` when Wye's desktop entry is not installed, the state file cannot
/// be read or saved (nothing is changed then) or a file cannot be written,
/// `ReadOnly` when `mimeapps.list`, or a `kdeglobals` naming another
/// browser, is managed elsewhere.
pub(crate) fn make_default(xdg: &XdgDirs, state: &Path, include_html: bool) -> Result<(), Error> {
    let wye = wye_id()?;
    if find_entry(xdg, &wye).is_none() {
        return Err(Error::failed(format!(
            "Wye's desktop entry ({WYE_DESKTOP_ID}) is not installed, so links sent to Wye \
             would fail; install Wye first"
        )));
    }
    let lock = StateLock::acquire(state).map_err(state_failed)?;
    let before = lock.load().map_err(state_failed)?;
    let previous = current_default(xdg).filter(|id| rememberable(xdg, id, &wye));
    let record = recording(&before, xdg, &wye, previous.clone());
    if record != before {
        lock.save(&record).map_err(state_failed)?;
    }
    register(xdg, &wye, include_html, previous.as_ref()).inspect_err(|_| {
        if record != before
            && let Err(error) = lock.save(&before)
        {
            tracing::warn!(%error, "cannot take back the record of the replaced browser");
        }
    })
}

/// `before` with what making `wye` the default of `xdg` is about to replace:
/// `previous` in `mimeapps.list`, when it may be restored, and Plasma's value
/// unless that stays as it is. What is not replaced stays recorded.
fn recording(before: &State, xdg: &XdgDirs, wye: &DesktopId, previous: Option<DesktopId>) -> State {
    let plasma = kdeglobals::browser(xdg);
    let plasma_stays = !kdeglobals::is_kde(xdg) || plasma.as_deref() == Some(wye.as_str());
    State {
        previous_default_browser: previous.or_else(|| before.previous_default_browser.clone()),
        previous_kdeglobals_browser: if plasma_stays {
            before.previous_kdeglobals_browser.clone()
        } else {
            plasma
        },
        kept_default: None,
        ..before.clone()
    }
}

/// Registers `wye` in the files of `xdg`: Plasma's setting first, so that its
/// failure changes nothing, then `mimeapps.list`, whose failure puts Plasma's
/// value back. A `kdeglobals` that cannot be changed but names no other app
/// is only logged. With `include_html` off, HTML files Wye still claims from
/// an earlier "on" go to `previous`, the browser it replaces (DEF-07).
///
/// # Errors
///
/// As [`make_default`].
fn register(
    xdg: &XdgDirs,
    wye: &DesktopId,
    include_html: bool,
    previous: Option<&DesktopId>,
) -> Result<(), Error> {
    let plasma = match kdeglobals::set_browser(xdg, wye) {
        Ok(applied) => Some(applied),
        Err(error) if detect::plasma_other(xdg, wye).is_some() => {
            return Err(explain_plasma(error));
        }
        Err(error) => {
            tracing::warn!(%error, "cannot set Plasma's default browser");
            None
        }
    };
    if let Err(error) = set_default(xdg, wye, include_html) {
        if let Some(Applied::Set { previous }) = &plasma
            && let Err(undo) = kdeglobals::restore_browser(xdg, wye, previous.as_deref())
        {
            tracing::warn!(error = %undo, "cannot restore Plasma's default browser");
        }
        return Err(explain(error));
    }
    if !include_html && let Err(error) = release_html(xdg, wye, previous) {
        tracing::warn!(%error, "cannot hand Wye's HTML types back");
    }
    Ok(())
}

/// DEF-05: gives back what Wye still holds in the files of `xdg`: each web
/// type `mimeapps.list` gives it goes to the browser it replaced, and
/// Plasma's setting, when it names Wye, gets its earlier value. The record in
/// the state file at `state` is cleared only once all of that worked, and the
/// browser that has the links now is kept (ONB-11). Nothing changes when Wye
/// holds none of them.
///
/// # Errors
///
/// `NotFound` when no previous browser is remembered or it is gone,
/// `Failed` when it would send links back to Wye or a file cannot be read or
/// written, `ReadOnly` when a file to change is managed elsewhere.
pub(crate) fn stop_being_default(xdg: &XdgDirs, state: &Path) -> Result<(), Error> {
    let wye = wye_id()?;
    let lock = StateLock::acquire(state).map_err(state_failed)?;
    let before = lock.load().map_err(state_failed)?;
    let held: Vec<&str> = WEB_TYPES
        .into_iter()
        .filter(|mime| listed_default_for(xdg, mime).as_ref() == Some(&wye))
        .collect();
    let holds_plasma =
        kdeglobals::is_kde(xdg) && kdeglobals::browser(xdg).as_deref() == Some(wye.as_str());
    if held.is_empty() && !holds_plasma {
        return Ok(());
    }
    let to = if held.is_empty() {
        None
    } else {
        Some(restorable(xdg, before.previous_default_browser.as_ref())?)
    };
    if holds_plasma {
        kdeglobals::restore_browser(xdg, &wye, before.previous_kdeglobals_browser.as_deref())
            .map_err(explain_plasma)?;
    }
    if let Some(to) = &to {
        set_handlers(xdg, to, &held).map_err(explain)?;
    }
    if let Err(error) = release_html(xdg, &wye, to.as_ref()) {
        tracing::warn!(%error, "cannot hand Wye's HTML types back");
    }
    let now = to.or_else(|| detect::registration(xdg, &wye).current);
    lock.save(&State {
        previous_default_browser: None,
        previous_kdeglobals_browser: None,
        kept_default: now,
        ..before
    })
    .map_err(state_failed)
}

/// `previous` as a browser links of `xdg` can be given back to (DEF-05,
/// DEF-06).
///
/// # Errors
///
/// `NotFound` when none is remembered or it is no longer installed, `Failed`
/// when it sends links back to the default browser.
fn restorable(xdg: &XdgDirs, previous: Option<&DesktopId>) -> Result<DesktopId, Error> {
    let previous = previous.ok_or_else(|| {
        Error::NotFound(
            "Wye does not remember which browser was the default before it; choose one in \
             your desktop's settings"
                .to_owned(),
        )
    })?;
    let entry = find_entry(xdg, previous).ok_or_else(|| {
        Error::NotFound(format!(
            "{previous}, the default browser before Wye, is no longer installed; choose \
             another in your desktop's settings"
        ))
    })?;
    if forwards_links(&entry) {
        return Err(Error::failed(format!(
            "{previous}, the default browser before Wye, sends links back to the default \
             browser; choose another in your desktop's settings"
        )));
    }
    Ok(previous.clone())
}

/// DEF-07: "Also open local HTML files" changed to `include_html`. While Wye
/// is the default browser in the `mimeapps.list` of `xdg` (whatever Plasma's
/// own setting names, which says nothing about HTML files), the HTML types
/// follow at once: Wye registers for them, or hands them to the browser the
/// state file at `state` says it replaced, when that is still one to give
/// links back to, else drops its own keys. Returns false, changing nothing,
/// while Wye is not the default.
///
/// # Errors
///
/// `Failed` when the state file cannot be locked or a file cannot be written,
/// `ReadOnly` when `mimeapps.list` is managed elsewhere.
pub(crate) fn follow_html(xdg: &XdgDirs, state: &Path, include_html: bool) -> Result<bool, Error> {
    let wye = wye_id()?;
    let lock = StateLock::acquire(state).map_err(state_failed)?;
    if listed_default(xdg).as_ref() != Some(&wye) {
        return Ok(false);
    }
    if include_html {
        set_default(xdg, &wye, true).map_err(explain)?;
    } else {
        let previous = lock
            .load()
            .inspect_err(|error| tracing::warn!(%error, "no browser to give HTML files back to"))
            .ok()
            .and_then(|state| state.previous_default_browser);
        let to = previous
            .as_ref()
            .filter(|id| find_entry(xdg, id).is_some() && rememberable(xdg, id, &wye));
        release_html(xdg, &wye, to).map_err(explain)?;
    }
    Ok(true)
}

/// True when `id`, looked up in `xdg`, may be remembered as the browser to
/// give links back to: not `wye`, and not an app that forwards links to the
/// default browser, which would be Wye again (DEF-06).
fn rememberable(xdg: &XdgDirs, id: &DesktopId, wye: &DesktopId) -> bool {
    id != wye && find_entry(xdg, id).is_none_or(|entry| !forwards_links(&entry))
}

/// The D-Bus error for a state file that cannot be locked, read or saved.
#[allow(
    clippy::needless_pass_by_value,
    reason = "`map_err` hands the error over by value"
)]
fn state_failed(error: StateError) -> Error {
    Error::failed(error.to_string())
}

/// The D-Bus error for a `mimeapps.list` that could not be changed.
fn explain(error: DefaultBrowserError) -> Error {
    match error {
        DefaultBrowserError::Managed { path } => Error::ReadOnly(format!(
            "{} is managed by another tool (for example home-manager's xdg.mimeApps), so \
             Wye cannot change it. Set {WYE_DESKTOP_ID} as the handler for \
             x-scheme-handler/http and x-scheme-handler/https there.",
            path.display()
        )),
        error @ DefaultBrowserError::Io { .. } => Error::failed(error.to_string()),
    }
}

/// The D-Bus error for a `kdeglobals` that could not be changed.
fn explain_plasma(error: DefaultBrowserError) -> Error {
    match error {
        DefaultBrowserError::Managed { path } => Error::ReadOnly(format!(
            "{} is managed by another tool, so Wye cannot change Plasma's default browser; \
             change {} in its [General] group there.",
            path.display(),
            kdeglobals::BROWSER_KEY
        )),
        error @ DefaultBrowserError::Io { .. } => Error::failed(error.to_string()),
    }
}

#[cfg(test)]
mod tests;
