//! The picker broker: `PreviewPicker`, `PickerChose`, `PickerCancelled`,
//! `PickerAction` (PICK-01 to PICK-33, PIPE-13, PKS-06, PKS-07, IN-06).
//!
//! A link that resolves to the Picker becomes a `PickerRequest`, sent with
//! `PickerHost1.ShowPicker` to the UI host (bus-activating it). The UI
//! answers with one of the members here, naming the request; only the host
//! the request was sent to is heard. A new link supersedes the pending one
//! (PICK-27). When the UI cannot be reached the link opens through the
//! stand-in and a notification says so.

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
use wye_core::{Modifiers, Resolution, SourceApp, Target};
use wye_desktop::Locale;

use self::frontend::Host;
pub(crate) use self::pending::PendingLink;
use self::pending::{Offer, Pending, Registry};
use super::inventory::targets;
use super::link::{self, Activation, PickerNeeded, Snapshot};
use super::{Caller, Dict, Result};
use crate::context::ServiceContext;
use crate::platform::{Notification, Platform};

/// How long a Shell that left is given to turn out to be a lock (PKS-07):
/// GNOME switches its extensions off just before it sets logind's
/// `LockedHint`.
const LOCK_GRACE: Duration = Duration::from_secs(1);

/// The sample link Preview Picker shows (PKS-06).
const PREVIEW_LINK: &str = "https://example.com/articles/preview?from=wye";

/// State this topic keeps: the request the picker shows.
#[derive(Debug, Default)]
pub struct State {
    pending: Registry,
    /// One `ShowPicker` or lock-time `ClosePicker` at a time (PICK-27): a
    /// slow older request cannot land on top of a newer one, and a close
    /// cannot overtake the show it ends.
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
/// for a hold is shown when the screen has unlocked meanwhile. The lock state
/// is read and the link made pending or held in one step, so the lock watcher
/// finds it either way.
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
    let can_divert = diverted.is_some();
    let waits = |needed: &PickerNeeded| {
        needed.resolution.hold_until_unlock || !(needed.request.screen_locked || can_divert)
    };
    let placed = hold_if_locked(ctx, link, waits, |link, locked| match diverted {
        Some(resolution) if locked => Placed::Diverted(link, Box::new(resolution)),
        _ => Placed::Picker(ctx.picker().pending.open(Some(link), offered, text.clone())),
    });
    match placed {
        None => Ok(()),
        Some(Placed::Diverted(link, resolution)) => open_diverted(ctx, link, *resolution).await,
        Some(Placed::Picker(None)) => {
            tracing::info!("a newer link has the picker; dropping this one");
            Ok(())
        }
        Some(Placed::Picker(Some((id, superseded)))) => {
            if let Some(old) = superseded {
                tracing::info!(
                    old = old.id,
                    new = id,
                    "a new link replaces the pending one"
                );
            }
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

/// Where a link ready for the picker goes when it is not held.
enum Placed {
    /// What [`Registry::open`] answered.
    Picker(Option<(String, Option<Pending>)>),
    /// PIPE-12: the screen locked after routing; the link goes where this
    /// resolution says.
    Diverted(PendingLink, Box<Resolution>),
}

/// PIPE-12: open `link`, routed before the screen locked, as `resolution`
/// sends it on a locked screen.
///
/// # Errors
///
/// When the configuration cannot be read or the browser cannot be started.
async fn open_diverted(
    ctx: &ServiceContext,
    link: PendingLink,
    resolution: Resolution,
) -> Result<()> {
    let request = link.needed.request;
    let hooks = link::hooks::LinkHooks::scripts_only(ctx);
    let plan = link::with_snapshot(ctx, move |snapshot| {
        link::plan_with(snapshot, &resolution, &request, None, hooks.hooks())
    })
    .await?;
    link::open_plan(ctx, plan, &link.activation).await
}

/// PKS-07: put `link` in the slot that waits for the unlock when the screen
/// is locked and `waits` says this link has to wait, and return `None`.
/// Otherwise return what `place` makes of the link and the lock state.
///
/// # Remarks
///
/// The lock state stays borrowed while the link is stored or placed, so a
/// lock or an unlock is published only once the link is where its watcher
/// looks for it.
fn hold_if_locked<T>(
    ctx: &ServiceContext,
    link: PendingLink,
    waits: impl FnOnce(&PickerNeeded) -> bool,
    place: impl FnOnce(PendingLink, bool) -> T,
) -> Option<T> {
    let monitor = ctx.platform().lock.locked();
    let locked = monitor.borrow();
    if !(*locked && waits(&link.needed)) {
        return Some(place(link, *locked));
    }
    tracing::info!("screen locked; the link waits for the unlock");
    link::hold_for_unlock(ctx, link);
    None
}

/// `ShowPicker` for request `id` with the JSON `text`, one delivery at a
/// time (PICK-27). `None` when `id` stopped being pending before its turn;
/// otherwise whether a host showed it.
async fn send(ctx: &ServiceContext, id: &str, text: &str) -> Option<Result<()>> {
    // shortcut: a hung older ShowPicker delays the newer one by up to the chain's 10 s; abandon a superseded chain if that shows up.
    let _turn = ctx.picker().turn.lock().await;
    if !ctx.picker().pending.is_current(id) {
        return None;
    }
    let sent = host::show_picker(ctx, id, text).await;
    Some(sent.map(|host| shown(ctx, id, host)))
}

/// Send request `id` with the JSON `text` to the UI host; when it cannot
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
    let closing = ctx.clone();
    let closing_id = id.clone();
    tokio::spawn(async move {
        if let Err(error) = host::close_picker(&closing, &closing_id).await {
            tracing::debug!(%error, "cannot close the picker that did not show");
        }
    });
    match give_up(ctx, &id).and_then(|pending| pending.link) {
        Some(pending) => stand_in(ctx, pending, &error).await,
        None => Ok(()),
    }
}

/// Take request `id`, which no host showed, when it is still pending, and
/// close the older request it replaced if a host still shows that one: it can
/// no longer be answered (PICK-27).
fn give_up(ctx: &ServiceContext, id: &str) -> Option<Pending> {
    let pending = ctx.picker().pending.take(id)?;
    close_replaced(ctx, id);
    Some(pending)
}

/// Close, in the background, the request a host showed last when it is not
/// request `id`, which replaced it without reaching a screen (PICK-27). The
/// close names the old request, so a newer window stays.
fn close_replaced(ctx: &ServiceContext, id: &str) {
    if let Some(old) = ctx.picker().pending.on_screen().filter(|old| old != id) {
        close_in_background(ctx, old, |_| true);
    }
}

/// PICK-27, ADV-12: `host`, at the bus name `owner`, showed request `id`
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
    Box::pin(async move {
        let covered = {
            let _turn = ctx.picker().turn.lock().await;
            let current = ctx
                .picker()
                .pending
                .current()
                .filter(|pending| pending.shown_on == Some(host));
            if current.as_ref().is_some_and(|pending| pending.id == id) {
                return;
            }
            tracing::info!(id, host = host.label(), "closing a picker shown too late");
            host::close_abandoned(&ctx, host, owner, &id).await;
            current
        };
        if let Some(pending) = covered
            && let Err(error) = deliver(&ctx, pending.id, &pending.request).await
        {
            tracing::warn!(%error, "cannot show the picker again");
        }
    })
}

/// Redisplay the still-pending request when Shell disappears (PICK-27),
/// on the next host `advanced.frontend` names (ADV-12). `deliver` handles
/// the stand-in if no host is available.
///
/// # Remarks
///
/// PKS-07: the Shell also switches its extensions off when the screen locks;
/// the lock then closes the picker and holds its link, so nothing is handed
/// over. Only a request the Shell shows moves: one on its way there finds the
/// Shell gone and goes on by itself.
pub(super) async fn shell_left(ctx: &ServiceContext) {
    let mut locked = ctx.platform().lock.locked();
    if matches!(
        tokio::time::timeout(LOCK_GRACE, locked.wait_for(|locked| *locked)).await,
        Ok(Ok(_))
    ) {
        return;
    }
    let Some(pending) = ctx.picker().pending.current() else {
        return;
    };
    if pending.shown_on != Some(Host::Shell) {
        return;
    }
    if let Err(error) = deliver(ctx, pending.id, &pending.request).await {
        tracing::warn!(%error, "cannot hand the picker to the next host");
    }
}

/// ADV-12, PICK-27: record that `host` shows request `id`, and close the
/// request shown before when it is another one on another host. On the same
/// host the new request has replaced it already, and a request that moves
/// between hosts stays open.
fn shown(ctx: &ServiceContext, id: &str, host: Host) {
    let before = ctx.picker().pending.mark_shown(id, host);
    if let Some((old, _)) = before.filter(|(old, on)| old != id && *on != host) {
        close_in_background(ctx, old, move |other| other != host);
    }
}

/// `ClosePicker(id)` on the running hosts `which` accepts, in the
/// background.
fn close_in_background(
    ctx: &ServiceContext,
    id: String,
    which: impl Fn(Host) -> bool + Send + 'static,
) {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        if let Err(error) = host::close_running(&ctx, &id, which).await {
            tracing::debug!(%error, "cannot close a replaced picker");
        }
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
/// sample link; choosing opens nothing.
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
    let Some((id, _)) = ctx.picker().pending.open(None, offered, text.clone()) else {
        return Ok(());
    };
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
        PickerAction::CopyLink => ctx
            .platform()
            .clipboard
            .write(&url)
            .await
            .map_err(|error| Error::failed(error.to_string())),
        PickerAction::CreateRule => {
            let prefill = rule_prefill(pending.link.as_ref(), &url);
            host::show_window(ctx, Window::RuleEditor, &prefill).await
        }
    }
}

/// PICK-31: the rule editor's prefill, a Domain matcher for the link's host
/// and the source app when known: `{"domain": …, "sourceApp": …}`.
fn rule_prefill(link: Option<&PendingLink>, url: &str) -> String {
    let host = Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned));
    let source = link
        .and_then(|link| link.needed.request.source.desktop_id.as_ref())
        .map(ToString::to_string);
    serde_json::json!({ "domain": host, "sourceApp": source }).to_string()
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
/// host started while a route can end on the picker (decision 2), and
/// close the picker when the screen locks.
pub(crate) fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    vec![
        tokio::spawn(ready::keep_ready(ctx.clone())),
        tokio::spawn(ready::watch_shell(ctx.clone())),
        tokio::spawn(close_on_lock(ctx.clone())),
    ]
}

/// PKS-07: a picker pending when the screen locks, or on a screen already
/// locked when this starts, is put away, and its link waits for the unlock.
async fn close_on_lock(ctx: ServiceContext) {
    let mut locked = ctx.platform().lock.locked();
    loop {
        if *locked.borrow_and_update() {
            put_away(&ctx).await;
        }
        if locked.changed().await.is_err() {
            return;
        }
    }
}

/// Take the pending request off the screen: its link is held, then the host
/// closes it.
///
/// # Remarks
///
/// The link is held before the host is called, so an unlock during a slow
/// close finds it. A screen that unlocked before it could be held gets its
/// picker back at once. An older request this one replaced before reaching a
/// screen may still be shown, so it is closed too (PICK-27).
async fn put_away(ctx: &ServiceContext) {
    let Some(pending) = ctx.picker().pending.take_current() else {
        return;
    };
    close_replaced(ctx, &pending.id);
    let unheld = pending
        .link
        .and_then(|link| hold_if_locked(ctx, link, |_| true, |link, _| link));
    {
        let _turn = ctx.picker().turn.lock().await;
        if let Err(error) = host::close_picker(ctx, &pending.id).await {
            tracing::warn!(%error, "cannot close the picker");
        }
    }
    if let Some(link) = unheld
        && let Err(error) = show_link(ctx, link).await
    {
        tracing::warn!(%error, "cannot show the picker again");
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
