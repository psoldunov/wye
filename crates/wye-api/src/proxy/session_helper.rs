//! The GNOME Shell extension's session helper (internal).

use zbus::proxy;

use crate::Error;

/// What the Shell knows and the service cannot ask Mutter for: the pointer,
/// held modifiers, the focused app and the clipboard. Only the owner of
/// `dev.soldunov.wye` may call it.
#[proxy(
    interface = "dev.soldunov.wye.SessionHelper1",
    default_service = "dev.soldunov.wye.Gnome",
    default_path = "/dev/soldunov/wye/Gnome"
)]
pub trait SessionHelper1 {
    /// The pointer: `x` and `y` in the logical coordinates of `output`,
    /// a connector name such as `DP-1` (PICK-02).
    fn query_pointer(&self) -> Result<(i32, i32, String), Error>;

    /// The modifiers held now, as [`crate::context::Modifier`] names.
    fn query_modifiers(&self) -> Result<Vec<String>, Error>;

    /// The desktop ID of the focused window's app; empty when unknown
    /// (source-app step 4).
    fn focused_app(&self) -> Result<String, Error>;

    /// The clipboard's text; empty when it holds none, or a password
    /// manager's secret or an image (EXT-12).
    fn read_clipboard(&self) -> Result<String, Error>;

    /// Replaces the clipboard text for an explicit copy (PICK-28).
    fn write_clipboard(&self, text: &str) -> Result<(), Error>;

    /// Replace the given `selection` with `text` before `deadline_mono_us`
    /// on `CLOCK_MONOTONIC`. Returns whether the change was applied (EXT-12).
    fn replace_clipboard_until(
        &self,
        selection: u64,
        text: &str,
        deadline_mono_us: u64,
    ) -> Result<bool, Error>;

    /// Start or stop sending [`Self::clipboard_selection_changed`] to the caller.
    fn watch_clipboard(&self, watch: bool) -> Result<(), Error>;

    /// A new copy and its identity, sent to the watching service alone.
    #[zbus(signal)]
    fn clipboard_selection_changed(&self, text: &str, selection: u64) -> zbus::Result<()>;
}
