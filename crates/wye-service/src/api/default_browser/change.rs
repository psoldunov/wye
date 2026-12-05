//! The D-Bus side of changing the default browser: Wye's ID and the errors
//! of the shared transaction ([`wye_desktop::default_browser`], DEF-02,
//! DEF-05, DEF-07).

use wye_api::Error;
use wye_core::DesktopId;
use wye_desktop::default_browser::ChangeError;
use wye_desktop::{DefaultBrowserError, WYE_DESKTOP_ID};

/// Wye's desktop ID.
///
/// # Errors
///
/// `Failed` when the built-in ID is invalid (a bug).
pub(crate) fn wye_id() -> Result<DesktopId, Error> {
    DesktopId::new(WYE_DESKTOP_ID)
        .map_err(|error| Error::failed(format!("Wye's desktop ID is invalid: {error}")))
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
