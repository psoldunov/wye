//! The D-Bus side of changing the default browser: Wye's ID and the errors
//! of the shared transaction ([`wye_desktop::default_browser`], DEF-02,
//! DEF-05, DEF-07).

use wye_api::Error;
use wye_core::DesktopId;
use wye_desktop::default_browser::{ChangeError, managed_mimeapps_message};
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

/// Returns the D-Bus error for `error`, with managed-file guidance based on
/// whether the caller was `making_default`.
pub(crate) fn refused(error: ChangeError, making_default: bool) -> Error {
    match error {
        ChangeError::Files(DefaultBrowserError::Managed { path }) => {
            Error::ReadOnly(managed_mimeapps_message(&path, making_default))
        }
        error @ ChangeError::Plasma(DefaultBrowserError::Managed { .. }) => {
            Error::ReadOnly(error.to_string())
        }
        error @ (ChangeError::NoPrevious | ChangeError::PreviousGone(_)) => {
            Error::NotFound(error.to_string())
        }
        error @ (ChangeError::NotInstalled
        | ChangeError::PreviousForwards(_)
        | ChangeError::PreviousUnsupported(..)
        | ChangeError::Files(
            DefaultBrowserError::Io { .. } | DefaultBrowserError::Rollback { .. },
        )
        | ChangeError::Plasma(
            DefaultBrowserError::Io { .. } | DefaultBrowserError::Rollback { .. },
        )
        | ChangeError::State(_)) => Error::failed(error.to_string()),
    }
}
