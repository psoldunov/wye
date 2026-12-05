//! The clipboard on X11 (EXT-12, TRAY-10): XFIXES tells when the
//! `CLIPBOARD` selection changes owner; Wye then asks the owner for its
//! targets and, when they are plain text without a password-manager hint or
//! an image, for the text; text offered with formatting is read but not
//! announced to watchers (EXT-12). Writing makes Wye the owner and answers
//! `SelectionRequest`s until another client takes the clipboard.
//!
//! A worker thread owns the connection; x11rb's connection is blocking, and
//! the worker waits on its socket and on write commands together.

use std::os::fd::{AsFd as _, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::{broadcast, mpsc, oneshot};
use x11rb::CURRENT_TIME;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Timestamp, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{
    ClipboardCapabilities, ClipboardProvider, Copied, PASSWORD_HINT, PlatformError, ended,
    is_blocked, is_rich, single_line_text,
};

/// Mechanism name in `Status.capabilities`.
pub const MECHANISM: &str = "x11-xfixes";
/// How long starting the worker may take.
const START_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a write may take to be set up.
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// Longest text read, in 32-bit units for `GetProperty`.
const MAX_TEXT_UNITS: u32 = 16 * 1024;
const BUFFER: usize = 16;

/// Atoms the worker uses.
#[derive(Debug, Clone, Copy)]
struct Atoms {
    clipboard: Atom,
    targets: Atom,
    utf8: Atom,
    text: Atom,
    property: Atom,
    password_hint: Atom,
}

/// What the worker shares with the provider.
#[derive(Debug)]
struct Shared {
    current: Mutex<Option<String>>,
    /// Counts the selection's owners, Wye included.
    selection: AtomicU64,
    changes: broadcast::Sender<Copied>,
}

/// The clipboard over X11.
#[derive(Debug)]
pub struct XfixesClipboard {
    shared: Arc<Shared>,
    commands: mpsc::UnboundedSender<(String, oneshot::Sender<()>)>,
}

impl XfixesClipboard {
    /// Connect to the X display and start watching.
    ///
    /// # Errors
    ///
    /// `Unavailable` without a display or XFIXES.
    pub async fn start() -> Result<Self, PlatformError> {
        let shared = Arc::new(Shared {
            current: Mutex::new(None),
            selection: AtomicU64::new(0),
            changes: broadcast::Sender::new(BUFFER),
        });
        let (commands, receiver) = mpsc::unbounded_channel();
        let (ready, started) = oneshot::channel();
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("wye-x11-clipboard".to_owned())
            .spawn(move || work(&worker, receiver, ready))
            .map_err(|error| {
                PlatformError::Failed(format!("cannot start the clipboard: {error}"))
            })?;
        tokio::time::timeout(START_TIMEOUT, started)
            .await
            .map_err(|_| PlatformError::Timeout(START_TIMEOUT))?
            .map_err(|_| PlatformError::Failed("the clipboard worker stopped".to_owned()))??;
        Ok(Self { shared, commands })
    }
}

#[async_trait]
impl ClipboardProvider for XfixesClipboard {
    /// The latest single-line text; none while a new owner has not answered.
    ///
    /// # Errors
    ///
    /// `Unavailable` once the worker's connection has ended.
    async fn read(&self) -> Result<Option<String>, PlatformError> {
        if self.commands.is_closed() {
            return Err(ended());
        }
        Ok(self
            .shared
            .current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    async fn write(&self, text: &str) -> Result<(), PlatformError> {
        let (done, written) = oneshot::channel();
        self.commands
            .send((text.to_owned(), done))
            .map_err(|_| PlatformError::Failed("the clipboard worker stopped".to_owned()))?;
        tokio::time::timeout(WRITE_TIMEOUT, written)
            .await
            .map_err(|_| PlatformError::Timeout(WRITE_TIMEOUT))?
            .map_err(|_| PlatformError::Failed("the clipboard worker stopped".to_owned()))
    }

    /// The announced copies.
    fn watch(&self) -> Option<broadcast::Receiver<Copied>> {
        Some(self.shared.changes.subscribe())
    }

    /// The identity of the selection held now.
    fn selection(&self) -> u64 {
        self.shared.selection.load(Ordering::SeqCst)
    }

    /// Taking ownership announces nothing, and neither does the XFIXES event
    /// for Wye's own window.
    fn watch_skips_own_writes(&self) -> bool {
        true
    }

    /// What the provider can do: nothing once the worker's connection ended.
    fn capabilities(&self) -> ClipboardCapabilities {
        if self.commands.is_closed() {
            return ClipboardCapabilities::default();
        }
        ClipboardCapabilities {
            read: Some(MECHANISM),
            watch: Some(MECHANISM),
            write: Some(MECHANISM),
        }
    }
}

fn work(
    shared: &Arc<Shared>,
    commands: mpsc::UnboundedReceiver<(String, oneshot::Sender<()>)>,
    ready: oneshot::Sender<Result<(), PlatformError>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready.send(Err(PlatformError::Failed(error.to_string())));
            return;
        }
    };
    runtime.block_on(async move {
        let session = match Session::connect() {
            Ok(session) => session,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let _ = ready.send(Ok(()));
        if let Err(error) = session.run(shared, commands).await {
            tracing::warn!(%error, "the X11 clipboard connection ended");
        }
    });
}

struct Session {
    connection: RustConnection,
    readable: AsyncFd<OwnedFd>,
    window: Window,
    atoms: Atoms,
    /// Wye's text while it owns the clipboard.
    owned: Option<String>,
    /// The time of the open question to the clipboard's owner; an answer
    /// carrying another time is about a selection that is gone.
    asked: Option<Timestamp>,
    /// Whether the targets last answered offer formatting (EXT-12).
    rich: bool,
}

impl Session {
    /// Connect to the display, watch the `CLIPBOARD` selection's owner, and
    /// ask about what it holds now, as if it had just been copied.
    ///
    /// # Errors
    ///
    /// `Unavailable` without a display or XFIXES, `Failed` when setting up
    /// the connection fails.
    fn connect() -> Result<Self, PlatformError> {
        let (connection, screen) = RustConnection::connect(None)
            .map_err(|error| PlatformError::Unavailable(format!("no X display: {error}")))?;
        let root = connection
            .setup()
            .roots
            .get(screen)
            .map(|screen| screen.root)
            .ok_or_else(|| PlatformError::Failed("the X server named no screen".to_owned()))?;
        connection
            .xfixes_query_version(5, 0)
            .map_err(x11)?
            .reply()
            .map_err(|error| PlatformError::Unavailable(format!("no XFIXES: {error}")))?;
        let window = connection.generate_id().map_err(x11)?;
        connection
            .create_window(
                0,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                0,
                &CreateWindowAux::new(),
            )
            .map_err(x11)?;
        let atoms = Atoms {
            clipboard: intern(&connection, "CLIPBOARD")?,
            targets: intern(&connection, "TARGETS")?,
            utf8: intern(&connection, "UTF8_STRING")?,
            text: intern(&connection, "TEXT")?,
            property: intern(&connection, "WYE_CLIPBOARD")?,
            password_hint: intern(&connection, PASSWORD_HINT)?,
        };
        connection
            .xfixes_select_selection_input(
                window,
                atoms.clipboard,
                SelectionEventMask::SET_SELECTION_OWNER
                    | SelectionEventMask::SELECTION_WINDOW_DESTROY
                    | SelectionEventMask::SELECTION_CLIENT_CLOSE,
            )
            .map_err(x11)?;
        connection
            .convert_selection(
                window,
                atoms.clipboard,
                atoms.targets,
                atoms.property,
                CURRENT_TIME,
            )
            .map_err(x11)?;
        connection.flush().map_err(x11)?;
        let fd = connection
            .stream()
            .as_fd()
            .try_clone_to_owned()
            .map_err(|error| PlatformError::Failed(error.to_string()))?;
        #[expect(
            deprecated,
            reason = "The cloned OwnedFd stays open and unchanged until AsyncFd drops"
        )]
        let readable = AsyncFd::with_interest(fd, Interest::READABLE)
            .map_err(|error| PlatformError::Failed(error.to_string()))?;
        Ok(Self {
            connection,
            readable,
            window,
            atoms,
            owned: None,
            asked: Some(CURRENT_TIME),
            rich: false,
        })
    }

    /// Serve X events and Wye's writes until the connection ends. A write
    /// whose caller already gave up is dropped, so it cannot land over a newer
    /// copy.
    ///
    /// `shared` receives what the clipboard holds; `commands` brings the
    /// writes.
    ///
    /// # Errors
    ///
    /// `Failed` when the connection fails.
    async fn run(
        mut self,
        shared: &Arc<Shared>,
        mut commands: mpsc::UnboundedReceiver<(String, oneshot::Sender<()>)>,
    ) -> Result<(), PlatformError> {
        loop {
            while let Some(event) = self.connection.poll_for_event().map_err(x11)? {
                self.handle(shared, &event)?;
            }
            self.connection.flush().map_err(x11)?;
            tokio::select! {
                ready = self.readable.readable() => {
                    ready.map_err(|error| PlatformError::Failed(error.to_string()))?.clear_ready();
                }
                command = commands.recv() => {
                    let Some((text, done)) = command else { return Ok(()) };
                    if done.is_closed() {
                        continue;
                    }
                    self.take_ownership(shared, text)?;
                    let _ = done.send(());
                }
            }
        }
    }

    /// Act on one X `event`, publishing to `shared`. A new owner makes the
    /// text held so far unreadable at once.
    ///
    /// # Errors
    ///
    /// `Failed` when the X server cannot be talked to.
    fn handle(&mut self, shared: &Shared, event: &Event) -> Result<(), PlatformError> {
        match event {
            Event::XfixesSelectionNotify(notify) if notify.selection == self.atoms.clipboard => {
                if notify.owner != self.window {
                    self.owned = None;
                    shared.selection.fetch_add(1, Ordering::SeqCst);
                    set(shared, None, false);
                    self.asked = Some(notify.selection_timestamp);
                    self.request(self.atoms.targets, notify.selection_timestamp)?;
                }
            }
            Event::SelectionNotify(notify) if notify.requestor == self.window => {
                self.answer(shared, notify)?;
            }
            Event::SelectionRequest(request) => self.serve(request)?,
            Event::SelectionClear(clear) if clear.selection == self.atoms.clipboard => {
                self.owned = None;
            }
            _ => {}
        }
        Ok(())
    }

    /// Ask the clipboard's owner for `target`, as of `time`.
    ///
    /// # Errors
    ///
    /// `Failed` when the request cannot be sent.
    fn request(&self, target: Atom, time: Timestamp) -> Result<(), PlatformError> {
        self.connection
            .convert_selection(
                self.window,
                self.atoms.clipboard,
                target,
                self.atoms.property,
                time,
            )
            .map_err(x11)?;
        Ok(())
    }

    /// The owner answered a `ConvertSelection` (`notify`): the targets, then
    /// the text, published to `shared`. Late answers are ignored.
    ///
    /// # Errors
    ///
    /// When the X connection fails.
    fn answer(
        &mut self,
        shared: &Shared,
        notify: &SelectionNotifyEvent,
    ) -> Result<(), PlatformError> {
        if self.asked != Some(notify.time) {
            return Ok(());
        }
        if notify.property == u32::from(AtomEnum::NONE) {
            set(shared, None, false);
            return Ok(());
        }
        let reply = self
            .connection
            .get_property(
                true,
                self.window,
                self.atoms.property,
                AtomEnum::ANY,
                0,
                MAX_TEXT_UNITS,
            )
            .map_err(x11)?
            .reply()
            .map_err(x11)?;
        if notify.target == self.atoms.targets {
            let targets: Vec<Atom> = reply.value32().map(Iterator::collect).unwrap_or_default();
            let names = self.names(&targets);
            let blocked = targets.contains(&self.atoms.password_hint) || is_blocked(&names);
            self.rich = is_rich(&names);
            if blocked || !targets.contains(&self.atoms.utf8) {
                set(shared, None, false);
            } else {
                self.request(self.atoms.utf8, notify.time)?;
            }
        } else if notify.target == self.atoms.utf8 && reply.bytes_after == 0 {
            let text = String::from_utf8(reply.value).ok();
            set(shared, text.as_deref(), !self.rich);
        }
        Ok(())
    }

    /// The names of the `targets` atoms; one the server cannot name is left
    /// out.
    fn names(&self, targets: &[Atom]) -> Vec<String> {
        targets
            .iter()
            .filter_map(|atom| self.connection.get_atom_name(*atom).ok()?.reply().ok())
            .map(|reply| String::from_utf8_lossy(&reply.name).into_owned())
            .collect()
    }

    /// Become the clipboard's owner with `text`, and publish it to `shared`.
    /// Any answer still on its way is about the selection this replaces.
    ///
    /// # Errors
    ///
    /// `Failed` when the request cannot be sent.
    fn take_ownership(&mut self, shared: &Shared, text: String) -> Result<(), PlatformError> {
        self.connection
            .set_selection_owner(self.window, self.atoms.clipboard, CURRENT_TIME)
            .map_err(x11)?;
        self.asked = None;
        shared.selection.fetch_add(1, Ordering::SeqCst);
        set(shared, Some(&text), false);
        self.owned = Some(text);
        Ok(())
    }

    /// Another client asked for Wye's text.
    fn serve(&self, request: &SelectionRequestEvent) -> Result<(), PlatformError> {
        let property = match (&self.owned, request.target) {
            (Some(_), target) if target == self.atoms.targets => {
                let offered = [self.atoms.targets, self.atoms.utf8, self.atoms.text];
                self.connection
                    .change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        request.property,
                        AtomEnum::ATOM,
                        &offered,
                    )
                    .map_err(x11)?;
                request.property
            }
            (Some(text), target) if target == self.atoms.utf8 || target == self.atoms.text => {
                self.connection
                    .change_property8(
                        PropMode::REPLACE,
                        request.requestor,
                        request.property,
                        self.atoms.utf8,
                        text.as_bytes(),
                    )
                    .map_err(x11)?;
                request.property
            }
            _ => u32::from(AtomEnum::NONE),
        };
        let reply = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property,
        };
        self.connection
            .send_event(false, request.requestor, EventMask::NO_EVENT, reply)
            .map_err(x11)?;
        Ok(())
    }
}

/// Publish that the clipboard holds `text`, and send it to the watchers when
/// `announce`: another client's plain text (EXT-12).
fn set(shared: &Shared, text: Option<&str>, announce: bool) {
    let text = text.and_then(single_line_text);
    shared
        .current
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone_from(&text);
    if announce && let Some(text) = text {
        let _ = shared.changes.send(Copied {
            text,
            selection: shared.selection.load(Ordering::SeqCst),
        });
    }
}

fn intern(connection: &RustConnection, name: &str) -> Result<Atom, PlatformError> {
    Ok(connection
        .intern_atom(false, name.as_bytes())
        .map_err(x11)?
        .reply()
        .map_err(x11)?
        .atom)
}

fn x11(error: impl std::fmt::Display) -> PlatformError {
    PlatformError::Failed(format!("X11 clipboard: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tray10_an_ended_connection_serves_no_stale_link() {
        let (commands, receiver) = mpsc::unbounded_channel();
        drop(receiver);
        let clipboard = XfixesClipboard {
            shared: Arc::new(Shared {
                current: Mutex::new(Some("https://example.com/".to_owned())),
                selection: std::sync::atomic::AtomicU64::new(0),
                changes: broadcast::Sender::new(BUFFER),
            }),
            commands,
        };
        assert!(clipboard.read().await.is_err());
        assert!(clipboard.capabilities().read.is_none());
    }
}
