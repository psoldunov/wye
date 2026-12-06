//! Keep the host of the next picker ready when picker routes need it
//! (PICK-25): Qt or GTK, whichever `advanced.frontend` puts first (ADV-12),
//! and none while GNOME Shell owns the picker. Redisplay a pending request
//! elsewhere if its host leaves the bus before answering.

use std::sync::Arc;
use std::time::Duration;

use futures_lite::StreamExt as _;
use tokio::time::Instant;
use wye_api::names::{GNOME_BUS_NAME, GTK_BUS_NAME, UI_BUS_NAME};
use wye_core::Config;
use wye_core::config::Frontend;
use wye_desktop::Inventory;
use zbus::fdo::{self, DBusProxy};
use zbus::names::BusName;

use super::activation::can_end_on_picker;
use super::frontend::Host;
use super::host;
use super::host_left;
use crate::api::link;
use crate::context::ServiceContext;

/// Shortest time between two restarts of a UI host that exited, so one
/// that crashes at start is not restarted in a loop.
const RESTART_GAP: Duration = Duration::from_secs(30);

/// Start the UI host now when needed, then again whenever a host the
/// warm-up keeps ready leaves the bus while it is still needed.
pub(super) async fn keep_ready(ctx: ServiceContext) {
    let Some(connection) = ctx.connection().cloned() else {
        return;
    };
    let changes = async {
        let bus = DBusProxy::new(&connection).await?;
        let qt = bus
            .receive_name_owner_changed_with_args(&[(0, UI_BUS_NAME)])
            .await?;
        let gtk = bus
            .receive_name_owner_changed_with_args(&[(0, GTK_BUS_NAME)])
            .await?;
        Ok::<_, zbus::Error>(qt.or(gtk))
    };
    let mut changes = match changes.await {
        Ok(changes) => changes,
        Err(error) => {
            tracing::info!(%error, "cannot follow the UI host; it starts with the next picker");
            return;
        }
    };
    if let Some(frontend) = needed_frontend(&ctx).await {
        activate_warm_host(&ctx, frontend).await;
    }
    let mut last: Option<Instant> = None;
    while let Some(change) = changes.next().await {
        let Ok(args) = change.args() else {
            continue;
        };
        if args.new_owner().is_some() {
            continue;
        }
        let Some(frontend) = needed_frontend(&ctx).await else {
            continue;
        };
        if !host::rewarms(&ctx, frontend, args.name().as_str()).await {
            continue;
        }
        if let Some(last) = last {
            tokio::time::sleep(RESTART_GAP.saturating_sub(last.elapsed())).await;
        }
        last = Some(Instant::now());
        activate_warm_host(&ctx, frontend).await;
    }
}

/// Watch the picker hosts of `ctx` and redisplay a departed owner's request
/// through [`host_left`], including departures before startup finished
/// (ADV-12, DEF-04).
pub(super) async fn watch_hosts(ctx: ServiceContext) {
    let Some(connection) = ctx.connection().cloned() else {
        return;
    };
    let changes = async {
        let bus = DBusProxy::new(&connection).await?;
        let shell = bus
            .receive_name_owner_changed_with_args(&[(0, GNOME_BUS_NAME)])
            .await?;
        let gtk = bus
            .receive_name_owner_changed_with_args(&[(0, GTK_BUS_NAME)])
            .await?;
        let qt = bus
            .receive_name_owner_changed_with_args(&[(0, UI_BUS_NAME)])
            .await?;
        Ok::<_, zbus::Error>((bus, shell.or(gtk).or(qt)))
    };
    let (bus, mut changes) = match changes.await {
        Ok(changes) => changes,
        Err(error) => {
            tracing::warn!(%error, "cannot watch picker host departures");
            return;
        }
    };
    reconcile_shown_owner(&ctx, &bus).await;
    while let Some(change) = changes.next().await {
        let Ok(args) = change.args() else {
            continue;
        };
        let Some(owner) = args.old_owner().as_ref() else {
            continue;
        };
        let host = match args.name().as_str() {
            GNOME_BUS_NAME => Host::Shell,
            GTK_BUS_NAME => Host::Gtk,
            UI_BUS_NAME => Host::Qt,
            _ => continue,
        };
        host_left(&ctx, host, owner.as_str()).await;
    }
}

/// Checks the shown request of `ctx` against the current owner reported by
/// `bus` after the subscriptions are armed. The delivery turn lets a
/// `ShowPicker` already in flight settle before the snapshot (ADV-12).
async fn reconcile_shown_owner(ctx: &ServiceContext, bus: &DBusProxy<'_>) {
    let shown = {
        let _turn = ctx.picker().turn.lock().await;
        ctx.picker().pending.current().and_then(|pending| {
            pending
                .answerer
                .filter(|(host, _)| pending.shown_on == Some(*host))
        })
    };
    let Some((host, owner)) = shown else {
        return;
    };
    let name = match BusName::try_from(host.bus_name()) {
        Ok(name) => name,
        Err(error) => {
            tracing::warn!(%error, "invalid picker host bus name");
            return;
        }
    };
    match tokio::time::timeout(
        crate::platform::session::PROBE_DEADLINE,
        bus.get_name_owner(name),
    )
    .await
    {
        Ok(Ok(current)) if current.as_str() == owner => {}
        Ok(Ok(_) | Err(fdo::Error::NameHasNoOwner(_))) => host_left(ctx, host, &owner).await,
        Ok(Err(error)) => tracing::warn!(%error, "cannot check the shown picker's owner"),
        Err(error) => tracing::warn!(%error, "checking the shown picker's owner timed out"),
    }
}

/// A configuration change from `before` to `after`: start the host of the
/// next picker when the picker just became reachable, or when
/// `advanced.frontend` changed (ADV-12). A host already running stays, with
/// any window it shows.
pub(crate) fn config_changed(ctx: &ServiceContext, before: Option<&Config>, after: &Config) {
    if ctx.connection().is_none() {
        return;
    }
    let (ctx, before, after) = (ctx.clone(), before.cloned(), after.clone());
    tokio::spawn(async move {
        let scan = match crate::api::inventory::current(&ctx).await {
            Ok(scan) => scan,
            Err(error) => {
                tracing::warn!(%error, "cannot read the installed apps");
                return;
            }
        };
        let apps = &*scan.inventory;
        let frontend = after.advanced.frontend;
        let was_reachable = before
            .as_ref()
            .is_some_and(|before| can_end_on_picker(before, apps));
        let frontend_changed = before.is_some_and(|before| before.advanced.frontend != frontend);
        if can_end_on_picker(&after, apps) && (!was_reachable || frontend_changed) {
            activate_warm_host(&ctx, frontend).await;
        }
    });
}

/// The installed apps changed from `before` to `after`: start the picker
/// host when a route can end on the picker now and could not before, as
/// when the primary browser was uninstalled (PICK-25).
pub(crate) fn inventory_changed(
    ctx: &ServiceContext,
    before: Arc<Inventory>,
    after: Arc<Inventory>,
) {
    if ctx.connection().is_none() {
        return;
    }
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let newly = link::with_snapshot(&ctx, move |snapshot| {
            let config = snapshot.pipeline.config();
            (can_end_on_picker(config, &*after) && !can_end_on_picker(config, &*before))
                .then_some(config.advanced.frontend)
        })
        .await;
        match newly {
            Ok(Some(frontend)) => activate_warm_host(&ctx, frontend).await,
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "cannot read the configuration"),
        }
    });
}

/// `advanced.frontend` when a route can end on the picker; `None` when no
/// route can, so nothing needs to be ready.
async fn needed_frontend(ctx: &ServiceContext) -> Option<Frontend> {
    let needed = link::with_snapshot(ctx, |snapshot| {
        let config = snapshot.pipeline.config();
        can_end_on_picker(config, &*snapshot.inventory).then_some(config.advanced.frontend)
    })
    .await;
    needed.unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot read the configuration");
        None
    })
}

async fn activate_warm_host(ctx: &ServiceContext, frontend: Frontend) {
    let Some(host) = host::warm_host(ctx, frontend, None).await else {
        return;
    };
    if start(ctx, host).await && host::serves_picker(ctx, host).await {
        return;
    }
    // ADV-12: a host that cannot start, or a GTK host that serves windows
    // only, leaves the picker to the next frontend, which must be ready too.
    if let Some(next) = host::warm_host(ctx, frontend, Some(host)).await {
        start(ctx, next).await;
    }
}

/// Start `host`; whether it runs now.
async fn start(ctx: &ServiceContext, host: Host) -> bool {
    match host::activate(ctx, host).await {
        Ok(()) => true,
        Err(error) => {
            tracing::info!(%error, host = host.label(), "cannot start the UI host ahead of time");
            false
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/support/mod.rs"]
mod support;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use wye_api::names::{BUS_NAME, UI_BUS_NAME};

    use super::{Host, ServiceContext, support, watch_hosts};
    use crate::platform::fake::FakePlatform;
    use support::hosts::{
        URL, answering, cli, fake_ui, gtk_host, shown_count, two, with_frontend, wye,
    };
    use support::{Desktop, PrivateBus, Service, eventually};

    /// PICK-27, ADV-12, DEF-04: a host lost before subscription leaves an answerable picker on GTK.
    #[tokio::test]
    async fn pick27_adv12_def04_watcher_recovers_the_picker_shown_before_it_subscribed() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let desktop = Desktop::new();
        desktop.config(&with_frontend("kde"));
        let fakes = FakePlatform::new();
        let ctx = ServiceContext::new(fakes.platform());
        crate::run::use_environment(&ctx, desktop.environment());
        let connection = crate::bus::connect(bus.builder(), &ctx)
            .await
            .expect("service");
        connection.request_name(BUS_NAME).await.expect("name");
        let service = Service {
            client: bus.connect().await,
            bus,
            ctx,
            desktop,
            fakes,
        };
        let (qt, original) = fake_ui(&service).await;
        let (gtk, fallback) = gtk_host(&service).await;
        wye(&service)
            .await
            .open_link(URL, cli())
            .await
            .expect("routed");
        shown_count(&qt, 1).await;
        eventually("the initial picker delivery to settle", || async {
            service
                .ctx
                .picker()
                .pending
                .current()
                .is_some_and(|pending| pending.shown_on == Some(Host::Qt))
        })
        .await;
        let id = qt.shown().remove(0).0;
        assert!(original.release_name(UI_BUS_NAME).await.expect("released"));

        let watcher = tokio::spawn(watch_hosts(service.ctx.clone()));
        shown_count(&gtk, 1).await;
        assert_eq!(gtk.shown()[0].0, id);
        answering(&fallback)
            .await
            .picker_chose(&id, &two(), HashMap::new())
            .await
            .expect("fallback can answer the original request");
        assert_eq!(
            service.launched(),
            [vec!["fake-two".to_owned(), URL.to_owned()]]
        );
        watcher.abort();
    }
}
