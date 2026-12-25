//! Everything the service asks of the desktop session, behind traits.
//!
//! Each trait has a real implementation in its own module, a no-op that
//! reports "unavailable", and a fake in [`fake`] for tests on a private bus
//! without a desktop. [`session`] puts the real ones together for
//! `wye service` and `wye debug probe`.
//!
//! Every `mechanism` method names what is in use (for example
//! `"wayland-layer-shell"` or `"portal"`) or returns `None` when the session
//! cannot do it; `Status.capabilities` reports these (KEY-06, DLG-ABT-02).

pub mod clipboard;
pub mod fake;
pub mod focus;
pub mod gnome_shell;
pub mod http;
pub mod kwin;
pub mod lock;
pub mod modifiers;
pub mod notify;
pub mod probe;
pub mod scope;
pub mod session;
pub mod shortcuts;
pub mod sni;
pub mod types;
pub mod x11;

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{broadcast, oneshot, watch};
use wye_api::context::Modifier;
use wye_api::picker::Placement;
use wye_api::tray::TrayMenu;
use wye_desktop::LaunchCommand;
use wye_desktop::launch::{Activation, scope::ScopeApp};

pub use types::{
    BoundShortcut, ClipboardCapabilities, FocusedApp, HttpMethod, HttpRequest, HttpResponse,
    Notification, NotificationAction, NotificationId, PlatformError, TrayEvent,
};

/// The text of the configuration file at `path`, for what must be known before
/// the configuration is loaded; `None` when it is missing or unreadable, which
/// is logged unless the file is just missing.
async fn config_text(path: &Path) -> Option<String> {
    tokio::fs::read_to_string(path)
        .await
        .inspect_err(|error| {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, path = %path.display(), "cannot read the configuration");
            }
        })
        .ok()
}

/// Modifiers held right now (BRW-03, RUL-27, KEY-06).
#[async_trait]
pub trait ModifierSource: Send + Sync {
    /// The held modifiers, or `None` when they cannot be known.
    async fn held(&self) -> Option<Vec<Modifier>>;
    /// How modifiers are probed.
    fn mechanism(&self) -> Option<&'static str>;
}

/// The pointer, for placing the picker (PICK-02).
#[async_trait]
pub trait PointerSource: Send + Sync {
    /// Where the pointer is, or `None` when unknown.
    async fn pointer(&self) -> Option<Placement>;
    /// How the pointer is read.
    fn mechanism(&self) -> Option<&'static str>;
}

/// The focused window's app (source-app step 4).
#[async_trait]
pub trait FocusSource: Send + Sync {
    /// The focused app, or `None` when unknown.
    async fn focused(&self) -> Option<FocusedApp>;
    /// How focus is read.
    fn mechanism(&self) -> Option<&'static str>;
}

/// Screen-lock state (PKS-07).
pub trait LockMonitor: Send + Sync {
    /// Current state and changes: `true` while locked.
    fn locked(&self) -> watch::Receiver<bool>;
    /// Where the state comes from.
    fn mechanism(&self) -> Option<&'static str>;
}

/// Desktop notifications (PIPE-02, LAUNCH-07, DEF-03, SCR-22).
#[async_trait]
pub trait Notifier: Send + Sync {
    /// Show a notification; returns its ID.
    async fn notify(&self, notification: &Notification) -> Result<u32, PlatformError>;
    /// Deliver `notification` and await the server's reply, which may be delayed.
    ///
    /// # Errors
    ///
    /// Returns the delivery error if the server refuses the request.
    async fn notify_with_reply(
        &self,
        notification: &Notification,
    ) -> Result<NotificationId, PlatformError> {
        self.notify(notification).await.map(NotificationId::from)
    }
    /// Withdraw notification `id` (DEF-03: a takeover that was fixed).
    ///
    /// # Errors
    ///
    /// Returns an error if the original daemon cannot process the request.
    async fn close(&self, id: NotificationId) -> Result<(), PlatformError>;
    /// Buttons the user pressed.
    fn actions(&self) -> broadcast::Receiver<NotificationAction>;
}

/// Starting apps (LAUNCH-01 to LAUNCH-05).
#[async_trait]
pub trait Launcher: Send + Sync {
    /// Starts `command` with `activation` and returns the PID.
    /// Sends the reason to `failed` on an early failed exit (LAUNCH-07).
    async fn launch_watched(
        &self,
        command: &LaunchCommand,
        activation: &Activation,
        failed: oneshot::Sender<String>,
    ) -> Result<u32, PlatformError>;
}

/// Moving launched apps into their own systemd scope (LAUNCH-06).
#[async_trait]
pub trait ScopeManager: Send + Sync {
    /// Moves `pid` into a transient scope identified by `app` and described by `name`.
    async fn adopt(&self, pid: u32, app: ScopeApp<'_>, name: &str) -> Result<(), PlatformError>;
}

/// One announced copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    /// The single-line text that was copied.
    pub text: String,
    /// The provider's identity for this copy (EXT-12).
    pub selection: u64,
}

/// A conditional clipboard write that completed without a platform error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replacement {
    /// The provider accepted the write.
    Replaced,
    /// A newer selection took the place of the announced copy.
    Superseded,
    /// The provider cannot safely replace the current content.
    NotReplaceable,
}

/// The clipboard (IN-02 to IN-04, TRAY-10, EXT-12 to EXT-15).
#[async_trait]
pub trait ClipboardProvider: Send + Sync {
    /// The clipboard's single-line text, if any. Secrets are never returned.
    async fn read(&self) -> Result<Option<String>, PlatformError>;

    /// Writes `text` by `deadline`, only if the expected `selection`, when
    /// provided, still holds. `None` performs an explicit copy and returns
    /// [`Replacement::Replaced`] on success (EXT-12, PICK-28).
    ///
    /// # Errors
    ///
    /// Returns an error when the provider fails or the deadline expires.
    async fn replace(
        &self,
        selection: Option<u64>,
        text: &str,
        deadline: std::time::Instant,
    ) -> Result<Replacement, PlatformError>;

    /// New clipboard text as it is copied, when watching is possible.
    fn watch(&self) -> Option<broadcast::Receiver<Copied>>;

    /// Whether a copy-time rewrite is on, so changes are wanted (EXT-12).
    fn set_watching(&self, _wanted: bool) {}

    /// What is possible in this session.
    fn capabilities(&self) -> ClipboardCapabilities;
}

/// A bind the desktop has not answered yet; its result comes when it does.
pub type PendingBind = tokio::task::JoinHandle<Result<(), PlatformError>>;

/// Global shortcuts (KEY-40, KEY-41, ADV-05 to ADV-07).
#[async_trait]
pub trait ShortcutProvider: Send + Sync {
    /// The bindings as the mechanism reports them.
    async fn bindings(&self) -> Result<Vec<BoundShortcut>, PlatformError>;
    /// Ask for `trigger` on `action`; an empty trigger clears it. `Ok(None)`
    /// means settled; a [`PendingBind`] may still be refused.
    async fn bind(&self, action: &str, trigger: &str)
    -> Result<Option<PendingBind>, PlatformError>;
    /// Rebind only the named `overrides`, clearing a trigger for `None`.
    /// Batch mechanisms apply them together. The result follows [`Self::bind`].
    ///
    /// # Errors
    ///
    /// When the desktop refuses or cannot bind, or an independent mechanism
    /// receives more than one override.
    async fn bind_overrides(
        &self,
        overrides: &[(&'static str, Option<&str>)],
    ) -> Result<Option<PendingBind>, PlatformError> {
        match overrides {
            [] => Ok(None),
            [(action, trigger)] => self.bind(action, trigger.unwrap_or_default()).await,
            _ => Err(PlatformError::Failed(
                "this shortcut mechanism binds actions independently".to_owned(),
            )),
        }
    }
    /// The last accepted preferences on a batch mechanism, or `None` if
    /// the desktop binds actions independently.
    fn accepted_preferences(&self) -> Option<shortcuts::Preferred> {
        None
    }
    /// Open the mechanism's own configuration dialog.
    async fn configure(&self) -> Result<(), PlatformError>;
    /// Action IDs as their shortcuts are pressed.
    fn activations(&self) -> broadcast::Receiver<String>;
    /// How shortcuts are registered.
    fn mechanism(&self) -> Option<&'static str>;
}

/// HTTP for short-link expansion and Songlink (PIPE-03, EXT-15). Blocking:
/// the pipeline calls it from `spawn_blocking`.
pub trait HttpClient: Send + Sync {
    /// Send one request.
    ///
    /// # Errors
    ///
    /// [`PlatformError::Timeout`] when no answer came in time,
    /// [`PlatformError::Failed`] for anything else.
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, PlatformError>;
}

/// The `StatusNotifierItem` tray (TRAY-01 to TRAY-18): one item whose
/// `DBusMenu` renders the `Tray` model.
#[async_trait]
pub trait StatusNotifier: Send + Sync {
    /// Show the item with `menu`, or update the one shown.
    async fn show(&self, menu: &TrayMenu) -> Result<(), PlatformError>;
    /// Remove the item; nothing happens when none is shown.
    async fn hide(&self);
    /// What the user did with the item.
    fn events(&self) -> broadcast::Receiver<TrayEvent>;
    /// How the item is shown.
    fn mechanism(&self) -> Option<&'static str>;
    /// Whether a tray host draws the item that is shown (TRAY-05). True
    /// unless the integration can tell otherwise.
    async fn hosted(&self) -> bool {
        true
    }
}

/// One implementation of every platform trait.
#[derive(Clone)]
pub struct Platform {
    pub modifiers: Arc<dyn ModifierSource>,
    pub pointer: Arc<dyn PointerSource>,
    pub focus: Arc<dyn FocusSource>,
    pub lock: Arc<dyn LockMonitor>,
    pub notifier: Arc<dyn Notifier>,
    pub launcher: Arc<dyn Launcher>,
    pub scope: Arc<dyn ScopeManager>,
    pub clipboard: Arc<dyn ClipboardProvider>,
    pub shortcuts: Arc<dyn ShortcutProvider>,
    pub http: Arc<dyn HttpClient>,
    /// The `StatusNotifierItem`, shown unless an external tray host
    /// registered (TRAY-01).
    pub sni: Arc<dyn StatusNotifier>,
    /// `KWin` queries waiting for their `KWin1.Report`; shared by the
    /// pointer and focus helper and the bus object that receives.
    pub kwin_reports: kwin::Reports,
}

impl Platform {
    /// Nothing available: every integration answers "unavailable" or
    /// "unknown". What the service falls back to when it cannot detect the
    /// session.
    #[must_use]
    pub fn unavailable() -> Self {
        Self {
            modifiers: Arc::new(modifiers::NoModifiers),
            pointer: Arc::new(kwin::NoPointer),
            focus: Arc::new(focus::NoFocus),
            lock: Arc::new(lock::NoLockMonitor::default()),
            notifier: Arc::new(notify::NoNotifier::new()),
            launcher: Arc::new(scope::NoLauncher),
            scope: Arc::new(scope::NoScopes),
            clipboard: Arc::new(clipboard::NoClipboard),
            shortcuts: Arc::new(shortcuts::NoShortcuts::new()),
            http: Arc::new(http::NoHttp),
            sni: Arc::new(sni::NoStatusNotifier::new()),
            kwin_reports: kwin::Reports::default(),
        }
    }
}

impl std::fmt::Debug for Platform {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Platform")
            .field("modifiers", &self.modifiers.mechanism())
            .field("pointer", &self.pointer.mechanism())
            .field("focus", &self.focus.mechanism())
            .field("lock", &self.lock.mechanism())
            .field("clipboard", &self.clipboard.capabilities())
            .field("shortcuts", &self.shortcuts.mechanism())
            .finish_non_exhaustive()
    }
}
