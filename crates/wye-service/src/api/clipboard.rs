//! The clipboard: `OpenClipboard`, `ClipboardHasUrl`, and the copy-time
//! rewrites (IN-02 to IN-04, TRAY-10, EXT-02 to EXT-15).

mod rewrite;

use std::collections::HashMap;

use tokio::task::JoinHandle;
use wye_api::{Error, context};
use wye_core::clipboard::{RewriteOptions, clipboard_link};
use zbus::zvariant::{OwnedValue, Value};

use super::{Caller, Dict, Result};
use crate::context::ServiceContext;
use crate::platform::{Platform, session};

/// What this topic keeps between calls.
#[derive(Debug, Default)]
pub struct State {
    rewrites: rewrite::Rewrites,
}

impl State {
    pub(crate) fn new(_platform: &Platform) -> Self {
        Self::default()
    }
}

/// Background work: rewrite copied links (EXT-12).
pub(crate) fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    vec![tokio::spawn(rewrite::watch(ctx.clone()))]
}

/// The configuration changed: ask for clipboard changes only while a
/// copy-time rewrite is on (EXT-12). Only a provider that has to ask for
/// them (the GNOME Shell extension) does anything with this.
pub(crate) fn config_changed(ctx: &ServiceContext, config: &wye_core::Config) {
    ctx.platform()
        .clipboard
        .set_watching(rewrite::wanted(config));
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
    let link_context = link_context(force)?;
    super::link::open_link(ctx, caller, url.as_str(), &link_context).await
}

/// `dev.soldunov.wye1.ClipboardHasUrl` (TRAY-10).
///
/// # Errors
///
/// `Unavailable` when the session cannot read the clipboard.
pub async fn clipboard_has_url(ctx: &ServiceContext) -> Result<bool> {
    Ok(link(ctx).await?.is_some())
}

/// Copies `text` explicitly through `ctx`, so the provider's echo is
/// ignored by copy-time rewrites (KEY-22, EXT-12).
///
/// # Errors
///
/// Returns an error when the rewrite settings cannot be read or the copy fails.
pub(super) async fn copy_link(ctx: &ServiceContext, text: &str) -> Result<()> {
    let platform = ctx.platform();
    let clipboard = platform.clipboard.as_ref();
    let options = if clipboard.watch_skips_own_writes() || clipboard.capabilities().watch.is_none()
    {
        RewriteOptions::default()
    } else {
        let config = super::config::current(ctx).await?;
        RewriteOptions::from_extras(&config.config.extras)
    };
    ctx.clipboard()
        .rewrites
        .write(clipboard, text, options)
        .await
        .map_err(|error| Error::failed(error.to_string()))
}

/// The web link on the clipboard, if the text is one.
async fn link(ctx: &ServiceContext) -> Result<Option<url::Url>> {
    let text = ctx.platform().clipboard.read().await?;
    Ok(text.as_deref().and_then(clipboard_link))
}

/// An `OpenLink` context for a clipboard link: entry `clipboard`, held keys
/// known to be none, and `force`.
fn link_context(force: context::Force) -> Result<Dict> {
    let value = |value: Value<'_>| {
        OwnedValue::try_from(value)
            .map_err(|error| Error::failed(format!("cannot build the link context: {error}")))
    };
    let held: Vec<String> = Vec::new();
    Ok(HashMap::from([
        (
            context::ENTRY.to_owned(),
            value(Value::from(context::Entry::Clipboard.as_str()))?,
        ),
        (
            context::FORCE.to_owned(),
            value(Value::from(force.as_str()))?,
        ),
        (context::HELD_KNOWN.to_owned(), value(Value::from(true))?),
        (context::HELD.to_owned(), value(Value::from(held))?),
    ]))
}
