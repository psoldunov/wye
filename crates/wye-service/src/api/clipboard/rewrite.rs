//! Copy-time rewrites (EXT-02, EXT-03, EXT-05, EXT-12, EXT-13, EXT-15):
//! each clipboard change goes through core `decide`, and the result is
//! written back once. Wye's own writes are remembered so they are not
//! rewritten again.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::sync::broadcast::error::RecvError;
use url::Url;
use wye_core::Config;
use wye_core::clean::TrackingRules;
use wye_core::clipboard::{
    ClipboardOffer, OwnWrites, Rewrite, RewriteOptions, decide, songlink_api_url, songlink_page,
};

use crate::context::{ServiceContext, blocking};
use crate::platform::{
    ClipboardProvider, Copied, HttpClient, HttpMethod, HttpRequest, PlatformError,
};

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
    async fn seen(&self, text: &str) -> OwnWrites {
        let mut own = self.own.lock().await;
        *own = own.seen(text);
        own.clone()
    }

    /// Writes `text` to `clipboard` and records a successful write under
    /// `options` before an echo can be handled (EXT-12).
    ///
    /// # Errors
    ///
    /// Returns the provider's write error.
    pub(super) async fn write(
        &self,
        clipboard: &dyn ClipboardProvider,
        text: &str,
        options: RewriteOptions,
    ) -> Result<(), PlatformError> {
        if clipboard.watch_skips_own_writes() {
            return clipboard.rewrite(text).await;
        }
        let mut own = self.own.lock().await;
        clipboard.rewrite(text).await?;
        *own = own.remember(text, options);
        Ok(())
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
        let copied = match changes.recv().await {
            Ok(copied) => copied,
            Err(RecvError::Lagged(missed)) => {
                tracing::debug!(missed, "missed clipboard changes");
                continue;
            }
            Err(RecvError::Closed) => return,
        };
        if let Err(error) = changed(&ctx, &tracking, copied).await {
            tracing::warn!(%error, "cannot rewrite the clipboard");
        }
    }
}

/// Whether `config` switches on a copy-time rewrite, so clipboard changes
/// are wanted at all (EXT-12).
pub(crate) fn wanted(config: &Config) -> bool {
    RewriteOptions::from_extras(&config.extras).any()
}

/// One clipboard change, `copied`: decides with `tracking` and, when
/// something changes, writes once to `ctx`'s clipboard.
///
/// # Remarks
///
/// Providers announce plain text only: never formatted copies, never a marked
/// secret (EXT-12). Recheck the rewrite options after a lookup and keep the
/// config effects turn through the bounded clipboard operation. A settings
/// change cannot finish applying while an older rewrite can still write.
///
/// # Errors
///
/// When the configuration cannot be read, or the clipboard cannot be read or
/// written.
async fn changed(
    ctx: &ServiceContext,
    tracking: &TrackingRules,
    copied: Copied,
) -> super::Result<()> {
    let config = super::super::config::current(ctx).await?;
    let options = RewriteOptions::from_extras(&config.config.extras);
    if !options.any() {
        return Ok(());
    }
    let rewrites = &ctx.clipboard().rewrites;
    let own = rewrites.seen(&copied.text).await;
    let offer = ClipboardOffer {
        text: Some(copied.text.clone()),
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
    let (_turn, latest) = super::super::config::effects_turn(ctx).await?;
    if RewriteOptions::from_extras(&latest.config.extras) != options {
        return Ok(());
    }
    replace(
        ctx.platform().clipboard.as_ref(),
        rewrites,
        &copied,
        &replacement,
        options,
    )
    .await
    .map_err(Into::into)
}

/// Write `replacement` over `copied`, but only while `clipboard` still holds
/// that very copy, as something a rewrite may replace (EXT-12): a Songlink
/// lookup takes seconds, and what the user copied meanwhile must survive, the
/// same text with formatting included. Where `clipboard` may report the write
/// back, remember it in `rewrites` as Wye's own, written while `options` were
/// on.
///
/// # Errors
///
/// When the clipboard cannot be read or written.
async fn replace(
    clipboard: &dyn ClipboardProvider,
    rewrites: &Rewrites,
    copied: &Copied,
    replacement: &str,
    options: RewriteOptions,
) -> Result<(), PlatformError> {
    // shortcut: a copy landing between this check and the write is still overwritten; give providers a compare-and-set write if that shows up
    let text = clipboard.read_replaceable().await?;
    if text.as_deref() != Some(copied.text.as_str()) || clipboard.selection() != copied.selection {
        tracing::debug!("the clipboard changed meanwhile; not rewriting it");
        return Ok(());
    }
    rewrites.write(clipboard, replacement, options).await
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
    use crate::api::link::Environment;
    use crate::platform::HttpResponse;
    use crate::platform::fake::{FakeClipboard, FakeHttp, FakePlatform};

    const TRACK: &str = "https://open.spotify.com/track/abc";

    /// Copies `text` as another app would and returns the announcement.
    fn copy(clipboard: &FakeClipboard, text: &str) -> Copied {
        clipboard.copy(text);
        Copied {
            text: text.to_owned(),
            selection: clipboard.selection(),
        }
    }

    /// Rewrites `copied` on `clipboard` into a song.link page.
    async fn rewrite(clipboard: &FakeClipboard, copied: &Copied) {
        replace(
            clipboard,
            &Rewrites::default(),
            copied,
            "https://song.link/s/abc",
            RewriteOptions::default(),
        )
        .await
        .expect("readable and writable");
    }

    #[tokio::test]
    async fn ext12_a_late_rewrite_leaves_a_newer_copy_alone() {
        let clipboard = FakeClipboard::default();
        let old = copy(&clipboard, TRACK);
        clipboard.copy("something newer");
        rewrite(&clipboard, &old).await;
        assert_eq!(clipboard.written(), [] as [String; 0]);

        let current = copy(&clipboard, TRACK);
        rewrite(&clipboard, &current).await;
        assert_eq!(clipboard.written(), ["https://song.link/s/abc"]);
    }

    #[tokio::test]
    async fn ext12_a_late_rewrite_leaves_a_formatted_copy_of_the_same_text_alone() {
        let clipboard = FakeClipboard::default();
        let plain = copy(&clipboard, TRACK);
        clipboard.copy_formatted(TRACK);
        rewrite(&clipboard, &plain).await;
        assert_eq!(clipboard.written(), [] as [String; 0]);
    }

    /// EXT-15: disabling the rewrite while Songlink is pending prevents its write.
    #[tokio::test]
    async fn ext15_disabling_rewrites_discards_a_pending_songlink_answer() {
        let home = tempfile::tempdir().expect("home");
        let env = Environment::from_lookup(|key| {
            (key == "HOME").then(|| home.path().as_os_str().to_owned())
        })
        .expect("environment");
        std::fs::create_dir_all(env.config.parent().expect("config directory")).expect("mkdir");
        std::fs::write(&env.config, "[extras]\nsonglink-on-copy = true\n").expect("config");

        let fakes = FakePlatform::new();
        let ctx = ServiceContext::new(fakes.platform());
        ctx.set_environment(env);
        fakes.http.respond(
            &api(),
            HttpResponse {
                status: 200,
                location: None,
                body: Some(r#"{"pageUrl": "https://song.link/s/abc"}"#.to_owned()),
            },
        );
        let release = fakes.http.stall(&api());
        let copied = copy(&fakes.clipboard, TRACK);
        let rewriting = tokio::spawn({
            let ctx = ctx.clone();
            async move { changed(&ctx, &TrackingRules::shipped(), copied).await }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while fakes.http.requests().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("lookup started");
        crate::api::config::update_config(&ctx, r#"{"extras":{"songlink-on-copy":false}}"#, 0)
            .await
            .expect("disabled");

        release.send(()).expect("lookup waiting");
        rewriting.await.expect("joined").expect("rewrite finished");
        assert_eq!(fakes.clipboard.written(), [] as [String; 0]);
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
