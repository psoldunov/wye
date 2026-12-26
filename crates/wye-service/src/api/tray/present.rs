//! Showing the `StatusNotifierItem`: it runs while the menu is visible
//! (TRAY-04) and no external tray host registered, from the moment the
//! service starts; it follows every `Tray` change and carries out what is
//! chosen.

use std::sync::Arc;

use futures_lite::StreamExt as _;
use tokio::sync::broadcast::error::RecvError;
use wye_api::json;
use wye_api::names::{INTERFACE, OBJECT_PATH};
use wye_api::tray::TrayMenu;
use wye_core::tray::ids::OPEN_CLIPBOARD;
use zbus::fdo::{PropertiesChanged, PropertiesChangedStream, PropertiesProxy};
use zbus::proxy::CacheProperties;

use crate::context::ServiceContext;
use crate::platform::{StatusNotifier, TrayEvent};

/// The `Tray` property's name.
const TRAY_PROPERTY: &str = "Tray";

/// Keeps the item in step with `ctx` until the service stops. The next sync
/// responds to a host arriving or leaving and refreshes the clipboard on
/// `AboutToShow` (TRAY-10).
pub(crate) async fn present(ctx: ServiceContext) {
    let sni = Arc::clone(&ctx.platform().sni);
    let mut events = sni.events();
    let mut hosts = ctx.tray().hosts.subscribe();
    let mut changes = tray_changes(&ctx).await;
    let mut shown: Option<TrayMenu> = None;
    let mut republish = false;
    let mut carried: Option<TrayMenu> = None;
    loop {
        shown = sync(&ctx, sni.as_ref(), shown, carried.take(), republish).await;
        republish = false;
        ctx.tray().set_sni_shown(shown.is_some());
        tokio::select! {
            alive = hosts.changed() => {
                if alive.is_err() {
                    return;
                }
            }
            menu = next_tray_change(&mut changes) => carried = menu,
            event = events.recv() => match event {
                Ok(TrayEvent::Activated(id)) => {
                    if let Err(error) = super::activate_tray_item(&ctx, &id).await {
                        tracing::warn!(%error, id, "the tray item failed");
                    }
                    republish = true;
                }
                Ok(TrayEvent::AboutToShow) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            },
        }
    }
}

/// Show, update or hide the item `sni` for `carried` or the current menu
/// of `ctx`. Returns the menu now displayed, previously `shown`.
/// TRAY-10: a carried menu can predate an `AboutToShow` refresh, so its
/// clipboard entry is refreshed before display.
///
/// `republish` shows the menu again even when it equals what is shown. After
/// an item was chosen the menu host may display it differently from the
/// model: Plasma checks a clicked radio item itself, and a Shift- or
/// Ctrl-click leaves the primary unchanged (TRAY-20), so the model is the
/// same and, unpublished, the host would keep several radios checked. Showing
/// it again makes the item send what is really checked (TRAY-11).
async fn sync(
    ctx: &ServiceContext,
    sni: &dyn StatusNotifier,
    shown: Option<TrayMenu>,
    carried: Option<TrayMenu>,
    republish: bool,
) -> Option<TrayMenu> {
    let from_signal = carried.is_some();
    let built = match carried {
        Some(menu) => Ok(menu),
        None => super::build(ctx).await,
    };
    let menu = match built {
        Ok(menu) => menu,
        Err(error) => {
            tracing::warn!(%error, "cannot build the tray menu");
            return shown;
        }
    };
    if !menu.visible || ctx.tray().hosts.any() {
        if shown.is_some() {
            sni.hide().await;
        }
        return None;
    }
    let menu = if from_signal && menu.items.iter().any(|item| item.id == OPEN_CLIPBOARD) {
        let enabled = super::clipboard_has_url(ctx).await;
        TrayMenu {
            items: menu
                .items
                .into_iter()
                .map(|item| {
                    if item.id == OPEN_CLIPBOARD {
                        wye_api::tray::TrayItem { enabled, ..item }
                    } else {
                        item
                    }
                })
                .collect(),
            ..menu
        }
    } else {
        menu
    };
    if !republish && shown.as_ref() == Some(&menu) {
        return shown;
    }
    match sni.show(&menu).await {
        Ok(()) => Some(menu),
        Err(error) => {
            tracing::info!(%error, "no tray item");
            None
        }
    }
}

/// `PropertiesChanged` of the service's own `dev.soldunov.wye1`: every topic
/// announces `Tray` changes there, so following it keeps the item in step
/// without each topic knowing about the tray. `None` when the service `ctx` is
/// not on a bus.
async fn tray_changes(ctx: &ServiceContext) -> Option<PropertiesChangedStream> {
    let connection = ctx.connection()?;
    let own = connection.unique_name()?.to_owned();
    let proxy = PropertiesProxy::builder(connection)
        .destination(own)
        .ok()?
        .path(OBJECT_PATH)
        .ok()?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .inspect_err(|error| tracing::warn!(%error, "cannot follow the Tray property"))
        .ok()?;
    proxy
        .receive_properties_changed()
        .await
        .inspect_err(|error| tracing::warn!(%error, "cannot follow the Tray property"))
        .ok()
}

/// Resolves on the next change of `Tray` in `changes`, with the menu the
/// signal carries, if it carries one; never without a stream.
async fn next_tray_change(changes: &mut Option<PropertiesChangedStream>) -> Option<TrayMenu> {
    let Some(stream) = changes.as_mut() else {
        return std::future::pending().await;
    };
    while let Some(signal) = stream.next().await {
        if is_tray_change(&signal) {
            return carried_menu(&signal);
        }
    }
    *changes = None;
    std::future::pending().await
}

/// The new `Tray` value `signal` carries; `None` when it only invalidates the
/// property or the value cannot be read.
fn carried_menu(signal: &PropertiesChanged) -> Option<TrayMenu> {
    let args = signal.args().ok()?;
    let value = args.changed_properties().get(TRAY_PROPERTY)?;
    let text = <&str>::try_from(value).ok()?;
    json::decode(TRAY_PROPERTY, text).ok()
}

/// Whether `signal` says `Tray` changed.
fn is_tray_change(signal: &PropertiesChanged) -> bool {
    signal.args().is_ok_and(|args| {
        args.interface_name().as_str() == INTERFACE
            && (args.changed_properties().contains_key(TRAY_PROPERTY)
                || args.invalidated_properties().contains(&TRAY_PROPERTY))
    })
}

#[cfg(test)]
mod tests {
    use wye_api::tray::{TrayItem, TrayItemKind};

    use super::*;
    use crate::platform::fake::FakePlatform;

    /// TRAY-10: displaying a queued menu keeps the result of a fresher clipboard read.
    #[tokio::test]
    async fn tray10_a_queued_menu_preserves_the_fresh_clipboard_read() {
        let fake = FakePlatform::default();
        let ctx = ServiceContext::new(fake.platform());
        let queued = TrayMenu {
            visible: true,
            items: vec![TrayItem {
                id: OPEN_CLIPBOARD.to_owned(),
                kind: TrayItemKind::Action,
                label: "Open URL from Clipboard".to_owned(),
                icon: None,
                shortcut: None,
                chord: None,
                enabled: false,
                checked: false,
                children: Vec::new(),
            }],
            ..TrayMenu::default()
        };
        fake.clipboard.copy("https://example.com/");
        let refreshed = TrayMenu {
            items: vec![TrayItem {
                enabled: true,
                ..queued.items[0].clone()
            }],
            ..queued.clone()
        };
        fake.sni
            .show(&refreshed)
            .await
            .expect("AboutToShow refresh");

        let _ = sync(
            &ctx,
            fake.sni.as_ref(),
            Some(refreshed.clone()),
            Some(queued),
            false,
        )
        .await;
        assert_eq!(fake.sni.shown(), Some(refreshed));
        assert_eq!(fake.sni.calls().len(), 1);
    }
}
