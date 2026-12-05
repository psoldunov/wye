//! The D-Bus side of changing the default browser: the HTML types following
//! their setting (DEF-07) and the errors of the shared transaction
//! ([`wye_desktop::default_browser`], DEF-02, DEF-05). Blocking.

use std::path::Path;

use wye_api::Error;
use wye_core::DesktopId;
use wye_desktop::default_browser::{ChangeError, release_html, rememberable, set_html_default};
use wye_desktop::{
    DefaultBrowserError, StateLock, WYE_DESKTOP_ID, XdgDirs, find_entry, is_default,
};

/// Wye's desktop ID.
///
/// # Errors
///
/// `Failed` when the built-in ID is invalid (a bug).
pub(crate) fn wye_id() -> Result<DesktopId, Error> {
    DesktopId::new(WYE_DESKTOP_ID)
        .map_err(|error| Error::failed(format!("Wye's desktop ID is invalid: {error}")))
}

/// DEF-07: "Also open local HTML files" changed to `include_html`. While Wye
/// is listed for both `http` and `https` in the `mimeapps.list` of `xdg`
/// (whatever Plasma's own setting names, which says nothing about HTML
/// files), the HTML types, and nothing else, follow at once: Wye registers
/// for them, or hands them to the browser the state file at `state` says it
/// replaced, when that is still one to give links back to, else drops its own
/// keys. The state file's lock is held throughout, so this never interleaves
/// with `MakeDefault` or `StopBeingDefault`. Returns false, changing nothing,
/// while Wye is not the default.
///
/// # Errors
///
/// `Failed` when the state file cannot be locked or a file cannot be written,
/// `ReadOnly` when `mimeapps.list` is managed elsewhere.
pub(crate) fn follow_html(xdg: &XdgDirs, state: &Path, include_html: bool) -> Result<bool, Error> {
    let wye = wye_id()?;
    let lock = StateLock::acquire(state).map_err(|error| refused(error.into()))?;
    if !is_default(xdg, &wye) {
        return Ok(false);
    }
    if include_html {
        set_html_default(xdg, &wye).map_err(explain)?;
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

/// The D-Bus error for `error`, a default browser that could not be taken or
/// given back.
pub(crate) fn refused(error: ChangeError) -> Error {
    match error {
        ChangeError::Files(error) => explain(error),
        error @ ChangeError::Plasma(DefaultBrowserError::Managed { .. }) => {
            Error::ReadOnly(error.to_string())
        }
        error @ (ChangeError::NoPrevious | ChangeError::PreviousGone(_)) => {
            Error::NotFound(error.to_string())
        }
        error @ (ChangeError::NotInstalled
        | ChangeError::PreviousForwards(_)
        | ChangeError::Plasma(DefaultBrowserError::Io { .. })
        | ChangeError::State(_)) => Error::failed(error.to_string()),
    }
}

/// The D-Bus error for `error`, a file that could not be changed.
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
