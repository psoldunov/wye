//! The GNOME Shell extension as the session helper
//! (`dev.soldunov.wye.SessionHelper1`, `docs/dbus-api.md`).
//!
//! Mutter offers no data-control protocol, no layer shell and no way to
//! ask for the pointer or the focused window, so on GNOME the service asks
//! the Shell, through Wye's extension: the clipboard (IN-02 to IN-04,
//! TRAY-10, EXT-12 to EXT-15), held modifiers (BRW-03, RUL-27, KEY-06),
//! the pointer (PICK-02) and the focused app (source-app step 4).
//!
//! The helper follows the extension's bus name: everything is unavailable
//! while the extension is not running or does not serve the interface, and
//! available again as soon as it does. The extension answers only the
//! owner of `dev.soldunov.wye`, and sends clipboard changes to it alone,
//! only while the service asked for them ([`ClipboardProvider::set_watching`]:
//! a copy-time rewrite is on).

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_lite::{Stream, StreamExt as _};
use rustix::time::{ClockId, clock_gettime};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use wye_api::context::Modifier;
use wye_api::names::{GNOME_BUS_NAME, GNOME_OBJECT_PATH, SESSION_HELPER_INTERFACE};
use wye_api::picker::Placement;
use wye_api::proxy::SessionHelper1Proxy;
use zbus::fdo::{DBusProxy, IntrospectableProxy};
use zbus::names::BusName;

use super::clipboard::single_line_text;
use super::{
    ClipboardCapabilities, ClipboardProvider, Copied, FocusSource, FocusedApp, ModifierSource,
    PlatformError, PointerSource, Replacement,
};

/// Mechanism name in `Status.capabilities`.
pub const MECHANISM: &str = "gnome-shell";

/// How long a query of the pointer, the modifiers or the focus may take,
/// as long as the other session probes allow.
pub const QUERY_TIMEOUT: Duration = Duration::from_millis(150);

/// How long a clipboard read or write may take.
pub const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(1);

/// Changes the watchers may fall behind by.
const BUFFER: usize = 16;

/// GNOME Shell's own bus name: owned in a GNOME Shell session and nowhere
/// else, unlike `XDG_CURRENT_DESKTOP`, which Budgie and GNOME Flashback
/// also set to include `GNOME`.
pub const SHELL_BUS_NAME: &str = "org.gnome.Shell";

/// How long asking the bus whether GNOME Shell runs may take.
const SESSION_CHECK_TIMEOUT: Duration = Duration::from_secs(1);

/// Whether this is a GNOME Shell session (ADV-12): `org.gnome.Shell` has an
/// owner on `connection`. One `NameHasOwner` call, asked each time, so a
/// Shell that starts after the service counts as soon as it runs. A bus that
/// cannot be asked counts as no GNOME session.
pub async fn is_gnome_session(connection: &zbus::Connection) -> bool {
    let asked = tokio::time::timeout(SESSION_CHECK_TIMEOUT, async {
        let name = BusName::try_from(SHELL_BUS_NAME)?;
        let owned = DBusProxy::new(connection)
            .await?
            .name_has_owner(name)
            .await?;
        Ok::<_, zbus::Error>(owned)
    })
    .await;
    match asked {
        Ok(Ok(owned)) => owned,
        Ok(Err(error)) => {
            tracing::debug!(%error, "cannot tell whether GNOME Shell runs");
            false
        }
        Err(_) => {
            tracing::debug!("the bus did not tell in time whether GNOME Shell runs");
            false
        }
    }
}

/// The extension's `SessionHelper1`, while it is there.
#[derive(Debug)]
pub struct ShellHelper {
    inner: Arc<Inner>,
    follower: JoinHandle<()>,
}

/// The helper associated with one unique bus owner and its watch support.
#[derive(Debug, Clone)]
struct Attached {
    proxy: SessionHelper1Proxy<'static>,
    clipboard_watch: bool,
    selection: Arc<Mutex<Option<Announcement>>>,
}

/// The most recent copy announced by one helper attachment.
#[derive(Debug, Clone, Copy)]
struct Announcement {
    local: u64,
    remote: Option<u64>,
}

#[derive(Debug)]
struct Inner {
    connection: zbus::Connection,
    /// The helper at its owner's unique name; `None` while there is none.
    helper: Mutex<Option<Attached>>,
    /// Whether `helper` is there, announced on each change.
    presence: watch::Sender<bool>,
    /// Whether the service wants clipboard changes.
    watching: watch::Sender<bool>,
    changes: broadcast::Sender<Copied>,
    next_selection: AtomicU64,
}

impl ShellHelper {
    /// Follow the extension on `connection`: it may start before or after
    /// the service, restart with the Shell, or never come.
    #[must_use]
    pub fn start(connection: &zbus::Connection) -> Self {
        let inner = Arc::new(Inner {
            connection: connection.clone(),
            helper: Mutex::new(None),
            presence: watch::Sender::new(false),
            watching: watch::Sender::new(false),
            changes: broadcast::Sender::new(BUFFER),
            next_selection: AtomicU64::new(1),
        });
        let follower = tokio::spawn(follow(Arc::clone(&inner)));
        Self { inner, follower }
    }

    /// Whether the extension serves the helper now.
    #[must_use]
    pub fn present(&self) -> bool {
        self.inner.current().is_some()
    }

    /// [`ShellHelper::present`] now and each time it changes: the
    /// capabilities in `Status` follow it.
    #[must_use]
    pub fn presence(&self) -> watch::Receiver<bool> {
        self.inner.presence.subscribe()
    }

    fn mechanism(&self) -> Option<&'static str> {
        self.present().then_some(MECHANISM)
    }

    /// Waits up to `patience` for the extension to attach, then asks it for
    /// the held modifiers, discarding them: whether it answers this process.
    ///
    /// # Errors
    ///
    /// [`PlatformError::Unavailable`] when no extension attached in time,
    /// [`PlatformError::Timeout`] when it did not reply, and
    /// [`PlatformError::Failed`] when it refused, as it does any caller that
    /// is not the service.
    pub async fn check(&self, patience: Duration) -> Result<(), PlatformError> {
        let mut presence = self.presence();
        let _ = tokio::time::timeout(patience, presence.wait_for(|there| *there)).await;
        let helper = self.inner.helper()?;
        within(QUERY_TIMEOUT, helper.proxy.query_modifiers())
            .await
            .map(drop)
    }
}

impl Drop for ShellHelper {
    fn drop(&mut self) {
        self.follower.abort();
    }
}

impl Inner {
    /// The attachment for the current helper owner, if there is one.
    fn current(&self) -> Option<Attached> {
        self.helper
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Use `helper` from now on, and tell the followers of
    /// [`ShellHelper::presence`] when it appeared or went.
    fn set(&self, helper: Option<Attached>) {
        let there = helper.is_some();
        *self.helper.lock().unwrap_or_else(PoisonError::into_inner) = helper;
        self.presence
            .send_if_modified(|present| std::mem::replace(present, there) != there);
    }

    /// Return the current attachment.
    ///
    /// # Errors
    ///
    /// When no GNOME Shell helper is available.
    fn helper(&self) -> Result<Attached, PlatformError> {
        self.current().ok_or_else(|| {
            PlatformError::Unavailable("Wye's GNOME Shell extension is not running".to_owned())
        })
    }
}

/// Track the extension's bus name for as long as the helper lives.
async fn follow(inner: Arc<Inner>) {
    if let Err(error) = follow_owner(&inner).await {
        tracing::warn!(%error, "cannot follow the GNOME Shell extension");
    }
    inner.set(None);
}

/// Tracks owners on `inner`'s bus and cancels work for the departed helper.
///
/// # Errors
///
/// Returns D-Bus errors from following or decoding owner changes.
async fn follow_owner(inner: &Inner) -> zbus::Result<()> {
    let bus = DBusProxy::new(&inner.connection).await?;
    let mut owners = bus
        .receive_name_owner_changed_with_args(&[(0, GNOME_BUS_NAME)])
        .await?;
    let mut owner = match bus.get_name_owner(BusName::try_from(GNOME_BUS_NAME)?).await {
        Ok(owner) => Some(owner.to_string()),
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => None,
        Err(error) => return Err(error.into()),
    };
    loop {
        let next = if let Some(owner) = owner.take() {
            tokio::select! {
                biased;
                change = owners.next() => change,
                () = attach(inner, &owner) => owners.next().await,
            }
        } else {
            owners.next().await
        };
        inner.set(None);
        let Some(change) = next else {
            return Ok(());
        };
        owner = change.args()?.new_owner().as_ref().map(ToString::to_string);
    }
}

/// Attaches `inner` to `owner` after the bounded initial calls settle,
/// then forwards clipboard changes until the owner or its stream goes away.
async fn attach(inner: &Inner, owner: &str) {
    let (helper, changes) =
        match tokio::time::timeout(CLIPBOARD_TIMEOUT, connect(&inner.connection, owner)).await {
            Ok(Ok(Some(attached))) => attached,
            Ok(Ok(None)) => {
                tracing::info!(owner, "the GNOME Shell extension serves no session helper");
                return;
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, owner, "cannot reach the GNOME Shell extension");
                return;
            }
            Err(_) => {
                tracing::warn!(owner, "the GNOME Shell extension probe timed out");
                return;
            }
        };
    let mut watching = inner.watching.subscribe();
    if changes.is_some() {
        let wanted = *watching.borrow_and_update();
        tell_watching(&helper, wanted).await;
    }
    inner.set(Some(helper.clone()));
    tracing::info!(owner, "the GNOME Shell extension is the session helper");
    if let Some(changes) = changes {
        forward_clipboard(inner, &helper, changes, watching).await;
    }
}

impl Attached {
    /// Returns the latest announcement if it still identifies `copied`.
    fn selection(&self, copied: &Copied) -> Option<Announcement> {
        self.selection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .filter(|selection| selection.local == copied.selection)
    }
}

/// Applies `watching` preferences to `helper` and forwards its subscribed
/// `changes` to `inner` while clipboard watching is enabled.
async fn forward_clipboard(
    inner: &Inner,
    helper: &Attached,
    mut changes: Changes,
    mut watching: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            result = watching.changed() => {
                if result.is_err() {
                    return;
                }
                let wanted = *watching.borrow_and_update();
                tell_watching(helper, wanted).await;
            }
            signal = changes.next() => {
                let Some((text, remote)) = signal else {
                    return;
                };
                if *watching.borrow() {
                    let selection = inner.next_selection.fetch_add(1, Ordering::Relaxed);
                    *helper.selection.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(Announcement { local: selection, remote });
                    let _ = inner.changes.send(Copied { text, selection, may_echo: remote.is_none() });
                }
            }
        }
    }
}

/// Asks the compatible `helper` to enable or disable watching as `wanted`,
/// logging errors and timeouts.
async fn tell_watching(helper: &Attached, wanted: bool) {
    if let Err(error) = within(CLIPBOARD_TIMEOUT, helper.proxy.watch_clipboard(wanted)).await {
        tracing::warn!(%error, wanted, "cannot switch the Shell's clipboard watch");
    }
}

type Changes = Pin<Box<dyn Stream<Item = (String, Option<u64>)> + Send>>;

/// Inspect `owner` on `connection` and return its helper plus a subscribed
/// stream if it supports safe clipboard rewrites (EXT-12).
///
/// # Errors
///
/// When the bus or helper cannot complete the probe.
async fn connect(
    connection: &zbus::Connection,
    owner: &str,
) -> zbus::Result<Option<(Attached, Option<Changes>)>> {
    let introspection = IntrospectableProxy::builder(connection)
        .destination(owner.to_owned())?
        .path(GNOME_OBJECT_PATH)?
        .build()
        .await?
        .introspect()
        .await?;
    if !introspection.contains(&format!("\"{SESSION_HELPER_INTERFACE}\"")) {
        return Ok(None);
    }
    let conditional = introspection.contains(r#"name="ClipboardSelectionChanged""#)
        && introspection.contains(r#"name="ReplaceClipboardUntil""#);
    let legacy = introspection.contains(r#"name="ReadWatchedClipboard""#)
        && introspection.contains(r#"name="RewriteClipboardUntil""#);
    let proxy = SessionHelper1Proxy::builder(connection)
        .destination(owner.to_owned())?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?;
    let changes: Option<Changes> = if conditional {
        Some(Box::pin(
            proxy
                .receive_clipboard_selection_changed()
                .await?
                .filter_map(|signal| {
                    let args = signal.args().ok()?;
                    Some((single_line_text(args.text())?, Some(*args.selection())))
                }),
        ))
    } else if legacy {
        Some(Box::pin(
            proxy
                .receive_clipboard_changed()
                .await?
                .filter_map(|signal| {
                    let args = signal.args().ok()?;
                    Some((single_line_text(args.text())?, None))
                }),
        ))
    } else {
        None
    };
    Ok(Some((
        Attached {
            proxy,
            clipboard_watch: changes.is_some(),
            selection: Arc::default(),
        },
        changes,
    )))
}

/// `work`, or [`PlatformError::Timeout`] after `deadline`.
async fn within<T>(
    deadline: Duration,
    work: impl Future<Output = Result<T, wye_api::Error>>,
) -> Result<T, PlatformError> {
    match tokio::time::timeout(deadline, work).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(PlatformError::Failed(error.to_string())),
        Err(_) => Err(PlatformError::Timeout(deadline)),
    }
}

/// The single line in the clipboard text the helper's `reply` brings.
///
/// # Errors
///
/// When the extension refuses, or takes longer than [`CLIPBOARD_TIMEOUT`].
async fn clipboard_line(
    reply: impl Future<Output = Result<String, wye_api::Error>>,
) -> Result<Option<String>, PlatformError> {
    let text = within(CLIPBOARD_TIMEOUT, reply).await?;
    Ok(single_line_text(&text))
}

/// `work` on the helper, logging and forgetting a failure: the queries
/// below answer "unknown" rather than fail.
async fn query<T, F>(
    inner: &Inner,
    what: &str,
    work: impl FnOnce(SessionHelper1Proxy<'static>) -> F,
) -> Option<T>
where
    F: Future<Output = Result<T, wye_api::Error>>,
{
    let helper = inner.current()?;
    within(QUERY_TIMEOUT, work(helper.proxy))
        .await
        .inspect_err(|error| tracing::debug!(%error, "the Shell did not tell {what}"))
        .ok()
}

/// The modifiers in `names` that Wye knows; unknown names are left out.
#[must_use]
pub fn modifiers_from(names: &[String]) -> Vec<Modifier> {
    names.iter().filter_map(|name| name.parse().ok()).collect()
}

/// The focused app from the desktop ID the Shell reports; `None` when it
/// reports none.
#[must_use]
pub fn focused_from(desktop_id: &str) -> Option<FocusedApp> {
    let id = desktop_id.trim();
    (!id.is_empty()).then(|| FocusedApp {
        desktop_id: Some(id.to_owned()),
        ..FocusedApp::default()
    })
}

#[async_trait]
impl ClipboardProvider for ShellHelper {
    /// Read one line from the Shell's ordinary clipboard.
    ///
    /// # Errors
    ///
    /// When the helper cannot read the clipboard.
    async fn read(&self) -> Result<Option<String>, PlatformError> {
        let helper = self.inner.helper()?;
        clipboard_line(helper.proxy.read_clipboard()).await
    }

    /// Write `text` through the Shell helper.
    ///
    /// # Errors
    ///
    /// When the helper cannot write the clipboard.
    async fn write(&self, text: &str) -> Result<(), PlatformError> {
        let helper = self.inner.helper()?;
        within(CLIPBOARD_TIMEOUT, helper.proxy.write_clipboard(text)).await
    }

    /// Replaces `copied` with `text` by `deadline`. Current helpers compare
    /// the selection and write in the same Shell turn. Legacy helpers still
    /// have a race between the plain-text check and the write, and cannot
    /// identify a repeat of the same text before its signal arrives.
    ///
    /// # Errors
    ///
    /// Returns an error when the helper fails or the deadline passes.
    async fn replace(
        &self,
        copied: &Copied,
        text: &str,
        deadline: Instant,
    ) -> Result<Replacement, PlatformError> {
        let helper = self.inner.helper()?;
        if !helper.clipboard_watch {
            return Ok(Replacement::NotReplaceable);
        }
        let Some(announcement) = helper.selection(copied) else {
            return Ok(Replacement::Superseded);
        };
        let clock = clock_gettime(ClockId::Monotonic);
        let timeout = || PlatformError::Timeout(CLIPBOARD_TIMEOUT);
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(timeout)?;
        let remote_deadline = Duration::try_from(clock)
            .ok()
            .and_then(|now| u64::try_from((now + remaining).as_micros()).ok())
            .ok_or_else(|| PlatformError::Failed("invalid clipboard clock reading".to_owned()))?;
        if let Some(selection) = announcement.remote {
            let applied = within(
                remaining,
                helper
                    .proxy
                    .replace_clipboard_until(selection, text, remote_deadline),
            )
            .await?;
            return if applied {
                Ok(Replacement::Replaced)
            } else if Instant::now() >= deadline {
                Err(timeout())
            } else {
                Ok(Replacement::Superseded)
            };
        }
        let current = within(remaining, helper.proxy.read_watched_clipboard()).await?;
        if helper.selection(copied).is_none() {
            return Ok(Replacement::Superseded);
        }
        match wye_core::clipboard::single_line(&current) {
            None => return Ok(Replacement::NotReplaceable),
            Some(current) if current != copied.text => return Ok(Replacement::Superseded),
            Some(_) => (),
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(timeout)?;
        if within(
            remaining,
            helper.proxy.rewrite_clipboard_until(text, remote_deadline),
        )
        .await?
        {
            Ok(Replacement::Replaced)
        } else {
            Err(timeout())
        }
    }

    /// Subscribe to clipboard copies from compatible helpers, including
    /// those that attach after the subscription starts.
    fn watch(&self) -> Option<broadcast::Receiver<Copied>> {
        Some(self.inner.changes.subscribe())
    }

    /// Updates the clipboard watch preference to `wanted`.
    fn set_watching(&self, wanted: bool) {
        self.inner
            .watching
            .send_if_modified(|current| std::mem::replace(current, wanted) != wanted);
    }

    /// Report which clipboard operations the current owner supports (EXT-12).
    fn capabilities(&self) -> ClipboardCapabilities {
        let helper = self.inner.current();
        let mechanism = helper.as_ref().map(|_| MECHANISM);
        let clipboard_watch = helper.is_some_and(|helper| helper.clipboard_watch);
        ClipboardCapabilities {
            read: mechanism,
            watch: clipboard_watch.then_some(MECHANISM),
            write: mechanism,
        }
    }
}

#[async_trait]
impl ModifierSource for ShellHelper {
    async fn held(&self) -> Option<Vec<Modifier>> {
        query(&self.inner, "the held modifiers", |helper| async move {
            helper.query_modifiers().await
        })
        .await
        .map(|names| modifiers_from(&names))
    }

    fn mechanism(&self) -> Option<&'static str> {
        Self::mechanism(self)
    }
}

#[async_trait]
impl PointerSource for ShellHelper {
    async fn pointer(&self) -> Option<Placement> {
        let (x, y, output) = query(&self.inner, "the pointer", |helper| async move {
            helper.query_pointer().await
        })
        .await?;
        (!output.is_empty()).then_some(Placement { output, x, y })
    }

    fn mechanism(&self) -> Option<&'static str> {
        Self::mechanism(self)
    }
}

#[async_trait]
impl FocusSource for ShellHelper {
    async fn focused(&self) -> Option<FocusedApp> {
        let id = query(&self.inner, "the focused app", |helper| async move {
            helper.focused_app().await
        })
        .await?;
        focused_from(&id)
    }

    fn mechanism(&self) -> Option<&'static str> {
        Self::mechanism(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_wyes_modifier_names_count() {
        let names = ["Shift", "Hyper", "Super"].map(str::to_owned);
        assert_eq!(
            modifiers_from(&names),
            vec![Modifier::Shift, Modifier::Super]
        );
    }

    #[test]
    fn an_empty_desktop_id_is_no_app() {
        assert_eq!(focused_from("  "), None);
        assert_eq!(
            focused_from("org.gnome.Ptyxis.desktop"),
            Some(FocusedApp {
                desktop_id: Some("org.gnome.Ptyxis.desktop".to_owned()),
                ..FocusedApp::default()
            })
        );
    }
}
