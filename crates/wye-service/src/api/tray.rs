//! The tray: the `Tray` property, `ActivateTrayItem`, the
//! `StatusNotifierItem` that is Wye's tray on every desktop, and
//! `RegisterTray` for external tray hosts (TRAY-01 to TRAY-20, ONB-11,
//! decision 8).
//!
//! One model, `wye_core::tray::TrayMenu`, built from the configuration, the
//! installed apps, the clipboard, the default-browser state and the history,
//! feeds every surface: the SNI tray, the `wye-ui` popup and any external
//! host. They send back the chosen item's ID; [`activate_tray_item`] does
//! the rest.

mod action;
mod dto;
mod hosts;
mod present;

use std::collections::HashMap;
use std::str::FromStr as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::task::JoinHandle;
use wye_api::Error;
use wye_api::actions::{Reopen, TrayHost};
use wye_api::json;
use wye_api::tray::TrayMenu;
use wye_core::config::HeldKeys;
use wye_core::tray::{self as model, PrimaryChoice, RecentLink, TrayStatus};
use wye_core::{Modifier, Modifiers, Target};
use wye_desktop::launch::Activation;

use self::action::{HELP_URL, TrayAction};
use self::hosts::Hosts;
use super::{Caller, Result};
use crate::context::ServiceContext;

/// Time allowed to read clipboard text for a tray menu (TRAY-10).
const CLIPBOARD_PATIENCE: Duration = Duration::from_secs(1);

/// What this topic keeps between calls.
#[derive(Debug, Default)]
pub struct State {
    /// External tray hosts that registered (decision 8).
    hosts: Hosts,
    /// The `StatusNotifierItem` is shown.
    sni_shown: AtomicBool,
    dirty: tokio::sync::Notify,
}

impl State {
    fn set_sni_shown(&self, shown: bool) {
        self.sni_shown.store(shown, Ordering::Relaxed);
    }
}

/// Schedule a fresh tray property for `ctx`. One dirty notification is
/// enough while a publication is already running (TRAY-04, TRAY-15).
pub(crate) fn changed(ctx: &ServiceContext) {
    ctx.tray().dirty.notify_one();
}

/// Run `emit` for each dirty tray notification in `ctx`, serializing the
/// builds so an older menu cannot overtake a newer one (TRAY-04, TRAY-11).
async fn publish<F>(ctx: &ServiceContext, mut emit: impl FnMut() -> F)
where
    F: Future<Output = zbus::Result<()>>,
{
    loop {
        ctx.tray().dirty.notified().await;
        if let Err(error) = emit().await {
            tracing::debug!(%error, "cannot announce a tray change");
        }
    }
}

/// Start the tray publisher and `StatusNotifierItem` presenter of `ctx`.
pub(crate) fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    vec![
        tokio::spawn({
            let ctx = ctx.clone();
            async move {
                publish(&ctx, || {
                    crate::bus::property_changed(&ctx, crate::bus::Property::Tray)
                })
                .await;
            }
        }),
        tokio::spawn(present::present(ctx.clone())),
    ]
}

/// TRAY-05: whether the user can see Wye's tray icon now, in a registered
/// tray host or as the `StatusNotifierItem` of the service `ctx` while a tray
/// host draws it. `Activate` opens Settings when not, so the user can always
/// get back in.
pub(crate) async fn icon_on_screen(ctx: &ServiceContext) -> bool {
    let visible = match super::config::current(ctx).await {
        Ok(current) => current.config.general.show_tray_icon,
        Err(_) => return false,
    };
    if !visible {
        return false;
    }
    ctx.tray().hosts.any() || sni_on_screen(ctx).await
}

/// Whether the `StatusNotifierItem` of the service `ctx` is published and a
/// tray host draws it; publishing alone also works without a host.
async fn sni_on_screen(ctx: &ServiceContext) -> bool {
    ctx.tray().sni_shown.load(Ordering::Relaxed) && ctx.platform().sni.hosted().await
}

/// DLG-ABT-02: how the tray icon of the service `ctx` is shown now, for the
/// troubleshooting report.
pub(crate) async fn mechanism(ctx: &ServiceContext) -> String {
    let visible = super::config::current(ctx)
        .await
        .is_ok_and(|current| current.config.general.show_tray_icon);
    if !visible {
        return "hidden (the tray icon is turned off)".to_owned();
    }
    if ctx.tray().hosts.any() {
        return "an external tray host (RegisterTray)".to_owned();
    }
    match ctx.platform().sni.mechanism() {
        Some(sni) if sni_on_screen(ctx).await => sni.to_owned(),
        Some(sni) => format!("{sni}, not shown"),
        None => "unavailable".to_owned(),
    }
}

/// The `Tray` property as JSON.
///
/// # Errors
///
/// When the configuration or the installed apps cannot be read.
pub async fn tray_json(ctx: &ServiceContext) -> Result<String> {
    json::encode(&build(ctx).await?)
}

/// The menu of `ctx` as it is now (TRAY-02 to TRAY-18).
///
/// # Errors
///
/// As [`menu_with`].
async fn build(ctx: &ServiceContext) -> Result<TrayMenu> {
    let status = async {
        TrayStatus {
            clipboard_has_url: clipboard_has_url(ctx).await,
            wye_is_default: default_settled(ctx).await,
            recent: recent(ctx).await,
        }
    };
    Ok(dto::menu(&menu_with(ctx, status).await?))
}

/// The core menu from the configuration and apps of `ctx` and from `status`,
/// which is awaited only once those are read.
///
/// # Errors
///
/// When the configuration or the installed apps cannot be read.
async fn menu_with(
    ctx: &ServiceContext,
    status: impl Future<Output = TrayStatus>,
) -> Result<model::TrayMenu> {
    let environment = ctx.environment()?;
    let config = super::config::current(ctx).await?;
    let inventory = super::inventory::current(ctx).await?;
    let catalog = super::inventory::targets::catalog(
        &inventory.inventory,
        &environment.xdg.locale,
        &config.config,
        config.pipeline.services(),
    );
    Ok(model::TrayMenu::build(
        &config.config,
        &catalog,
        &status.await,
    ))
}

/// TRAY-10: whether the clipboard of `ctx` holds a URL. An unreadable or
/// unresponsive clipboard counts as empty.
async fn clipboard_has_url(ctx: &ServiceContext) -> bool {
    match tokio::time::timeout(CLIPBOARD_PATIENCE, super::clipboard::clipboard_has_url(ctx)).await {
        Ok(Ok(has_url)) => has_url,
        Ok(Err(error)) => {
            tracing::debug!(%error, "clipboard unknown for the tray");
            false
        }
        Err(error) => {
            tracing::debug!(%error, "clipboard read timed out for the tray");
            false
        }
    }
}

/// TRAY-18, ONB-11: Wye is the default, or the user chose to keep the app
/// that is ("Keep <App>"); either way the tray has nothing to warn about.
async fn default_settled(ctx: &ServiceContext) -> bool {
    let state = super::state::load(ctx)
        .await
        .inspect_err(|error| tracing::debug!(%error, "no kept default for the tray"))
        .unwrap_or_default();
    let status = super::default_browser::status(ctx, &state).await;
    status.is_default || status.kept_current
}

/// TRAY-15: the newest history entries of the service `ctx`, newest first;
/// none while history is off or unreadable.
async fn recent(ctx: &ServiceContext) -> Vec<RecentLink> {
    super::history::newest(ctx, model::RECENT_LIMIT)
        .await
        .inspect_err(|error| tracing::debug!(%error, "no recent links for the tray"))
        .unwrap_or_default()
        .into_iter()
        .map(|(id, url)| RecentLink {
            id: id.to_string(),
            url,
        })
        .collect()
}

/// `dev.soldunov.wye1.RegisterTray` ([`wye_api::actions::TrayHost`]): the
/// caller shows the tray itself, so the `StatusNotifierItem` goes away until
/// the caller unregisters as often as it registered, or its connection goes
/// away.
///
/// # Errors
///
/// `InvalidArgs` for an unknown kind or a caller without a bus name;
/// `Failed` when the service is not on a bus.
#[allow(
    clippy::unused_async,
    reason = "the bus layer awaits every topic function; the watch runs in its own task"
)]
pub async fn register_tray(ctx: &ServiceContext, caller: &Caller, kind: &str) -> Result<()> {
    let kind = TrayHost::from_str(kind).map_err(|error| Error::invalid_args(error.to_string()))?;
    let sender = caller
        .sender
        .clone()
        .ok_or_else(|| Error::invalid_args("RegisterTray needs a bus connection"))?;
    let connection = ctx
        .connection()
        .cloned()
        .ok_or_else(|| Error::failed("the service is not on a bus"))?;
    tracing::info!(host = sender, kind = kind.as_str(), "tray host registered");
    if !ctx.tray().hosts.insert(&sender) {
        // Watched already: another host instance on the same connection.
        return Ok(());
    }
    let ctx = ctx.clone();
    tokio::spawn(async move {
        hosts::until_gone(&connection, &sender).await;
        tracing::info!(host = sender, "tray host left");
        ctx.tray().hosts.forget(&sender);
    });
    Ok(())
}

/// `dev.soldunov.wye1.UnregisterTray`: one of the caller's registrations
/// ends (a host instance was removed or disabled). When it was the last,
/// the `StatusNotifierItem` comes back at once.
/// Unregistering a caller that never registered changes nothing.
///
/// # Errors
///
/// `InvalidArgs` for a caller without a bus name.
#[allow(
    clippy::unused_async,
    reason = "the bus layer awaits every topic function; this one has nothing to await"
)]
pub async fn unregister_tray(ctx: &ServiceContext, caller: &Caller) -> Result<()> {
    let sender = caller
        .sender
        .as_deref()
        .ok_or_else(|| Error::invalid_args("UnregisterTray needs a bus connection"))?;
    if ctx.tray().hosts.remove(sender) {
        tracing::info!(host = sender, "tray host unregistered");
    } else {
        tracing::debug!(
            host = sender,
            "a registration ended; the host still shows the tray"
        );
    }
    Ok(())
}

/// `dev.soldunov.wye1.ActivateTrayItem`: carry out the tray item `id`
/// (01-tray-menu.md menu layout).
///
/// # Errors
///
/// `InvalidArgs` for an ID that names no choosable item; otherwise the
/// error of the call the item makes.
pub async fn activate_tray_item(ctx: &ServiceContext, id: &str) -> Result<()> {
    activate(ctx, id, None).await
}

/// `dev.soldunov.wye1.ActivateTrayItemHeld`: [`activate_tray_item`] for a
/// host that saw the click, with the modifiers named in `held` (TRAY-20).
///
/// # Errors
///
/// `InvalidArgs` for a name that is no modifier, and [`activate_tray_item`]'s.
pub async fn activate_tray_item_held(
    ctx: &ServiceContext,
    id: &str,
    held: &[String],
) -> Result<()> {
    let held = held
        .iter()
        .map(|name| Modifier::from_str(name))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| Error::invalid_args(error.to_string()))?;
    activate(ctx, id, Some(Modifiers::from_slice(&held))).await
}

/// Carry out the tray item `id`; `clicked` holds the modifiers the host saw
/// on the click, `None` when it carried none.
///
/// # Errors
///
/// [`activate_tray_item`]'s.
async fn activate(ctx: &ServiceContext, id: &str, clicked: Option<Modifiers>) -> Result<()> {
    let nobody = Caller { sender: None };
    match TrayAction::parse(id)? {
        TrayAction::MakeDefault => super::default_browser::make_default(ctx).await,
        TrayAction::OpenClipboard => super::clipboard::open_clipboard(ctx, &nobody, false).await,
        TrayAction::Primary(id) => choose_primary(ctx, &id, clicked).await,
        TrayAction::Show(window) => super::windows::show_window(ctx, window.as_str(), "").await,
        TrayAction::Recent(entry) => {
            super::history::reopen_history_entry(ctx, entry, Reopen::Picker.as_str()).await
        }
        TrayAction::Rescan => super::inventory::rescan(ctx).await,
        TrayAction::Help => super::link::open_link(ctx, &nobody, HELP_URL, &HashMap::new()).await,
        TrayAction::Quit => super::windows::quit(ctx).await,
    }
}

/// A radio item of the "Primary Browser" group: its target becomes the
/// primary browser (TRAY-11), or opens without a link while Ctrl or Shift
/// is held, leaving the primary browser as it is (TRAY-20). `clicked` says
/// which were held when the host knows; otherwise (a `DBusMenu` click
/// carries none) the probe asks the session, alongside reading the menu,
/// before a key released right after the click is gone. The item `id` names
/// its target, so one from a menu drawn before the list changed is refused,
/// never read as another browser.
///
/// # Errors
///
/// `NotFound` when the menu no longer offers `id`; otherwise the error of the
/// call the choice makes.
async fn choose_primary(ctx: &ServiceContext, id: &str, clicked: Option<Modifiers>) -> Result<()> {
    let probe = async {
        match clicked {
            Some(held) => held,
            None => held_for_choice(ctx).await,
        }
    };
    let (held, menu) = tokio::join!(probe, primary_menu(ctx));
    let choice = menu?
        .primary_choice(id, held)
        .ok_or_else(|| Error::NotFound(format!("no primary-browser item {id:?}")))?;
    match choice {
        PrimaryChoice::SetPrimary(target) => {
            super::config::set_primary(ctx, &json::encode(&target)?).await
        }
        PrimaryChoice::Open(target) => start(ctx, target).await,
        PrimaryChoice::Nothing => {
            tracing::info!(id, %held, "the Picker has nothing to open");
            Ok(())
        }
    }
}

/// The modifiers the session holds for a click on a primary-browser item of
/// the service `ctx` that carried none (TRAY-20): none while `advanced.held-keys` is `off`, so every click
/// sets the primary browser and nothing is probed (ADV-11).
async fn held_for_choice(ctx: &ServiceContext) -> Modifiers {
    let probing = super::config::current(ctx)
        .await
        .is_ok_and(|current| current.config.advanced.held_keys == HeldKeys::Auto);
    if probing {
        super::link::held_modifiers(ctx).await
    } else {
        Modifiers::NONE
    }
}

/// The menu as far as the "Primary Browser" group goes: the items and their
/// targets, without reading the clipboard or the history of `ctx`.
///
/// # Errors
///
/// As [`menu_with`].
async fn primary_menu(ctx: &ServiceContext) -> Result<model::TrayMenu> {
    let status = TrayStatus {
        wye_is_default: true,
        ..TrayStatus::default()
    };
    menu_with(ctx, std::future::ready(status)).await
}

/// TRAY-20: start `target` without a link, as a link's launch would
/// (LAUNCH-06, LAUNCH-07); history records nothing.
async fn start(ctx: &ServiceContext, target: Target) -> Result<()> {
    let plan = super::link::with_snapshot(ctx, move |snapshot| {
        super::link::plan_start(snapshot, &target)
    })
    .await?;
    super::link::open_plan(ctx, plan, &Activation::default()).await
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use futures_lite::future::poll_once;
    use tokio::sync::Notify;

    use super::*;
    use crate::platform::fake::FakePlatform;

    #[tokio::test]
    async fn tray04_tray15_a_burst_coalesces_until_the_publisher_is_idle() {
        let ctx = ServiceContext::new(FakePlatform::default().platform());
        let release_first = Notify::new();
        let completed = Cell::new(0);
        let publisher = publish(&ctx, || async {
            if completed.get() == 0 {
                release_first.notified().await;
            }
            completed.set(completed.get() + 1);
            Ok(())
        });
        tokio::pin!(publisher);

        changed(&ctx);
        assert!(poll_once(&mut publisher).await.is_none());
        assert_eq!(completed.get(), 0, "the first publication is held");
        for _ in 0..8 {
            changed(&ctx);
        }
        release_first.notify_one();

        assert!(poll_once(&mut publisher).await.is_none());
        assert_eq!(
            completed.get(),
            2,
            "the burst coalesces into one follow-up publication before the publisher idles"
        );
        assert!(poll_once(&mut publisher).await.is_none());
        assert_eq!(completed.get(), 2, "the publisher stays idle");
    }
}
