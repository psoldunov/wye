//! The provider over a worker thread that owns its connection: what the
//! Wayland and X11 clipboards share. Each supplies the [`Connection`] the
//! worker runs.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::{broadcast, mpsc, oneshot};

use super::{
    ClipboardCapabilities, ClipboardProvider, Copied, PlatformError, Replacement, Write, ended,
    single_line_text,
};

/// How long starting the worker may take.
const START_TIMEOUT: Duration = Duration::from_secs(2);
/// Changes the watchers may fall behind by.
const BUFFER: usize = 16;

/// A clipboard connection a worker thread owns.
pub(super) trait Connection: Sized + 'static {
    /// The window system's name, for the log.
    const BACKEND: &'static str;

    /// Connects to the display; called on the worker's runtime.
    ///
    /// # Errors
    ///
    /// `Unavailable` without a display or the protocol, `Failed` when setting
    /// up the connection fails.
    fn connect() -> Result<Self, PlatformError>;

    /// The mechanism name in `Status.capabilities`.
    fn mechanism(&self) -> &'static str;

    /// Serves events and the writes `commands` brings until the connection
    /// ends, publishing what the clipboard holds to `shared`. A write whose
    /// caller already gave up is dropped, so it cannot land over a newer copy.
    ///
    /// # Errors
    ///
    /// `Failed` when the connection goes away.
    async fn run(
        self,
        shared: &Shared,
        commands: mpsc::UnboundedReceiver<Write>,
    ) -> Result<(), PlatformError>;
}

/// What the worker shares with the provider.
#[derive(Debug)]
pub(super) struct Shared {
    current: Mutex<Option<String>>,
    changes: broadcast::Sender<Copied>,
}

impl Shared {
    /// An empty clipboard nobody watches.
    fn new() -> Self {
        Self {
            current: Mutex::new(None),
            changes: broadcast::Sender::new(BUFFER),
        }
    }

    /// Publishes `text`, and announces it to the watchers when it has a
    /// watchable `selection` identity (EXT-12). Nobody watching is fine:
    /// rewrites may be off.
    pub(super) fn set(&self, text: Option<&str>, selection: Option<u64>) {
        let text = text.and_then(single_line_text);
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&text);
        if let (Some(text), Some(selection)) = (text, selection) {
            let _ = self.changes.send(Copied { text, selection });
        }
    }
}

/// A clipboard served by a worker thread.
#[derive(Debug)]
pub struct WorkerClipboard {
    shared: Arc<Shared>,
    commands: mpsc::UnboundedSender<Write>,
    mechanism: &'static str,
}

impl WorkerClipboard {
    /// Starts the worker on a thread named `thread` and waits until its `C`
    /// is connected.
    ///
    /// # Errors
    ///
    /// Whatever [`Connection::connect`] reports, `Timeout` when it takes too
    /// long, `Failed` when the thread cannot run.
    pub(super) async fn start<C: Connection>(thread: &str) -> Result<Self, PlatformError> {
        let shared = Arc::new(Shared::new());
        let (commands, receiver) = mpsc::unbounded_channel();
        let (ready, started) = oneshot::channel();
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name(thread.to_owned())
            .spawn(move || work::<C>(&worker, receiver, ready))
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
impl ClipboardProvider for WorkerClipboard {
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

    /// Writes `text` by `deadline` for the expected `selection`, if given,
    /// checking after the worker drains pending events. Neither protocol has a
    /// conditional set request: a copy that lands between the check and the
    /// set is overwritten.
    ///
    /// # Errors
    ///
    /// Returns an error if the worker stops or the write times out.
    async fn replace(
        &self,
        selection: Option<u64>,
        text: &str,
        deadline: Instant,
    ) -> Result<Replacement, PlatformError> {
        Write::send(&self.commands, text, selection, deadline).await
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

/// The worker thread: a single-threaded runtime around a `C`, which publishes
/// to `shared` and takes `commands`. Tells `ready` the mechanism, or why there
/// is no connection.
fn work<C: Connection>(
    shared: &Shared,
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
        let connection = match C::connect() {
            Ok(connection) => connection,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let mechanism = connection.mechanism();
        let _ = ready.send(Ok(mechanism));
        if let Err(error) = connection.run(shared, commands).await {
            tracing::warn!(%error, mechanism, "the {} clipboard connection ended", C::BACKEND);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EXT-12: publishing Wye's selection updates reads without announcing a copy.
    #[test]
    fn ext12_wyes_selection_is_not_announced() {
        let shared = Shared::new();
        let mut changes = shared.changes.subscribe();
        let text = "https://example.com/";
        shared.set(Some(text), None);
        assert!(changes.try_recv().is_err());
        assert_eq!(shared.current.lock().expect("text").as_deref(), Some(text));
        shared.set(Some(text), Some(1));
        assert_eq!(changes.try_recv().expect("outside copy").text, text);
    }

    /// TRAY-10: a closed worker must never serve cached clipboard text.
    #[tokio::test]
    async fn tray10_an_ended_connection_serves_no_stale_link() {
        let (commands, receiver) = mpsc::unbounded_channel();
        drop(receiver);
        let shared = Shared::new();
        shared.set(Some("https://example.com/"), None);
        let clipboard = WorkerClipboard {
            shared: Arc::new(shared),
            commands,
            mechanism: "test",
        };
        assert!(clipboard.read().await.is_err());
        assert!(clipboard.capabilities().read.is_none());
    }
}
