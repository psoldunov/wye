//! The clipboard: `OpenClipboard`, `ClipboardHasUrl`, and the copy-time
//! rewrites (IN-02 to IN-04, TRAY-10, EXT-02 to EXT-15).

mod rewrite;

use std::time::Instant;

use tokio::task::JoinHandle;
use wye_api::{Error, context};
use wye_core::clipboard::clipboard_link;
use zbus::zvariant::OwnedValue;

use super::context::link_context;
use super::{Caller, Result};
use crate::context::ServiceContext;
use crate::platform::clipboard::WRITE_TIMEOUT;
use crate::platform::session;

/// Background work: rewrite copied links (EXT-12).
pub(crate) fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    vec![tokio::spawn(rewrite::watch(ctx.clone()))]
}

/// `dev.soldunov.wye1.OpenClipboard` (IN-02 to IN-04): the link on the
/// clipboard through the full pipeline. The source app is unknown, and
/// `alternative` acts as if the alternative-browser key were held
/// (PIPE-06). Held keys are not probed: the keys of the shortcut that asked
/// are still down. A call that has just started the service waits for the
/// clipboard to be detected (DEF-04).
///
/// # Errors
///
/// `NotFound` when the clipboard holds no link, `Unavailable` when the
/// session cannot read it; the link path's errors otherwise.
pub async fn open_clipboard(
    ctx: &ServiceContext,
    caller: &Caller,
    alternative: bool,
) -> Result<()> {
    ctx.probes_settled(session::PROBE_DEADLINE).await;
    let url = link(ctx)
        .await?
        .ok_or_else(|| Error::NotFound("the clipboard holds no link".to_owned()))?;
    let force = if alternative {
        context::Force::Alternative
    } else {
        context::Force::None
    };
    let mut link = link_context(context::Entry::Clipboard, force)?;
    link.insert(context::HELD_KNOWN.to_owned(), OwnedValue::from(true));
    super::link::open_link(ctx, caller, url.as_str(), &link).await
}

/// `dev.soldunov.wye1.ClipboardHasUrl` (TRAY-10).
///
/// # Errors
///
/// `Unavailable` when the session cannot read the clipboard.
pub async fn clipboard_has_url(ctx: &ServiceContext) -> Result<bool> {
    Ok(link(ctx).await?.is_some())
}

/// Copies `text` explicitly through `ctx` (KEY-22).
///
/// # Errors
///
/// Returns an error when the copy fails.
pub(super) async fn copy_link(ctx: &ServiceContext, text: &str) -> Result<()> {
    ctx.platform()
        .clipboard
        .replace(None, text, Instant::now() + WRITE_TIMEOUT)
        .await
        .map(|_| ())
        .map_err(|error| Error::failed(error.to_string()))
}

/// The web link on the clipboard, if the text is one.
async fn link(ctx: &ServiceContext) -> Result<Option<url::Url>> {
    let text = ctx.platform().clipboard.read().await?;
    Ok(text.as_deref().and_then(clipboard_link))
}
