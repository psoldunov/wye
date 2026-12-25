//! Plasma's clipboard manager, Klipper, over D-Bus (risk 9): the fallback
//! when the session offers no data control. Its history can omit the active
//! selection, including copies marked secret, so only explicit reads and
//! writes use this API (EXT-12).

use std::time::Instant;

use async_trait::async_trait;
use tokio::sync::broadcast;

use super::{
    ClipboardCapabilities, ClipboardProvider, Copied, PlatformError, Replacement, WRITE_TIMEOUT,
    single_line_text,
};

/// Mechanism name in `Status.capabilities`.
pub const MECHANISM: &str = "klipper";

/// Klipper's D-Bus interface.
#[zbus::proxy(
    interface = "org.kde.klipper.klipper",
    default_service = "org.kde.klipper",
    default_path = "/klipper"
)]
trait Klipper {
    /// The top of the clipboard history.
    #[zbus(name = "getClipboardContents")]
    fn get_clipboard_contents(&self) -> zbus::Result<String>;

    /// Replace the clipboard text.
    #[zbus(name = "setClipboardContents")]
    fn set_clipboard_contents(&self, contents: &str) -> zbus::Result<()>;
}

/// The clipboard through Klipper.
#[derive(Debug)]
pub struct KlipperClipboard {
    proxy: KlipperProxy<'static>,
}

impl KlipperClipboard {
    /// Talk to Klipper on `session`; fails when it does not answer.
    ///
    /// # Errors
    ///
    /// `Unavailable` when Klipper is not running.
    pub async fn start(session: &zbus::Connection) -> Result<Self, PlatformError> {
        let proxy = KlipperProxy::new(session)
            .await
            .map_err(|error| PlatformError::Unavailable(format!("no Klipper: {error}")))?;
        proxy
            .get_clipboard_contents()
            .await
            .map_err(|error| PlatformError::Unavailable(format!("no Klipper: {error}")))?;
        Ok(Self { proxy })
    }
}

#[async_trait]
impl ClipboardProvider for KlipperClipboard {
    /// Returns one line from Klipper's history, if available.
    ///
    /// # Errors
    ///
    /// Returns `Failed` when Klipper cannot be read.
    async fn read(&self) -> Result<Option<String>, PlatformError> {
        let text = self
            .proxy
            .get_clipboard_contents()
            .await
            .map_err(|error| PlatformError::Failed(format!("Klipper: {error}")))?;
        Ok(single_line_text(&text))
    }

    /// Writes explicitly requested `text` by `deadline`. Klipper history
    /// cannot identify a live `selection` for conditional writes.
    ///
    /// # Errors
    ///
    /// Returns `Failed` when Klipper rejects the write.
    async fn replace(
        &self,
        selection: Option<u64>,
        text: &str,
        deadline: Instant,
    ) -> Result<Replacement, PlatformError> {
        if selection.is_some() {
            return Ok(Replacement::NotReplaceable);
        }
        if Instant::now() >= deadline {
            return Err(PlatformError::Timeout(WRITE_TIMEOUT));
        }
        tokio::time::timeout_at(deadline.into(), self.proxy.set_clipboard_contents(text))
            .await
            .map_err(|_| PlatformError::Timeout(WRITE_TIMEOUT))?
            .map_err(|error| PlatformError::Failed(format!("Klipper: {error}")))?;
        Ok(Replacement::Replaced)
    }

    /// Returns no watcher: history can hide the active selection, and Klipper
    /// provides no identity or safe conditional write (EXT-12).
    fn watch(&self) -> Option<broadcast::Receiver<Copied>> {
        None
    }

    /// Reports manual read and write support.
    fn capabilities(&self) -> ClipboardCapabilities {
        ClipboardCapabilities {
            read: Some(MECHANISM),
            watch: None,
            write: Some(MECHANISM),
        }
    }
}
