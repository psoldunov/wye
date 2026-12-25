//! The clipboard on Wayland through data control (EXT-12, TRAY-10, risk 9):
//! `ext-data-control-v1`, else `zwlr-data-control-v1`.
//!
//! A worker thread owns the connection. It reads every new selection that
//! offers plain text (and no password-manager hint or image), keeps the
//! latest text for [`ClipboardProvider::read`], announces other clients'
//! text on the watch channel, and serves Wye's own writes from a data source
//! it keeps alive until another client takes the clipboard. Reads from the
//! other client's pipe run as tasks, so the worker keeps answering the
//! compositor (and its own source) meanwhile.

mod dispatch;
mod protocol;

use std::collections::HashMap;
use std::fs::File;
use std::io::Write as _;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::fs::FileTypeExt as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, Interest};
use tokio::net::unix::pipe;
use tokio::sync::{broadcast, mpsc, oneshot};
use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, EventQueue, QueueHandle};

use self::protocol::{Device, Manager, Offer, Source};
use super::{
    ClipboardCapabilities, ClipboardProvider, Copied, PlatformError, Replacement, TEXT_MIMES,
    WRITE_TIMEOUT, Write, ended, is_blocked, is_rich,
};

/// How long starting the worker may take.
const START_TIMEOUT: Duration = Duration::from_secs(2);
/// How long another client may take to hand over its text.
const READ_TIMEOUT: Duration = Duration::from_secs(1);
/// How long another client may take to accept Wye's text.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest text read; anything longer is not a link.
const MAX_TEXT: u64 = 64 * 1024;
/// Changes the watchers may fall behind by.
const BUFFER: usize = 16;
/// Marks Wye's own data-control offers so only their watch echoes are skipped (EXT-12).
const OWN_MIME: &str = "application/x-wye-own";
const SEAT_VERSION: u32 = 1;
const MANAGER_VERSION: u32 = 1;

/// What the worker shares with the provider.
#[derive(Debug)]
struct Shared {
    current: Mutex<Option<String>>,
    changes: broadcast::Sender<Copied>,
}

/// The clipboard over data control.
#[derive(Debug)]
pub struct DataControlClipboard {
    shared: Arc<Shared>,
    commands: mpsc::UnboundedSender<Write>,
    mechanism: &'static str,
}

impl DataControlClipboard {
    /// Connect to the Wayland display and start watching.
    ///
    /// # Errors
    ///
    /// `Unavailable` without a display or without a data-control manager.
    pub async fn start() -> Result<Self, PlatformError> {
        let shared = Arc::new(Shared {
            current: Mutex::new(None),
            changes: broadcast::Sender::new(BUFFER),
        });
        let (commands, receiver) = mpsc::unbounded_channel();
        let (ready, started) = oneshot::channel();
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("wye-clipboard".to_owned())
            .spawn(move || work(&worker, receiver, ready))
            .map_err(|error| {
                PlatformError::Failed(format!("cannot start the clipboard: {error}"))
            })?;
        let mechanism = tokio::time::timeout(START_TIMEOUT, started)
            .await
            .map_err(|_| PlatformError::Timeout(START_TIMEOUT))?
            .map_err(|_| PlatformError::Failed("the clipboard worker stopped".to_owned()))??;
        Ok(Self {
            shared,
            commands,
            mechanism,
        })
    }
}

#[async_trait]
impl ClipboardProvider for DataControlClipboard {
    /// The latest single-line text; none while a new selection is being read.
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

    /// Sends the requested `text` to the data-control worker.
    ///
    /// # Errors
    ///
    /// Returns an error if the worker stops or the write times out.
    async fn write(&self, text: &str) -> Result<(), PlatformError> {
        Write::send(&self.commands, text, None, Instant::now() + WRITE_TIMEOUT)
            .await
            .map(|_| ())
    }

    /// Replaces `copied` with `text` by `deadline`, checking after the worker
    /// drains pending events. Data control has no conditional set request: a
    /// newer selection can reach the compositor before it handles Wye's set.
    ///
    /// # Errors
    ///
    /// Returns an error if the worker stops or the write times out.
    async fn replace(
        &self,
        copied: &Copied,
        text: &str,
        deadline: Instant,
    ) -> Result<Replacement, PlatformError> {
        Write::send(&self.commands, text, Some(copied.selection), deadline).await
    }

    /// The announced copies.
    fn watch(&self) -> Option<broadcast::Receiver<Copied>> {
        Some(self.shared.changes.subscribe())
    }

    /// What the provider can do: nothing once the worker's connection ended.
    fn capabilities(&self) -> ClipboardCapabilities {
        if self.commands.is_closed() {
            return ClipboardCapabilities::default();
        }
        ClipboardCapabilities {
            read: Some(self.mechanism),
            watch: Some(self.mechanism),
            write: Some(self.mechanism),
        }
    }
}

/// The worker thread: its own single-threaded runtime around the session.
fn work(
    shared: &Arc<Shared>,
    commands: mpsc::UnboundedReceiver<Write>,
    ready: oneshot::Sender<Result<&'static str, PlatformError>>,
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
        let session = match Session::connect().await {
            Ok(session) => session,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let _ = ready.send(Ok(session.manager.mechanism()));
        if let Err(error) = session.run(shared, commands).await {
            tracing::warn!(%error, "the clipboard connection ended");
        }
    });
}

/// A text read from another client's selection.
struct Read {
    generation: u64,
    text: Option<String>,
}

/// The connection and its objects.
struct Session {
    connection: Connection,
    queue: EventQueue<Clip>,
    handle: QueueHandle<Clip>,
    readable: AsyncFd<OwnedFd>,
    clip: Clip,
    manager: Manager,
    device: Device,
}

impl Session {
    async fn connect() -> Result<Self, PlatformError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| PlatformError::Unavailable(format!("no Wayland display: {error}")))?;
        let fd = connection
            .backend()
            .poll_fd()
            .try_clone_to_owned()
            .map_err(|error| failed(&error))?;
        #[expect(
            deprecated,
            reason = "The cloned OwnedFd stays open and unchanged until AsyncFd drops"
        )]
        let readable =
            AsyncFd::with_interest(fd, Interest::READABLE).map_err(|error| failed(&error))?;
        let queue = connection.new_event_queue();
        let handle = queue.handle();
        let display = connection.display();
        let registry = display.get_registry(&handle, ());
        display.sync(&handle, ());
        let mut session = PartialSession {
            connection,
            queue,
            handle,
            readable,
            clip: Clip::default(),
        };
        session.pump_until(|clip| clip.synced).await?;
        let globals = std::mem::take(&mut session.clip.globals);
        let find = |interface: &str| {
            globals
                .iter()
                .find(|(_, name, _)| name == interface)
                .map(|(id, _, version)| (*id, *version))
        };
        let handle = &session.handle;
        let (seat_name, seat_version) =
            find("wl_seat").ok_or_else(|| PlatformError::Unavailable("no seat".to_owned()))?;
        let seat: WlSeat = registry.bind(seat_name, seat_version.min(SEAT_VERSION), handle, ());
        let manager = if let Some((name, version)) = find(protocol::EXT_MANAGER) {
            Manager::Ext(registry.bind(name, version.min(MANAGER_VERSION), handle, ()))
        } else if let Some((name, version)) = find(protocol::WLR_MANAGER) {
            Manager::Wlr(registry.bind(name, version.min(MANAGER_VERSION), handle, ()))
        } else {
            return Err(PlatformError::Unavailable(
                "the compositor offers no data-control protocol".to_owned(),
            ));
        };
        let device = manager.device(&seat, handle);
        Ok(Self {
            connection: session.connection,
            queue: session.queue,
            handle: session.handle,
            readable: session.readable,
            clip: session.clip,
            manager,
            device,
        })
    }

    /// Serve events, transfers and commands until the connection ends. A
    /// write whose caller already gave up is dropped, so it cannot land over a
    /// newer copy.
    ///
    /// `shared` receives what the clipboard holds; `commands` brings Wye's
    /// writes.
    ///
    /// # Errors
    ///
    /// `Failed` when the connection or the data device goes away.
    async fn run(
        mut self,
        shared: &Arc<Shared>,
        mut commands: mpsc::UnboundedReceiver<Write>,
    ) -> Result<(), PlatformError> {
        let (read_done, mut done_reads) = mpsc::unbounded_channel::<Read>();
        loop {
            self.queue
                .dispatch_pending(&mut self.clip)
                .map_err(|error| failed(&error))?;
            if self.clip.finished {
                return Err(PlatformError::Failed(
                    "the data device went away".to_owned(),
                ));
            }
            self.start_transfers(&read_done);
            publish(shared, self.clip.updates.drain(..));
            self.connection.flush().map_err(|error| failed(&error))?;
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            tokio::select! {
                ready = self.readable.readable() => {
                    let mut ready = ready.map_err(|error| failed(&error))?;
                    match guard.read() {
                        Ok(_) => {}
                        Err(WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            ready.clear_ready();
                        }
                        Err(error) => return Err(failed(&error)),
                    }
                }
                command = commands.recv() => {
                    let Some(command) = command else { return Ok(()) };
                    match guard.read() {
                        Ok(_) => {}
                        Err(WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(error) => return Err(failed(&error)),
                    }
                    self.queue.dispatch_pending(&mut self.clip).map_err(|error| failed(&error))?;
                    if self.clip.finished {
                        return Err(PlatformError::Failed("the data device went away".to_owned()));
                    }
                    command.apply(self.clip.generation, |text| {
                        self.clip.write(&self.manager, &self.device, &self.handle, text);
                        self.connection.flush().map_err(|error| failed(&error))
                    });
                }
                read = done_reads.recv() => {
                    drop(guard);
                    if let Some(read) = read.filter(|read| read.generation == self.clip.generation) {
                        let announce = self.clip.announce;
                        self.clip.updates.push(Update {
                            generation: read.generation,
                            text: read.text,
                            announce,
                        });
                    }
                }
            }
        }
    }

    /// Run the pipe transfers the events asked for as tasks, so a slow client
    /// never holds up the worker. Finished reads go to `reads_to`.
    fn start_transfers(&mut self, reads_to: &mpsc::UnboundedSender<Read>) {
        for (fd, text) in self.clip.sends.drain(..) {
            tokio::spawn(async move {
                if let Err(error) = send_text(fd, text).await {
                    tracing::debug!(%error, "a clipboard reader did not take the text");
                }
            });
        }
        for (generation, fd) in self.clip.reads.drain(..) {
            let reads_to = reads_to.clone();
            tokio::spawn(async move {
                let text = read_pipe(fd).await;
                let _ = reads_to.send(Read { generation, text });
            });
        }
    }
}

/// The connection before the manager and device exist.
struct PartialSession {
    connection: Connection,
    queue: EventQueue<Clip>,
    handle: QueueHandle<Clip>,
    readable: AsyncFd<OwnedFd>,
    clip: Clip,
}

impl PartialSession {
    async fn pump_until(&mut self, done: impl Fn(&Clip) -> bool) -> Result<(), PlatformError> {
        loop {
            self.queue
                .dispatch_pending(&mut self.clip)
                .map_err(|error| failed(&error))?;
            if done(&self.clip) {
                return Ok(());
            }
            self.connection.flush().map_err(|error| failed(&error))?;
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            let mut ready = self
                .readable
                .readable()
                .await
                .map_err(|error| failed(&error))?;
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    ready.clear_ready();
                }
                Err(error) => return Err(failed(&error)),
            }
        }
    }
}

/// Publish what the clipboard now holds from `updates` to `shared`, and send
/// the watchers what is to be announced. Nobody watching is fine: rewrites may
/// be off.
fn publish(shared: &Shared, updates: impl Iterator<Item = Update>) {
    for update in updates {
        let text = update.text.as_deref().and_then(super::single_line_text);
        shared
            .current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&text);
        if update.announce
            && let Some(text) = text
        {
            let _ = shared.changes.send(Copied {
                text,
                selection: update.generation,
                may_echo: false,
            });
        }
    }
}

/// Read another client's text from `fd` within [`READ_TIMEOUT`]; none when
/// it is longer than [`MAX_TEXT`], since a cut-off link is another link.
async fn read_pipe(fd: OwnedFd) -> Option<String> {
    let reading = async {
        let pipe = pipe::Receiver::from_owned_fd(fd).ok()?;
        let mut bytes = Vec::new();
        pipe.take(MAX_TEXT + 1).read_to_end(&mut bytes).await.ok()?;
        u64::try_from(bytes.len())
            .ok()
            .filter(|length| *length <= MAX_TEXT)?;
        String::from_utf8(bytes).ok()
    };
    tokio::time::timeout(READ_TIMEOUT, reading)
        .await
        .ok()
        .flatten()
}

/// Write Wye's `text` to the `fd` a client handed over, within
/// [`SEND_TIMEOUT`].
///
/// # Errors
///
/// When the client goes away or does not take the text in time.
async fn send_text(fd: OwnedFd, text: String) -> std::io::Result<()> {
    tokio::time::timeout(SEND_TIMEOUT, write_to(File::from(fd), text)).await?
}

/// Write `text` to `file` without blocking the caller's thread: a pipe is
/// written as it drains, anything else on a blocking thread.
///
/// # Errors
///
/// When the write fails.
async fn write_to(file: File, text: String) -> std::io::Result<()> {
    if file.metadata()?.file_type().is_fifo() {
        let mut pipe = pipe::Sender::from_file(file)?;
        return pipe.write_all(text.as_bytes()).await;
    }
    tokio::task::spawn_blocking(move || (&file).write_all(text.as_bytes())).await?
}

/// A change of what the clipboard holds.
#[derive(Debug)]
struct Update {
    /// The selection this is about.
    generation: u64,
    text: Option<String>,
    /// Tell the watchers: another client put it there as plain text (Wye's
    /// own writes and formatted copies are not announced, EXT-12).
    announce: bool,
}

/// What the event handlers collect.
#[derive(Debug, Default)]
pub struct Clip {
    globals: Vec<(u32, String, u32)>,
    synced: bool,
    finished: bool,
    /// MIME types each live offer announced.
    mimes: HashMap<ObjectId, Vec<String>>,
    selection: Option<Offer>,
    /// Bumps with every selection; a read for an older one is dropped.
    generation: u64,
    /// Whether the selection being read may be announced (EXT-12).
    announce: bool,
    /// Wye's data source and its text.
    source: Option<(Source, String)>,
    /// Pipes to read, with the selection they belong to.
    reads: Vec<(u64, OwnedFd)>,
    /// Pipes asking for Wye's text, with that text.
    sends: Vec<(OwnedFd, String)>,
    updates: Vec<Update>,
}

impl Clip {
    fn data_offer(&mut self, offer: &Offer) {
        self.mimes.insert(offer.key(), Vec::new());
    }

    fn mime(&mut self, offer: &Offer, mime: String) {
        self.mimes.entry(offer.key()).or_default().push(mime);
    }

    fn forget(&mut self, offer: &Offer) {
        self.mimes.remove(&offer.key());
        offer.destroy();
    }

    /// Reads the new `offer` unless its formats block reads (EXT-12).
    /// The previous selection stops being readable while the offer loads.
    fn selection(&mut self, offer: Option<Offer>) {
        self.generation += 1;
        if let Some(old) = self.selection.take() {
            self.forget(&old);
        }
        self.selection.clone_from(&offer);
        let Some(offer) = offer else {
            self.updates.push(Update {
                generation: self.generation,
                text: None,
                announce: true,
            });
            return;
        };
        let mimes = self.mimes.get(&offer.key()).cloned().unwrap_or_default();
        self.updates.push(Update {
            generation: self.generation,
            text: None,
            announce: false,
        });
        let Some(mime) = TEXT_MIMES
            .iter()
            .find(|wanted| mimes.iter().any(|mime| mime == *wanted))
            .filter(|_| !is_blocked(&mimes))
        else {
            return;
        };
        self.announce = should_announce(&mimes);
        match std::io::pipe() {
            Ok((reader, writer)) => {
                offer.receive((*mime).to_owned(), writer.as_fd());
                drop(writer);
                self.reads.push((self.generation, OwnedFd::from(reader)));
            }
            Err(error) => tracing::warn!(%error, "cannot read the clipboard"),
        }
    }

    /// Put `text` on the clipboard: a new data source from `manager`, created
    /// on `handle`, becomes the selection of `device`.
    fn write(
        &mut self,
        manager: &Manager,
        device: &Device,
        handle: &QueueHandle<Self>,
        text: String,
    ) {
        let source = manager.source(handle);
        for mime in TEXT_MIMES {
            source.offer(mime);
        }
        source.offer(OWN_MIME);
        device.set_selection(&source);
        self.generation += 1;
        self.updates.push(Update {
            generation: self.generation,
            text: Some(text.clone()),
            announce: false,
        });
        if let Some((old, _)) = self.source.replace((source, text)) {
            old.destroy();
        }
    }

    /// A client asks, through `fd`, for the text of `source`: queue the
    /// transfer when that is still Wye's source.
    fn send(&mut self, source: &Source, fd: OwnedFd) {
        if let Some((_, text)) = self.source.as_ref().filter(|(ours, _)| ours == source) {
            self.sends.push((fd, text.clone()));
        }
    }

    fn cancelled(&mut self, source: &Source) {
        if self.source.as_ref().is_some_and(|(ours, _)| ours == source) {
            self.source = None;
        }
        source.destroy();
    }
}

/// Whether a readable offer with these `mimes` may trigger rewrites (EXT-12).
fn should_announce(mimes: &[String]) -> bool {
    !mimes.iter().any(|mime| mime == OWN_MIME) && !is_rich(mimes)
}

fn failed(error: &dyn std::fmt::Display) -> PlatformError {
    PlatformError::Failed(format!("Wayland clipboard: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext12_only_the_marked_plain_text_offer_is_an_echo() {
        let external = ["text/plain".to_owned()];
        let own = ["text/plain".to_owned(), OWN_MIME.to_owned()];
        let rich = ["text/plain".to_owned(), "text/html".to_owned()];
        assert!(should_announce(&external));
        assert!(!should_announce(&own));
        assert!(!should_announce(&rich));
    }

    #[tokio::test]
    async fn in02_text_past_the_cap_is_not_taken_for_a_link() {
        let cap = usize::try_from(MAX_TEXT).expect("fits");
        for (length, taken) in [(cap, true), (cap + 1, false)] {
            let (reader, mut writer) = std::io::pipe().expect("a pipe");
            let writing = std::thread::spawn(move || writer.write_all(&vec![b'a'; length]));
            assert_eq!(read_pipe(reader.into()).await.is_some(), taken);
            let _ = writing.join().expect("the writer ended");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ext12_a_reader_that_never_reads_is_given_up_on() {
        let (_reader, writer) = std::io::pipe().expect("a pipe");
        let error = send_text(writer.into(), "x".repeat(1 << 22))
            .await
            .expect_err("nobody reads");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    /// TRAY-10: a closed worker must never serve cached clipboard text.
    #[tokio::test]
    async fn tray10_an_ended_connection_serves_no_stale_link() {
        let (commands, receiver) = mpsc::unbounded_channel();
        drop(receiver);
        let clipboard = DataControlClipboard {
            shared: Arc::new(Shared {
                current: Mutex::new(Some("https://example.com/".to_owned())),
                changes: broadcast::Sender::new(BUFFER),
            }),
            commands,
            mechanism: protocol::EXT_MECHANISM,
        };
        assert!(clipboard.read().await.is_err());
        assert!(clipboard.capabilities().read.is_none());
    }
}
