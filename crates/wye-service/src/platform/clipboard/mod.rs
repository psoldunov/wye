//! Clipboard access (IN-02 to IN-04, TRAY-10, EXT-12 to EXT-15, risk 9).
//!
//! In order of preference, probed at start ([`detect`]):
//!
//! - `wayland`: `ext-data-control-v1` / `zwlr-data-control-v1`: read, watch
//!   and write.
//! - `x11`: XFIXES selection events: read, watch and write.
//! - `klipper`: Plasma's clipboard manager over D-Bus, when the session
//!   offers neither: manual read and write. Klipper's history can differ
//!   from the selection, so it cannot drive automatic rewrites.
//!
//! Providers announce only eligible single-line plain text. Formatting,
//! marked secrets and images never trigger a rewrite (EXT-12).

pub mod klipper;
pub mod wayland;
pub mod x11;

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::{Mutex, broadcast, mpsc, oneshot};
use wye_core::Config;
use wye_core::clipboard::{OwnWrites, RewriteOptions};

use super::{ClipboardCapabilities, ClipboardProvider, Copied, PlatformError, Replacement};

/// Time allowed to set up a clipboard write (EXT-12).
pub(crate) const WRITE_TIMEOUT: Duration = Duration::from_secs(1);

/// Updates `provider`'s watch demand for the copy-time rewrites in `config` (EXT-12).
pub(crate) fn configure_watch(provider: &dyn ClipboardProvider, config: &Config) {
    provider.set_watching(RewriteOptions::from_extras(&config.extras).any());
}

/// Echo suppression for providers without ownership information (EXT-12).
#[derive(Debug, Default)]
pub(crate) struct State {
    own: Mutex<OwnWrites>,
}

impl State {
    /// Records `copied` and returns the guard to use in the rewrite decision.
    pub(crate) async fn seen(&self, copied: &Copied) -> OwnWrites {
        let mut own = self.own.lock().await;
        *own = if copied.may_echo {
            own.seen(&copied.text)
        } else {
            OwnWrites::new()
        };
        own.clone()
    }

    /// Copies `text` on `provider` under `options` and registers any echo.
    ///
    /// # Errors
    ///
    /// Returns the provider's write error.
    pub(crate) async fn copy(
        &self,
        provider: &dyn ClipboardProvider,
        text: &str,
        options: RewriteOptions,
    ) -> Result<(), PlatformError> {
        let mut own = self.own.lock().await;
        provider.write(text).await?;
        *own = own.remember(text, options);
        Ok(())
    }

    /// Conditionally replaces `copied` with `text` on `provider` and registers
    /// any echo under `options`.
    ///
    /// # Errors
    ///
    /// Returns the provider's replacement error.
    pub(crate) async fn replace(
        &self,
        provider: &dyn ClipboardProvider,
        copied: &Copied,
        text: &str,
        options: RewriteOptions,
    ) -> Result<Replacement, PlatformError> {
        let deadline = Instant::now() + WRITE_TIMEOUT;
        let mut own = self.own.lock().await;
        let result = provider.replace(copied, text, deadline).await?;
        if result == Replacement::Replaced {
            *own = own.remember(text, options);
        }
        Ok(result)
    }
}

/// A worker write, either explicit or conditional on an announced selection.
struct Write {
    text: String,
    selection: Option<u64>,
    deadline: Instant,
    done: oneshot::Sender<Result<Replacement, PlatformError>>,
}

impl Write {
    /// Sends `text` and its optional expected `selection` to `worker` by `deadline`.
    ///
    /// # Errors
    ///
    /// Returns an error if the worker stops, times out or cannot write.
    async fn send(
        worker: &mpsc::UnboundedSender<Self>,
        text: &str,
        selection: Option<u64>,
        deadline: Instant,
    ) -> Result<Replacement, PlatformError> {
        let (done, reply) = oneshot::channel();
        worker
            .send(Self {
                text: text.to_owned(),
                selection,
                deadline,
                done,
            })
            .map_err(|_| ended())?;
        tokio::time::timeout_at(deadline.into(), reply)
            .await
            .map_err(|_| PlatformError::Timeout(WRITE_TIMEOUT))?
            .map_err(|_| ended())?
    }

    /// Applies this request if `current` is the expected copy and the request
    /// is live, invoking `write` with the replacement text.
    fn apply(self, current: u64, write: impl FnOnce(String) -> Result<(), PlatformError>) {
        if self.done.is_closed() {
            return;
        }
        let result = if Instant::now() >= self.deadline {
            Err(PlatformError::Timeout(WRITE_TIMEOUT))
        } else if self.selection.is_some_and(|expected| expected != current) {
            Ok(Replacement::Superseded)
        } else {
            write(self.text).map(|()| Replacement::Replaced)
        };
        let _ = self.done.send(result);
    }
}

/// Plain-text formats, most preferred first.
pub(crate) const TEXT_MIMES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];

/// Password managers mark secrets with this format (EXT-12).
pub(crate) const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

/// Formats that carry text formatting.
const RICH_MIMES: [&str; 4] = ["text/html", "text/rtf", "text/richtext", "application/rtf"];

/// Whether an offer with these `formats` carries formatting a plain-text
/// rewrite would drop: it may be read, but its change is not announced
/// (EXT-12).
pub(crate) fn is_rich<S: AsRef<str>>(formats: &[S]) -> bool {
    formats.iter().any(|format| {
        let format = format.as_ref();
        let essence = format
            .split_once(';')
            .map_or(format, |(essence, _)| essence);
        RICH_MIMES
            .iter()
            .any(|rich| essence.trim().eq_ignore_ascii_case(rich))
    })
}

/// Why a provider whose worker stopped can do nothing more.
pub(crate) fn ended() -> PlatformError {
    PlatformError::Unavailable("the clipboard connection ended".to_owned())
}

/// Whether an offer with these formats must be left alone: a
/// password-manager entry (whatever the hint says, it came from a password
/// manager) or rich content with an image (EXT-12).
pub(crate) fn is_blocked<S: AsRef<str>>(formats: &[S]) -> bool {
    formats.iter().any(|format| {
        let format = format.as_ref();
        format == PASSWORD_HINT || format.starts_with("image/")
    })
}

/// The text when it is one line (the only clipboard content Wye uses).
pub(crate) fn single_line_text(text: &str) -> Option<String> {
    wye_core::clipboard::single_line(text).map(str::to_owned)
}

/// The best clipboard this session offers (risk 9): data control on
/// Wayland, XFIXES on X11, else Klipper on Plasma, else none.
pub async fn detect(session: &zbus::Connection) -> Arc<dyn ClipboardProvider> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        match wayland::DataControlClipboard::start().await {
            Ok(clipboard) => return Arc::new(clipboard),
            Err(error) => tracing::info!(%error, "no Wayland data control"),
        }
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_some() {
        match x11::XfixesClipboard::start().await {
            Ok(clipboard) => return Arc::new(clipboard),
            Err(error) => tracing::info!(%error, "no X11 clipboard"),
        }
    }
    match klipper::KlipperClipboard::start(session).await {
        Ok(clipboard) => return Arc::new(clipboard),
        Err(error) => tracing::info!(%error, "no Klipper"),
    }
    Arc::new(NoClipboard)
}

/// The clipboard is unavailable.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoClipboard;

#[async_trait]
impl ClipboardProvider for NoClipboard {
    async fn read(&self) -> Result<Option<String>, PlatformError> {
        Err(unavailable())
    }

    async fn write(&self, _text: &str) -> Result<(), PlatformError> {
        Err(unavailable())
    }

    /// The announced copies.
    fn watch(&self) -> Option<broadcast::Receiver<Copied>> {
        None
    }

    fn capabilities(&self) -> ClipboardCapabilities {
        ClipboardCapabilities::default()
    }
}

fn unavailable() -> PlatformError {
    PlatformError::Unavailable("this session does not let apps read the clipboard".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::platform::fake::FakeClipboard;

    /// EXT-12: a newer copy always survives, including identical plain or rich text.
    #[tokio::test]
    async fn ext12_only_the_announced_copy_is_replaced() {
        let adapter = FakeClipboard::default();
        let clipboard = State::default();
        let options = RewriteOptions::default();
        let track = "https://open.spotify.com/track/abc";
        let replacement = "https://song.link/s/abc";
        let first = adapter.copy(track);
        let second = adapter.copy(track);
        assert_eq!(
            clipboard
                .replace(&adapter, &first, replacement, options)
                .await
                .expect("checked"),
            Replacement::Superseded
        );
        adapter.copy_formatted(track);
        assert_eq!(
            clipboard
                .replace(&adapter, &second, replacement, options)
                .await
                .expect("checked"),
            Replacement::Superseded
        );
        assert_eq!(adapter.read().await.expect("read").as_deref(), Some(track));
        let current = adapter.copy(track);
        assert!(matches!(
            adapter.replace(&current, replacement, Instant::now()).await,
            Err(PlatformError::Timeout(_))
        ));
        assert_eq!(
            clipboard
                .replace(&adapter, &current, replacement, options)
                .await
                .expect("written"),
            Replacement::Replaced
        );
        assert_eq!(adapter.written(), [replacement]);
    }

    /// EXT-12: Wye's echoes are ignored, and known external copies are eligible.
    #[tokio::test]
    async fn ext12_only_possible_echoes_use_the_own_write_guard() {
        let adapter = FakeClipboard::default();
        let clipboard = State::default();
        let options = RewriteOptions::default();
        let link = "https://open.spotify.com/track/abc";
        let mut changes = adapter.watch().expect("watch");
        clipboard
            .copy(&adapter, link, options)
            .await
            .expect("copied");
        let echo = changes.try_recv().expect("echo");
        assert!(clipboard.seen(&echo).await.is_own(link, options));

        adapter.skip_own_writes();
        let external = adapter.copy(link);
        assert!(!clipboard.seen(&external).await.is_own(link, options));
    }

    #[test]
    fn ext12_formatted_offers_are_told_apart() {
        assert!(is_rich(&["text/plain", "text/html", "text/x-moz-url"]));
        assert!(is_rich(&["UTF8_STRING", "text/HTML;charset=utf-8"]));
        assert!(is_rich(&["application/rtf"]));
        assert!(!is_rich(&["text/plain", "text/x-moz-url"]));
    }

    #[test]
    fn ext12_secrets_and_images_are_left_alone() {
        assert!(is_blocked(&["text/plain", PASSWORD_HINT]));
        assert!(is_blocked(&["image/png", "text/plain"]));
        assert!(!is_blocked(&["text/plain", "text/html", "text/x-moz-url"]));
    }

    #[test]
    fn only_one_line_is_used() {
        assert_eq!(
            single_line_text("  https://example.com/ \n"),
            Some("https://example.com/".to_owned())
        );
        assert_eq!(single_line_text("a\nb"), None);
    }
}
