//! Copy-time rewrites (EXT-02, EXT-03, EXT-05, EXT-12, EXT-13, EXT-15):
//! each clipboard change goes through core `decide`, and the result is
//! written back once. Wye's own writes are remembered so they are not
//! rewritten again.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;
use url::Url;
use wye_core::Config;
use wye_core::clean::TrackingRules;
use wye_core::clipboard::{
    ClipboardOffer, OwnWrites, Rewrite, RewriteOptions, decide, songlink_api_url, songlink_page,
};

use crate::context::{ServiceContext, blocking};
use crate::platform::{ClipboardProvider, HttpClient, HttpMethod, HttpRequest, PlatformError};

/// How long Songlink may take before the clipboard is left alone (EXT-15).
const SONGLINK_TIMEOUT: Duration = Duration::from_secs(5);

/// What the rewrites remember.
#[derive(Debug, Default)]
pub(crate) struct Rewrites {
    own: Mutex<OwnWrites>,
}

impl Rewrites {
    /// Notes that the clipboard changed to `text` and returns the guard over
    /// Wye's own write (EXT-12).
    fn seen(&self, text: &str) -> OwnWrites {
        let mut own = self.own.lock().unwrap_or_else(PoisonError::into_inner);
        *own = own.seen(text);
        own.clone()
    }

    /// Remembers `text`, written while `options` were on, as Wye's own.
    fn remember(&self, text: &str, options: RewriteOptions) {
        let mut own = self.own.lock().unwrap_or_else(PoisonError::into_inner);
        *own = own.remember(text, options);
    }
}

/// Watch the clipboard for as long as the service runs; nothing when the
/// session cannot watch it (capability `clipboardWatch` is then `null`).
pub(crate) async fn watch(ctx: ServiceContext) {
    let Some(mut changes) = ctx.platform().clipboard.watch() else {
        tracing::info!("the clipboard cannot be watched; copy-time rewrites are off");
        return;
    };
    // The probes may have come after the configuration's first load.
    match super::super::config::current(&ctx).await {
        Ok(current) => ctx
            .platform()
            .clipboard
            .set_watching(wanted(&current.config)),
        Err(error) => tracing::warn!(%error, "cannot tell whether a copy-time rewrite is on"),
    }
    let tracking = Arc::new(TrackingRules::shipped());
    loop {
        let text = match changes.recv().await {
            Ok(text) => text,
            Err(RecvError::Lagged(missed)) => {
                tracing::debug!(missed, "missed clipboard changes");
                continue;
            }
            Err(RecvError::Closed) => return,
        };
        if let Err(error) = changed(&ctx, &tracking, text).await {
            tracing::warn!(%error, "cannot rewrite the clipboard");
        }
    }
}

/// Whether `config` switches on a copy-time rewrite, so clipboard changes
/// are wanted at all (EXT-12).
pub(crate) fn wanted(config: &Config) -> bool {
    RewriteOptions::from_extras(&config.extras).any()
}

/// One clipboard change to `text`: decides with `tracking` and, when
/// something changes, writes once to `ctx`'s clipboard.
///
/// # Remarks
///
/// Providers announce plain text only: never formatted copies, never a marked
/// secret (EXT-12).
///
/// # Errors
///
/// When the configuration cannot be read, or the clipboard cannot be read or
/// written.
async fn changed(
    ctx: &ServiceContext,
    tracking: &TrackingRules,
    text: String,
) -> super::Result<()> {
    let config = super::super::config::current(ctx).await?;
    let options = RewriteOptions::from_extras(&config.config.extras);
    if !options.any() {
        return Ok(());
    }
    let rewrites = &ctx.clipboard().rewrites;
    let own = rewrites.seen(&text);
    let offer = ClipboardOffer {
        text: Some(text.clone()),
        rich: false,
        password_manager_hint: None,
    };
    let replacement = match decide(&offer, &own, options, tracking) {
        Rewrite::Unchanged => return Ok(()),
        Rewrite::Write(text) => Some(text),
        Rewrite::Songlink { query, fallback } => {
            let http = ctx.platform().http.clone();
            blocking(move || songlink(http.as_ref(), &query))
                .await?
                .or(fallback)
        }
    };
    let Some(replacement) = replacement else {
        return Ok(());
    };
    replace(
        ctx.platform().clipboard.as_ref(),
        rewrites,
        &text,
        &replacement,
        options,
    )
    .await
    .map_err(Into::into)
}

/// Write `replacement` over `copied`, but only while `clipboard` still holds
/// `copied` as something a rewrite may replace (EXT-12): a Songlink lookup
/// takes seconds, and what the user copied meanwhile must survive. Where
/// `clipboard` may report the write back, remember it in `rewrites` as Wye's
/// own, written while `options` were on.
///
/// # Errors
///
/// When the clipboard cannot be read or written.
async fn replace(
    clipboard: &dyn ClipboardProvider,
    rewrites: &Rewrites,
    copied: &str,
    replacement: &str,
    options: RewriteOptions,
) -> Result<(), PlatformError> {
    // shortcut: a copy landing between this read and the write is still overwritten; give providers a compare-and-set write if that shows up
    if clipboard.read_replaceable().await?.as_deref() != Some(copied) {
        tracing::debug!("the clipboard changed meanwhile; not rewriting it");
        return Ok(());
    }
    if !clipboard.watch_skips_own_writes() {
        rewrites.remember(replacement, options);
    }
    clipboard.write(replacement).await
}

/// EXT-15: the song.link page for `link`, or `None` on any failure (the
/// clipboard then stays as it is).
pub(crate) fn songlink(http: &dyn HttpClient, link: &Url) -> Option<String> {
    let request = HttpRequest {
        method: HttpMethod::Get,
        url: songlink_api_url(link).to_string(),
        timeout: SONGLINK_TIMEOUT,
        read_body: true,
    };
    let response = http
        .send(&request)
        .inspect_err(|error| tracing::info!(%error, "Songlink did not answer"))
        .ok()?;
    if response.status != 200 {
        tracing::info!(status = response.status, "Songlink refused the link");
        return None;
    }
    songlink_page(response.body.as_deref()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::HttpResponse;
    use crate::platform::fake::{FakeClipboard, FakeHttp};

    const TRACK: &str = "https://open.spotify.com/track/abc";

    #[tokio::test]
    async fn ext12_a_late_rewrite_leaves_a_newer_copy_alone() {
        let clipboard = FakeClipboard::default();
        let rewrites = Rewrites::default();
        let options = RewriteOptions::default();
        clipboard.copy("something newer");
        replace(
            &clipboard,
            &rewrites,
            TRACK,
            "https://song.link/s/abc",
            options,
        )
        .await
        .expect("readable");
        assert!(clipboard.written().is_empty());

        clipboard.copy(TRACK);
        replace(
            &clipboard,
            &rewrites,
            TRACK,
            "https://song.link/s/abc",
            options,
        )
        .await
        .expect("writable");
        assert_eq!(clipboard.written(), ["https://song.link/s/abc"]);
    }

    fn api() -> String {
        songlink_api_url(&Url::parse(TRACK).expect("valid")).to_string()
    }

    #[test]
    fn ext15_the_page_replaces_the_link() {
        let http = FakeHttp::default();
        http.respond(
            &api(),
            HttpResponse {
                status: 200,
                location: None,
                body: Some(r#"{"pageUrl": "https://song.link/s/abc"}"#.to_owned()),
            },
        );
        let page = songlink(&http, &Url::parse(TRACK).expect("valid"));
        assert_eq!(page.as_deref(), Some("https://song.link/s/abc"));
        assert!(http.requests()[0].read_body);
    }

    #[test]
    fn ext15_any_failure_leaves_the_clipboard_alone() {
        let http = FakeHttp::default();
        assert_eq!(songlink(&http, &Url::parse(TRACK).expect("valid")), None);
        http.respond(
            &api(),
            HttpResponse {
                status: 429,
                location: None,
                body: Some(r#"{"pageUrl": "https://song.link/s/abc"}"#.to_owned()),
            },
        );
        assert_eq!(songlink(&http, &Url::parse(TRACK).expect("valid")), None);
    }
}
