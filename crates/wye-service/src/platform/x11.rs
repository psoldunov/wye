//! X11 session probes: pointer (`QueryPointer` and the `RandR` monitor under
//! it, PICK-02), held modifiers (its mask, KEY-06) and the active window
//! (`_NET_ACTIVE_WINDOW`, then `_NET_WM_PID`, `_KDE_NET_WM_DESKTOP_FILE` or
//! `_GTK_APPLICATION_ID`, and `WM_CLASS`; source-app step 4).
//!
//! x11rb's pure-Rust connection is blocking, so the probes share one
//! connection, take turns on it on a blocking thread, and give up after
//! [`TIMEOUT`].

pub mod parse;

use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Mutex;
use wye_api::context::Modifier;
use wye_api::picker::Placement;
use x11rb::connection::Connection as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

use self::parse::Monitor;
use super::{FocusSource, FocusedApp, PlatformError, PointerSource};

/// Mechanism name in `Status.capabilities`.
pub const MECHANISM: &str = "x11";

/// How long one probe may take.
pub const TIMEOUT: Duration = Duration::from_millis(150);

/// Longest property value read, in 32-bit units.
const PROPERTY_LENGTH: u32 = 1024;

/// A connection and the default screen's root window.
type Connected = (RustConnection, Window);

/// The probes' connection, kept between links.
static CONNECTION: Mutex<Option<Connected>> = Mutex::const_new(None);

/// X11 pointer and focus.
#[derive(Debug, Clone, Copy, Default)]
pub struct X11Probe;

impl X11Probe {
    /// The start-up self-check: the X server is reachable.
    ///
    /// # Errors
    ///
    /// When it is not.
    pub async fn check() -> Result<Self, PlatformError> {
        with_connection(|_, _| Ok(())).await.map(|()| Self)
    }
}

#[async_trait]
impl PointerSource for X11Probe {
    async fn pointer(&self) -> Option<Placement> {
        with_connection(pointer)
            .await
            .inspect_err(|error| tracing::info!(%error, "pointer unknown"))
            .ok()
            .flatten()
    }

    fn mechanism(&self) -> Option<&'static str> {
        Some(MECHANISM)
    }
}

#[async_trait]
impl FocusSource for X11Probe {
    async fn focused(&self) -> Option<FocusedApp> {
        with_connection(active_window)
            .await
            .inspect_err(|error| tracing::info!(%error, "focused app unknown"))
            .ok()
            .flatten()
    }

    fn mechanism(&self) -> Option<&'static str> {
        Some(MECHANISM)
    }
}

/// The modifiers held now, from the pointer's mask.
///
/// # Errors
///
/// When the X server cannot be asked in time.
pub async fn held_modifiers() -> Result<Vec<Modifier>, PlatformError> {
    with_connection(|connection, root| {
        let reply = connection
            .query_pointer(root)
            .map_err(failed)?
            .reply()
            .map_err(failed)?;
        Ok(parse::modifiers(u16::from(reply.mask)))
    })
    .await
}

/// Run `work` on the probes' connection with the default screen's root
/// window.
///
/// # Errors
///
/// What `work` or connecting reports, or `Timeout` after [`TIMEOUT`].
async fn with_connection<T: Send + 'static>(
    work: fn(&RustConnection, Window) -> Result<T, PlatformError>,
) -> Result<T, PlatformError> {
    on_kept(
        &CONNECTION,
        connect,
        move |(connection, root): &Connected| {
            let result = work(connection, *root);
            drain(connection);
            result
        },
    )
    .await
}

/// A connection to the default display, with that screen's root window.
///
/// # Errors
///
/// When there is no X server, or it lacks the screen it named.
fn connect() -> Result<Connected, PlatformError> {
    let (connection, screen) = RustConnection::connect(None)
        .map_err(|error| PlatformError::Unavailable(format!("no X server: {error}")))?;
    let root = connection
        .setup()
        .roots
        .get(screen)
        .ok_or_else(|| PlatformError::Failed(format!("the X server has no screen {screen}")))?
        .root;
    Ok((connection, root))
}

/// Discard the events `connection` received unasked: the server sends some,
/// such as `MappingNotify`, to every client, and a kept connection would
/// otherwise queue them for ever.
fn drain(connection: &RustConnection) {
    while let Ok(Some(_)) = connection.poll_for_event() {}
}

/// Run `work` on a blocking thread with the value `slot` keeps, made by
/// `connect` when it holds none, and give up after [`TIMEOUT`].
///
/// Only one such thread runs per slot: while a hung server holds it, later
/// callers time out waiting for the slot instead of filling the blocking pool.
/// A value whose work failed is dropped, so the next call connects afresh.
///
/// # Errors
///
/// What `connect` or `work` reports, `Failed` when the thread panics, or
/// `Timeout`.
async fn on_kept<C: Send + Sync + 'static, T: Send + 'static>(
    slot: &'static Mutex<Option<C>>,
    connect: fn() -> Result<C, PlatformError>,
    work: impl FnOnce(&C) -> Result<T, PlatformError> + Send + 'static,
) -> Result<T, PlatformError> {
    let probe = async {
        let mut kept = slot.lock().await;
        tokio::task::spawn_blocking(move || {
            let value = match kept.take() {
                Some(value) => value,
                None => connect()?,
            };
            let result = work(&value);
            if result.is_ok() {
                *kept = Some(value);
            }
            result
        })
        .await
    };
    match tokio::time::timeout(TIMEOUT, probe).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(PlatformError::Failed(format!(
            "the X11 probe stopped: {error}"
        ))),
        Err(_) => Err(PlatformError::Timeout(TIMEOUT)),
    }
}

fn pointer(connection: &RustConnection, root: Window) -> Result<Option<Placement>, PlatformError> {
    let reply = connection
        .query_pointer(root)
        .map_err(failed)?
        .reply()
        .map_err(failed)?;
    let monitors = monitors(connection, root)?;
    Ok(parse::placement(
        &monitors,
        i32::from(reply.root_x),
        i32::from(reply.root_y),
    ))
}

fn monitors(connection: &RustConnection, root: Window) -> Result<Vec<Monitor>, PlatformError> {
    let reply = connection
        .randr_get_monitors(root, true)
        .map_err(failed)?
        .reply()
        .map_err(failed)?;
    reply
        .monitors
        .iter()
        .map(|monitor| {
            Ok(Monitor {
                name: atom_name(connection, monitor.name)?,
                x: i32::from(monitor.x),
                y: i32::from(monitor.y),
                width: i32::from(monitor.width),
                height: i32::from(monitor.height),
            })
        })
        .collect()
}

fn active_window(
    connection: &RustConnection,
    root: Window,
) -> Result<Option<FocusedApp>, PlatformError> {
    let active = atom(connection, "_NET_ACTIVE_WINDOW")?;
    let window = property(connection, root, active, AtomEnum::WINDOW.into())?
        .and_then(|reply| reply.value32().and_then(|mut values| values.next()))
        .filter(|window| *window != 0);
    let Some(window) = window else {
        return Ok(None);
    };
    let pid = property(
        connection,
        window,
        atom(connection, "_NET_WM_PID")?,
        AtomEnum::CARDINAL.into(),
    )?
    .and_then(|reply| reply.value32().and_then(|mut values| values.next()))
    .filter(|pid| *pid != 0);
    let desktop_id = text_property(connection, window, "_KDE_NET_WM_DESKTOP_FILE")?
        .or(text_property(connection, window, "_GTK_APPLICATION_ID")?);
    let resource_class = property(
        connection,
        window,
        AtomEnum::WM_CLASS.into(),
        AtomEnum::STRING.into(),
    )?
    .and_then(|reply| parse::wm_class(&reply.value));
    let app = FocusedApp {
        pid,
        desktop_id,
        resource_class,
    };
    Ok((app != FocusedApp::default()).then_some(app))
}

fn text_property(
    connection: &RustConnection,
    window: Window,
    name: &str,
) -> Result<Option<String>, PlatformError> {
    let name = atom(connection, name)?;
    Ok(property(connection, window, name, AtomEnum::ANY.into())?
        .and_then(|reply| parse::text(&reply.value)))
}

fn property(
    connection: &RustConnection,
    window: Window,
    name: Atom,
    kind: Atom,
) -> Result<Option<x11rb::protocol::xproto::GetPropertyReply>, PlatformError> {
    let reply = connection
        .get_property(false, window, name, kind, 0, PROPERTY_LENGTH)
        .map_err(failed)?
        .reply()
        .map_err(failed)?;
    Ok((reply.type_ != u32::from(AtomEnum::NONE)).then_some(reply))
}

fn atom(connection: &RustConnection, name: &str) -> Result<Atom, PlatformError> {
    Ok(connection
        .intern_atom(false, name.as_bytes())
        .map_err(failed)?
        .reply()
        .map_err(failed)?
        .atom)
}

fn atom_name(connection: &RustConnection, atom: Atom) -> Result<String, PlatformError> {
    let reply = connection
        .get_atom_name(atom)
        .map_err(failed)?
        .reply()
        .map_err(failed)?;
    Ok(String::from_utf8_lossy(&reply.name).into_owned())
}

fn failed(error: impl std::fmt::Display) -> PlatformError {
    PlatformError::Failed(format!("X11: {error}"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
    static SLOT: Mutex<Option<()>> = Mutex::const_new(None);

    /// A server that answers long after a probe has stopped waiting.
    ///
    /// # Errors
    ///
    /// Always, once the wait is over.
    fn hang() -> Result<(), PlatformError> {
        ATTEMPTS.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(TIMEOUT * 6);
        Err(PlatformError::Unavailable("no X server".to_owned()))
    }

    #[tokio::test]
    async fn key06_a_hung_server_holds_one_blocking_thread() {
        for _ in 0..3 {
            let probe = on_kept(&SLOT, hang, |()| Ok(())).await;
            assert_eq!(probe, Err(PlatformError::Timeout(TIMEOUT)));
        }
        assert_eq!(ATTEMPTS.load(Ordering::SeqCst), 1);
    }
}
