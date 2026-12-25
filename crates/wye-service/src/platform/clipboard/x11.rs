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

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc;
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

use super::worker::{self, Shared, WorkerClipboard};
use super::{PASSWORD_HINT, PlatformError, Write, is_blocked, is_rich};

/// Mechanism name in `Status.capabilities`.
pub const MECHANISM: &str = "x11-xfixes";
/// Longest text read, in 32-bit units for `GetProperty`.
const MAX_TEXT_UNITS: u32 = 16 * 1024;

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

/// Connect to the X display and start watching.
///
/// # Errors
///
/// `Unavailable` without a display or XFIXES.
pub async fn start() -> Result<WorkerClipboard, PlatformError> {
    WorkerClipboard::start::<Session>("wye-x11-clipboard").await
}

/// Wye's hold on the clipboard, as far as the X server's events tell.
#[derive(Debug, Default)]
struct Hold {
    /// Wye's text while it owns the clipboard.
    text: Option<String>,
    /// How many times Wye took the clipboard without having seen the server's
    /// notice yet. Events that arrive before that notice are older than Wye's
    /// ownership and say nothing about it.
    unconfirmed: usize,
}

impl Hold {
    /// Wye asked for the clipboard, to serve `text`.
    fn take(&mut self, text: String) {
        self.text = Some(text);
        self.unconfirmed += 1;
    }

    /// Takes the server's notice of a new owner, `ours` when it is Wye.
    /// Returns whether another client owns the clipboard now.
    fn changed(&mut self, ours: bool) -> bool {
        if ours {
            self.unconfirmed = self.unconfirmed.saturating_sub(1);
            return false;
        }
        self.cleared();
        self.unconfirmed == 0
    }

    /// Takes the server's word that Wye lost the clipboard.
    fn cleared(&mut self) {
        if self.unconfirmed == 0 {
            self.text = None;
        }
    }
}

struct Session {
    connection: RustConnection,
    readable: AsyncFd<OwnedFd>,
    window: Window,
    atoms: Atoms,
    /// Advances with each ownership change, including Wye taking ownership.
    selection: u64,
    hold: Hold,
    /// The time of the open question to the clipboard's owner; an answer
    /// carrying another time is about a selection that is gone.
    asked: Option<Timestamp>,
    /// Whether the targets last answered offer formatting (EXT-12).
    rich: bool,
}

impl worker::Connection for Session {
    const BACKEND: &'static str = "X11";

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
            selection: 0,
            hold: Hold::default(),
            asked: Some(CURRENT_TIME),
            rich: false,
        })
    }

    /// Always XFIXES.
    fn mechanism(&self) -> &'static str {
        MECHANISM
    }

    /// Serve X events and the writes `commands` brings until the connection
    /// ends, publishing what the clipboard holds to `shared`.
    ///
    /// # Errors
    ///
    /// `Failed` when the connection fails.
    async fn run(
        mut self,
        shared: &Shared,
        mut commands: mpsc::UnboundedReceiver<Write>,
    ) -> Result<(), PlatformError> {
        loop {
            self.drain_events(shared)?;
            self.connection.flush().map_err(x11)?;
            tokio::select! {
                ready = self.readable.readable() => {
                    ready.map_err(|error| PlatformError::Failed(error.to_string()))?.clear_ready();
                }
                command = commands.recv() => {
                    let Some(command) = command else { return Ok(()) };
                    self.write(shared, command)?;
                }
            }
        }
    }
}

impl Session {
    /// Applies `command`, using `XFixes` ownership changes to update `shared`.
    ///
    /// # Errors
    ///
    /// When the connection fails.
    fn write(&mut self, shared: &Shared, command: Write) -> Result<(), PlatformError> {
        if command.done.is_closed() {
            return Ok(());
        }
        if command.selection.is_some() {
            self.connection.sync().map_err(x11)?;
            self.drain_events(shared)?;
        }
        command.apply(self.selection, |text| self.take_ownership(shared, text));
        Ok(())
    }

    /// Handles the pending X events and updates `shared`.
    ///
    /// # Errors
    ///
    /// When the connection fails.
    fn drain_events(&mut self, shared: &Shared) -> Result<(), PlatformError> {
        while let Some(event) = self.connection.poll_for_event().map_err(x11)? {
            self.handle(shared, &event)?;
        }
        Ok(())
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
                if self.hold.changed(notify.owner == self.window) {
                    self.selection += 1;
                    shared.set(None, None);
                    self.asked = Some(notify.selection_timestamp);
                    self.request(self.atoms.targets, notify.selection_timestamp)?;
                }
            }
            Event::SelectionNotify(notify) if notify.requestor == self.window => {
                self.answer(shared, notify)?;
            }
            Event::SelectionRequest(request) => self.serve(request)?,
            Event::SelectionClear(clear) if clear.selection == self.atoms.clipboard => {
                self.hold.cleared();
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
            shared.set(None, None);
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
                shared.set(None, None);
            } else {
                self.request(self.atoms.utf8, notify.time)?;
            }
        } else if notify.target == self.atoms.utf8 && reply.bytes_after == 0 {
            let text = String::from_utf8(reply.value).ok();
            shared.set(text.as_deref(), (!self.rich).then_some(self.selection));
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
        self.connection.flush().map_err(x11)?;
        self.asked = None;
        self.selection += 1;
        shared.set(Some(&text), None);
        self.hold.take(text);
        Ok(())
    }

    /// Answers another client's `request` for Wye's text or its formats, with
    /// a refusal when Wye owns no text or does not offer that format.
    ///
    /// # Errors
    ///
    /// `Failed` when the answer cannot be written or sent.
    fn serve(&self, request: &SelectionRequestEvent) -> Result<(), PlatformError> {
        let property = match (&self.hold.text, request.target) {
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

    /// EXT-12: notices of a copy older than Wye's write leave Wye's text in place.
    #[test]
    fn ext12_a_copy_older_than_wyes_write_does_not_clear_it() {
        let mut hold = Hold::default();
        hold.take("https://example.com/".to_owned());
        hold.cleared();
        assert!(!hold.changed(false), "the older copy is over");
        assert_eq!(hold.text.as_deref(), Some("https://example.com/"));

        assert!(!hold.changed(true), "Wye's own notice");
        assert!(hold.changed(false), "a newer copy");
        assert_eq!(hold.text, None);
    }
}
