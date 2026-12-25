//! The picker broker: `PreviewPicker`, `PickerChose`, `PickerCancelled`,
//! `PickerAction` (PICK-01 to PICK-33, PIPE-13, PKS-06, PKS-07, IN-06).
//!
//! A link that resolves to the Picker becomes a `PickerRequest`, sent with
//! `PickerHost1.ShowPicker` to the UI host (bus-activating it). The UI
//! answers with one of the members here, naming the request; only the host
//! the request was sent to is heard. A new link supersedes the pending one
//! (PICK-27). A lock holds the link until the unlock (PKS-07). When the UI
//! cannot be reached the link opens through the stand-in and a notification
//! says so.

mod activation;
mod choice;
mod frontend;
pub(crate) mod host;
mod pending;
pub(crate) mod ready;
mod request;

use std::pin::Pin;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use url::Url;
use wye_api::Error;
use wye_api::actions::{PickerAction, Window};
use wye_core::picker::SourceLabel;
use wye_core::rule::editor_prefill;
use wye_core::{Modifiers, Resolution, SourceApp, Target};
use wye_desktop::Locale;
use wye_desktop::launch::Activation;

use self::frontend::Host;
pub(crate) use self::pending::PendingLink;
use self::pending::{Offer, Pending, Registry};
use super::inventory::targets;
use super::link::{self, Snapshot};
use super::{Caller, Dict, Result};
use crate::context::ServiceContext;
use crate::platform::{Notification, Platform};

/// How long a Shell that left is given to turn out to be a lock (PKS-07):
/// GNOME switches its extensions off just before it sets logind's
/// `LockedHint`.
const LOCK_GRACE: Duration = Duration::from_secs(1);

/// The sample link Preview Picker shows (PKS-06).
const PREVIEW_LINK: &str = "https://example.com/articles/preview?from=wye";

/// State this topic keeps: the link that waits for the user.
#[derive(Debug, Default)]
pub struct State {
    pending: Registry,
    /// Serialize `ShowPicker` deliveries and late reply repair (PICK-27).
    turn: Mutex<()>,
}

impl State {
    pub(crate) fn new(_platform: &Platform) -> Self {
        Self::default()
    }
}

/// Show the picker for `link` (PIPE-13): the request is built and made the
/// pending one here, and `ShowPicker` goes to the UI host in the
/// background, so `OpenLink` answers once the link is decided, not after a
/// cold `wye-ui` started. Falls back to the stand-in, with a notification,
/// when the UI host cannot show it. A link that arrived before the pending
/// one is dropped: the newer link keeps the picker (PICK-27).
///
/// # Remarks
///
/// The lock state the link was routed with can be stale by now, short links
/// and scripts take time. So when the screen is locked at this point, a link
/// routed for a hold is held (PKS-07), and so is one routed while unlocked,
/// unless PKS-05 sends it to the alternative browser (PIPE-12). A link routed
/// for a hold is shown when the screen has unlocked meanwhile.
///
/// # Errors
///
/// When the configuration cannot be read, the request cannot be encoded or
/// the alternative browser cannot be started.
pub(crate) async fn show_link(ctx: &ServiceContext, link: PendingLink) -> Result<()> {
    let placement = ctx.platform().pointer.pointer().await;
    let locale = locale(ctx)?;
    let needed = link.needed.clone();
    let activation_token = link
        .activation
        .token
        .clone()
        .or_else(|| link.activation.startup_id.clone());
    let (encoded, diverted) = link::with_snapshot(ctx, move |snapshot| {
        let input = request::Input {
            config: snapshot.pipeline.config(),
            catalog: &catalog(snapshot, &locale),
            url: &needed.resolution.url,
            source: source_label(snapshot, &locale, &needed.request.source),
            held: needed.request.held,
            placement,
            preview: false,
            activation_token,
        };
        let diverted = snapshot.pipeline.resolve_late_lock(
            &needed.resolution,
            &needed.request,
            &*snapshot.inventory,
        );
        (encode(&input), diverted)
    })
    .await?;
    let (text, offered) = encoded?;
    match place(ctx, link, diverted, offered, &text) {
        Placed::Settled => Ok(()),
        Placed::Diverted(link) => open_diverted(ctx, *link).await,
        Placed::Picker(id) => {
            let ctx = ctx.clone();
            tokio::spawn(async move {
                if let Err(error) = deliver(&ctx, id, &text).await {
                    tracing::warn!(%error, "cannot open the link without the picker");
                }
            });
            Ok(())
        }
    }
}

/// What is left to do for a link that needed the picker.
enum Placed {
    /// Nothing: it is held, or a newer link superseded it.
    Settled,
    /// Send the request with this ID to a host.
    Picker(String),
    /// PIPE-12: the screen locked after routing; open the link, resolved
    /// again for a locked screen.
    Diverted(Box<PendingLink>),
}

/// Hold `link`, make it the pending request offering `offered` with the JSON
/// `text`, or send it where `diverted` says, as the lock state of this moment
/// asks (PIPE-12, PKS-07).
///
/// # Remarks
///
/// The lock state stays borrowed meanwhile, so a lock or an unlock is
/// published only once the link is where its watcher looks for it.
fn place(
    ctx: &ServiceContext,
    mut link: PendingLink,
    diverted: Option<Resolution>,
    offered: Vec<Target>,
    text: &str,
) -> Placed {
    let pending = &ctx.picker().pending;
    let monitor = ctx.platform().lock.locked();
    let locked = monitor.borrow();
    let waits = link.needed.resolution.hold_until_unlock || !link.needed.request.screen_locked;
    match diverted {
        Some(resolution) if *locked => {
            link.needed.resolution = resolution;
            Placed::Diverted(Box::new(link))
        }
        None if *locked && waits => {
            let held = pending.hold(link);
            tracing::info!(held, "screen locked; the newest link waits for the unlock");
            Placed::Settled
        }
        _ => {
            let Some((id, superseded)) = pending.open(Some(link), offered, text.to_owned()) else {
                tracing::info!("a newer link came first; dropping this one");
                return Placed::Settled;
            };
            if let Some(old) = superseded {
                tracing::info!(
                    old = old.id,
                    new = id,
                    "a new link replaces the pending one"
                );
            }
            Placed::Picker(id)
        }
    }
}

/// PIPE-12: open `link` in the target it was resolved to without the picker.
///
/// # Errors
///
/// When the configuration cannot be read or the browser cannot be started.
async fn open_diverted(ctx: &ServiceContext, link: PendingLink) -> Result<()> {
    let needed = link.needed;
    let hooks = link::hooks::LinkHooks::scripts_only(ctx);
    let plan = link::with_snapshot(ctx, move |snapshot| {
        link::plan_with(
            snapshot,
            &needed.resolution,
            &needed.request,
            None,
            hooks.hooks(),
        )
    })
    .await?;
    link::open_plan(ctx, plan, &link.activation).await
}

/// `ShowPicker` for request `id` with the JSON `text`, one delivery at a
/// time (PICK-27). `None` when `id` stopped being pending before its turn;
/// otherwise whether a host showed it. An in-flight older attempt can hold
/// the turn until its deadline (ADV-12).
async fn send(ctx: &ServiceContext, id: &str, text: &str) -> Option<Result<()>> {
    let _turn = ctx.picker().turn.lock().await;
    if !ctx.picker().pending.is_current(id) {
        return None;
    }
    let sent = host::show_picker(ctx, id, text).await;
    Some(sent.map(|(host, owner)| shown(ctx, id, host, owner)))
}

/// Send request `id` with JSON `text` through the UI hosts of `ctx`. When none can
/// show it, close it there and open the link through the stand-in.
///
/// # Remarks
///
/// A UI that answers late must not show a picker for a link the stand-in
/// already opened (PIPE-13), hence the close, in the background because an
/// unreachable UI would hold the link for another deadline. Only this
/// request falls back: nothing happens when a newer one already replaced it.
///
/// # Errors
///
/// When the stand-in cannot open the link.
async fn deliver(ctx: &ServiceContext, id: String, text: &str) -> Result<()> {
    let Some(Err(error)) = send(ctx, &id, text).await else {
        return Ok(());
    };
    tracing::warn!(%error, "cannot show the picker");
    match give_up(ctx, &id).and_then(|pending| pending.link) {
        Some(pending) => stand_in(ctx, pending, &error).await,
        None => Ok(()),
    }
}

/// Settles failed delivery of request `id` in `ctx`. Holds it under the
/// lock-state borrow (PKS-07), or returns it for fallback while unlocked.
fn give_up(ctx: &ServiceContext, id: &str) -> Option<Pending> {
    let monitor = ctx.platform().lock.locked();
    let locked = monitor.borrow();
    if *locked {
        for (id, host, owner) in ctx.picker().pending.put_away(Some(id)) {
            close_in_background(ctx, id, host, owner);
        }
        return None;
    }
    let (pending, surface) = ctx.picker().pending.take_with_surface(id)?;
    if let Some((old, host, owner)) = surface {
        close_in_background(ctx, old, host, owner);
    }
    Some(pending)
}

/// PICK-27, ADV-12: a task to handle a late reply in `ctx` from `host` at
/// bus name `owner` after it showed request `id`
/// after the service had given up waiting for it. The window is closed there,
/// unless it is the pending request that host is meant to show; the pending
/// request it covered is then sent again.
///
/// # Remarks
///
/// The host's reply proves it has applied the show, so this `ClosePicker`
/// cannot be overtaken by it, unlike the ones sent while the show was still
/// outstanding. The future is boxed, with `Send` in its type, because it leads
/// back to the delivery that spawns it, a circle the compiler cannot infer
/// the bound through.
pub(super) fn shown_late(
    ctx: ServiceContext,
    id: String,
    host: Host,
    owner: String,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    let covered = ctx.picker().pending.shown_by(host, &owner);
    Box::pin(async move {
        if !close_if_displaced(&ctx, &id, host, owner).await {
            return;
        }
        if let Some(pending) = covered
            && let Err(error) = deliver(&ctx, pending.id, &pending.request).await
        {
            tracing::warn!(%error, "cannot show the picker again");
        }
    })
}

/// Attempts to close `id` on `host` at `owner` under the delivery turn of
/// `ctx`. Returns false when that surface is current again (PICK-27).
async fn close_if_displaced(ctx: &ServiceContext, id: &str, host: Host, owner: String) -> bool {
    let _turn = ctx.picker().turn.lock().await;
    let shown = ctx.picker().pending.shown_by(host, &owner);
    if shown.is_some_and(|pending| pending.id == id) {
        return false;
    }
    tracing::info!(id, host = host.label(), "closing a displaced picker");
    host::close_abandoned(ctx, host, owner, id).await;
    true
}

/// Redisplay the pending picker of `ctx` when `host` at `owner` leaves (ADV-12).
/// The Shell gets a grace period to distinguish a lock (PKS-07).
pub(super) async fn host_left(ctx: &ServiceContext, host: Host, owner: &str) {
    let pending = {
        let _turn = ctx.picker().turn.lock().await;
        ctx.picker().pending.shown_by(host, owner)
    };
    let Some(pending) = pending else {
        return;
    };
    let mut locked = ctx.platform().lock.locked();
    let already_locked = *locked.borrow();
    if already_locked
        || host == Host::Shell
            && matches!(
                tokio::time::timeout(LOCK_GRACE, locked.wait_for(|locked| *locked)).await,
                Ok(Ok(_))
            )
    {
        return;
    }
    if let Err(error) = deliver(ctx, pending.id, &pending.request).await {
        tracing::warn!(%error, "cannot hand the picker to the next host");
    }
}

/// ADV-12, PICK-27: record in `ctx` that `host` at `owner` showed `id`.
/// Close any displaced surface on a different owner. Close the new
/// surface too if the request ended before its show was acknowledged.
fn shown(ctx: &ServiceContext, id: &str, host: Host, owner: String) {
    let (before, current) = ctx.picker().pending.mark_shown(id, host, &owner);
    if let Some((old, old_host, old_owner)) =
        before.filter(|(_, old_host, old_owner)| *old_host != host || *old_owner != owner)
    {
        if old == id {
            let ctx = ctx.clone();
            tokio::spawn(async move {
                close_if_displaced(&ctx, &old, old_host, old_owner).await;
            });
        } else {
            close_in_background(ctx, old, old_host, old_owner);
        }
    }
    if !current {
        close_in_background(ctx, id.to_owned(), host, owner);
    }
}

/// Send `ClosePicker(id)` on the bus of `ctx` to `host` at the unique
/// `owner`, off the delivery path.
fn close_in_background(ctx: &ServiceContext, id: String, host: Host, owner: String) {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        host::close_abandoned(&ctx, host, owner, &id).await;
    });
}

/// PIPE-13: open the `pending` link in the stand-in because the picker could
/// not be shown (`error`), then say what happened.
///
/// # Errors
///
/// When there is no browser to stand in, or it cannot be started; the latter
/// is reported by the launch itself (LAUNCH-07).
async fn stand_in(ctx: &ServiceContext, pending: PendingLink, error: &Error) -> Result<()> {
    let url = pending.needed.resolution.url.to_string();
    let plan = match super::picker_fallback::plan_without_picker(ctx, pending.needed).await {
        Ok(plan) => plan,
        Err(failed) => {
            let body = format!("No browser could be picked to open it instead.\n{url}");
            say(ctx, "Wye couldn't open the link", body, error).await;
            return Err(failed);
        }
    };
    link::open_plan(ctx, plan, &pending.activation).await?;
    let body = format!("Opening the link in your likeliest browser instead.\n{url}");
    say(ctx, "Wye couldn't show the picker", body, error).await;
    Ok(())
}

/// Notify `summary` and `body`; a notification that cannot be shown is
/// logged with `error`, the reason the picker is unavailable.
async fn say(ctx: &ServiceContext, summary: &str, body: String, error: &Error) {
    let notification = Notification {
        summary: summary.to_owned(),
        body,
        ..Notification::default()
    };
    if let Err(notify_error) = ctx.platform().notifier.notify(&notification).await {
        tracing::warn!(%notify_error, %error, "cannot say the picker is unavailable");
    }
}

/// `dev.soldunov.wye1.PreviewPicker` (IN-06, PKS-06): the picker with a
/// sample link on the hosts of `ctx`. A preview choice opens nothing.
///
/// # Errors
///
/// When a real link is waiting or the preview cannot be built or displayed.
pub async fn preview_picker(ctx: &ServiceContext) -> Result<()> {
    let url = Url::parse(PREVIEW_LINK).map_err(|error| Error::failed(error.to_string()))?;
    let placement = ctx.platform().pointer.pointer().await;
    let locale = locale(ctx)?;
    let (text, offered) = link::with_snapshot(ctx, move |snapshot| {
        let input = request::Input {
            config: snapshot.pipeline.config(),
            catalog: &catalog(snapshot, &locale),
            url: &url,
            source: None,
            held: Modifiers::NONE,
            placement,
            preview: true,
            activation_token: None,
        };
        encode(&input)
    })
    .await??;
    let (id, _) = ctx
        .picker()
        .pending
        .open(None, offered, text.clone())
        .ok_or_else(|| Error::failed("a link is waiting in the picker"))?;
    let Some(Err(error)) = send(ctx, &id, &text).await else {
        return Ok(());
    };
    give_up(ctx, &id);
    Err(error)
}

/// `dev.soldunov.wye1.PickerChose` (PIPE-13, PICK-20, PICK-21, PICK-29,
/// PICK-32, PICK-33): the `caller` answers request `request_id` with
/// `target` and `options`.
///
/// # Remarks
///
/// The input is validated before the request is taken, so bad input loses
/// nothing. A preview request opens nothing (PKS-06). The matched rule's
/// script runs on the chosen link (PIPE-14). The plan carries its history
/// entry, recorded once the browser started (PIPE-16).
///
/// # Errors
///
/// `InvalidArgs` for bad input or a target the request does not show,
/// `NotFound` when the request is not pending for this caller, `Failed`
/// when the target cannot be started.
pub async fn picker_chose(
    ctx: &ServiceContext,
    caller: &Caller,
    request_id: &str,
    target: &str,
    options: &Dict,
) -> Result<()> {
    let choice = choice::parse(target, options)?;
    let wanted = &choice.chosen.target;
    match ctx
        .picker()
        .pending
        .offers(request_id, caller.sender.as_deref(), wanted)
    {
        Offer::Offered => {}
        Offer::NotOffered => {
            return Err(Error::invalid_args(format!(
                "target: {wanted} is not one the picker showed"
            )));
        }
        Offer::NotPending => return Err(not_pending(request_id)),
    }
    let Some(link) = take(ctx, caller, request_id)?.link else {
        return Ok(());
    };
    let activation = choice.token.map_or(link.activation, |token| Activation {
        token: Some(token),
        startup_id: None,
    });
    let needed = link.needed;
    let chosen = choice.chosen;
    let hooks = link::hooks::LinkHooks::scripts_only(ctx);
    let plan = link::with_snapshot(ctx, move |snapshot| {
        link::plan_with(
            snapshot,
            &needed.resolution,
            &needed.request,
            Some(chosen),
            hooks.hooks(),
        )
    })
    .await?;
    link::open_plan(ctx, plan, &activation).await
}

/// `dev.soldunov.wye1.PickerCancelled` (PICK-23): the `caller` drops the
/// link of request `request_id`.
///
/// # Errors
///
/// `NotFound` when the request is not pending for this caller.
#[allow(
    clippy::unused_async,
    reason = "the bus layer awaits every topic function"
)]
pub async fn picker_cancelled(
    ctx: &ServiceContext,
    caller: &Caller,
    request_id: &str,
) -> Result<()> {
    take(ctx, caller, request_id).map(|pending| {
        tracing::info!(id = pending.id, "the picker was cancelled");
    })
}

/// `dev.soldunov.wye1.PickerAction`: `copy-link` (KEY-22) or `create-rule`
/// (PICK-31), the `action` the `caller` asks for on request `request_id`.
/// Either ends the request without opening the link.
///
/// # Errors
///
/// `InvalidArgs` for an unknown action, `NotFound` when the request is not
/// pending for this caller, and what the clipboard or the window host says.
pub async fn picker_action(
    ctx: &ServiceContext,
    caller: &Caller,
    request_id: &str,
    action: &str,
) -> Result<()> {
    let action: PickerAction = action
        .parse()
        .map_err(|error: wye_api::UnknownValue| Error::invalid_args(error.to_string()))?;
    let pending = take(ctx, caller, request_id)?;
    let url = pending.link.as_ref().map_or_else(
        || PREVIEW_LINK.to_owned(),
        |link| link.needed.resolution.url.to_string(),
    );
    match action {
        PickerAction::CopyLink => super::clipboard::copy_link(ctx, &url).await,
        PickerAction::CreateRule => {
            let source = pending
                .link
                .as_ref()
                .and_then(|link| link.needed.request.source.desktop_id.as_ref())
                .map(ToString::to_string);
            let prefill = editor_prefill(&url, source.as_deref());
            host::show_window(ctx, Window::RuleEditor, &prefill).await
        }
    }
}

/// Take request `request_id` for the `caller` that answers it; `NotFound`
/// when it is not pending, or was sent to another connection.
fn take(ctx: &ServiceContext, caller: &Caller, request_id: &str) -> Result<Pending> {
    ctx.picker()
        .pending
        .take_answered(request_id, caller.sender.as_deref())
        .ok_or_else(|| not_pending(request_id))
}

/// The error for an answer to `request_id` that finds nothing.
fn not_pending(request_id: &str) -> Error {
    Error::NotFound(format!(
        "no picker request {request_id:?} is pending for this caller"
    ))
}

/// The JSON of `input`'s request, and every target `PickerChose` may answer
/// it with ([`request::build`]).
///
/// # Errors
///
/// When the request cannot be written as JSON.
fn encode(input: &request::Input<'_>) -> Result<(String, Vec<Target>)> {
    let (request, offered) = request::build(input);
    Ok((wye_api::json::encode(&request)?, offered))
}

/// Background work of this topic, started with the service: keep the UI
/// host started while a route can end on the picker (decision 2), hold the
/// link while the screen is locked and show it again after the unlock.
pub(crate) fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    vec![
        tokio::spawn(ready::keep_ready(ctx.clone())),
        tokio::spawn(ready::watch_hosts(ctx.clone())),
        tokio::spawn(close_on_lock(ctx.clone())),
        tokio::spawn(release_on_unlock(ctx.clone())),
    ]
}

/// PKS-07: when the screen of `ctx` locks, or is locked already at startup,
/// close the picker and hold its link for the unlock.
///
/// # Remarks
///
/// The lock state stays borrowed until the link is held, so
/// [`release_on_unlock`] finds it however soon the unlock comes.
async fn close_on_lock(ctx: ServiceContext) {
    let mut locked = ctx.platform().lock.locked();
    loop {
        let surfaces = {
            let locked = locked.borrow_and_update();
            if *locked {
                ctx.picker().pending.put_away(None)
            } else {
                Vec::new()
            }
        };
        for (id, host, owner) in surfaces {
            tracing::info!(id, host = host.label(), "screen locked; closing the picker");
            close_in_background(&ctx, id, host, owner);
        }
        if locked.changed().await.is_err() {
            return;
        }
    }
}

/// PKS-07: show the held link's picker once the screen of `ctx` unlocks. The
/// state at the start counts too: a link may have been held, and the screen
/// unlocked, before this task subscribed. GNOME Shell turns its extensions on
/// again after the unlock, so its picker gets a moment to come back (ADV-12).
async fn release_on_unlock(ctx: ServiceContext) {
    let mut locked = ctx.platform().lock.locked();
    loop {
        let unlocked = !*locked.borrow_and_update();
        if let Some(held) = unlocked.then(|| ctx.picker().pending.release()).flatten() {
            tracing::info!("screen unlocked; opening the held link");
            host::wait_for_shell(&ctx).await;
            if let Err(error) = show_link(&ctx, held).await {
                tracing::warn!(%error, "cannot open the held link");
            }
        }
        if locked.changed().await.is_err() {
            return;
        }
    }
}

/// The session's message locale, for app names (DISC-03).
fn locale(ctx: &ServiceContext) -> Result<Locale> {
    Ok(ctx.environment()?.xdg.locale.clone())
}

/// The targets the picker draws from, named in `locale`: the catalogue
/// Settings uses, so every shown target has its tile (SHOWN-03, TGT-06,
/// APP-05).
fn catalog(snapshot: &Snapshot, locale: &Locale) -> wye_core::target_menu::TargetCatalog {
    targets::catalog(
        &snapshot.inventory,
        locale,
        snapshot.pipeline.config(),
        snapshot.pipeline.services(),
    )
}

/// The source app as the URL line shows it (PICK-09).
fn source_label(snapshot: &Snapshot, locale: &Locale, source: &SourceApp) -> Option<SourceLabel> {
    let installed = source
        .desktop_id
        .as_ref()
        .and_then(|id| snapshot.inventory.get(id));
    match (installed, &source.executable) {
        (Some(app), _) => Some(SourceLabel {
            name: app.display_name(locale),
            icon: app.entry.icon.clone(),
        }),
        (None, Some(executable)) => Some(SourceLabel {
            name: executable.clone(),
            icon: None,
        }),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PKS-07: failed delivery can beat the lock watcher.
    #[tokio::test]
    async fn pks07_failed_delivery_holds_the_link_before_the_watcher_runs() {
        let fakes = crate::platform::fake::FakePlatform::default();
        let ctx = ServiceContext::new(fakes.platform());
        let registry = &ctx.picker().pending;
        let (id, _) = registry
            .open(Some(pending::tests::link(1)), Vec::new(), String::new())
            .expect("pending link");
        fakes.lock.set(true);
        assert!(give_up(&ctx, &id).is_none());
        fakes.lock.set(false);
        assert_eq!(registry.release().expect("held link").arrival, 1);
    }

    /// PICK-27: a queued close spares the same request returned to its original owner.
    #[tokio::test]
    async fn pick27_a_queued_close_spares_a_returned_picker() {
        let ctx = ServiceContext::new(Platform::unavailable());
        let registry = &ctx.picker().pending;
        let (id, _) = registry.open(None, Vec::new(), String::new()).expect("id");
        let turn = ctx.picker().turn.lock().await;
        registry.bind(&id, Host::Qt, ":1.8");
        registry.mark_shown(&id, Host::Qt, ":1.8");
        let close = close_if_displaced(&ctx, &id, Host::Gtk, ":1.7".to_owned());
        tokio::pin!(close);
        assert!(futures_lite::future::poll_once(&mut close).await.is_none());
        registry.bind(&id, Host::Gtk, ":1.7");
        registry.mark_shown(&id, Host::Gtk, ":1.7");
        drop(turn);
        assert!(!close.await);
    }

    #[tokio::test]
    async fn pick27_a_late_reply_does_not_redispatch_a_picker_shown_after_it() {
        let ctx = ServiceContext::new(Platform::unavailable());
        let registry = &ctx.picker().pending;
        let (old, _) = registry.open(None, Vec::new(), String::new()).expect("old");
        let (next, _) = registry
            .open(None, Vec::new(), String::new())
            .expect("next");
        let owner = ":1.7";
        registry.bind(&next, Host::Qt, owner);
        let turn = ctx.picker().turn.lock().await;
        let mut repair = shown_late(ctx.clone(), old, Host::Qt, owner.to_owned());
        assert!(futures_lite::future::poll_once(&mut repair).await.is_none());
        registry.mark_shown(&next, Host::Qt, owner);
        drop(turn);
        repair.await;
        assert!(registry.take_answered(&next, Some(owner)).is_some());
    }
}
