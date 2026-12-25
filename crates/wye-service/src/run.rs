//! Running one service process: connect, serve, take the name, wait.
//!
//! Single instance (DEF-04): the name is requested with `DoNotQueue`; when
//! another process owns it, [`run`] fails with [`AlreadyRunning`] and `wye
//! service` exits with [`wye_api::names::ALREADY_RUNNING_EXIT`], which
//! `wye.service` lists in `RestartPreventExitStatus=`.

use std::sync::Arc;

use anyhow::Context as _;
use futures_lite::StreamExt as _;
use tokio::task::JoinHandle;
use wye_api::names::BUS_NAME;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};

pub use crate::api::link::Environment;
use crate::context::ServiceContext;
use crate::platform::{Platform, session};
use crate::{api, bus, watch};

/// Another process already owns [`BUS_NAME`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("another Wye service already owns {BUS_NAME}")]
pub struct AlreadyRunning;

/// Whether `error` means another service is already running, so the caller
/// exits with [`wye_api::names::ALREADY_RUNNING_EXIT`].
#[must_use]
pub fn is_already_running(error: &anyhow::Error) -> bool {
    error.downcast_ref::<AlreadyRunning>().is_some()
}

/// How `wye service` was started.
#[derive(Debug, Clone, Default)]
pub struct ServiceOptions {
    /// Integrations to use instead of detecting the session's; tests pass
    /// fakes here.
    pub platform: Option<Platform>,
}

/// Run on the session bus until SIGINT, SIGTERM or `Quit`.
///
/// The name is claimed before the session is asked anything slow (DEF-04):
/// a link that started the service through bus activation is answered as
/// soon as the objects are served. The session probes and the shortcuts
/// portal are detected afterwards, each within a deadline
/// ([`session::probes`], [`session::shortcuts`]).
///
/// A second service is refused before it claims the name or starts
/// anything: it has nothing useful to do. Its objects are served from the
/// start ([`bus::connect`]), on a unique name nobody calls, and the session's
/// integrations replace the unavailable ones once the connection exists.
///
/// # Errors
///
/// When the session bus is unreachable, [`AlreadyRunning`] when another
/// service owns the name, or when the signal handlers cannot be installed.
pub async fn run(options: ServiceOptions) -> anyhow::Result<()> {
    let detect = options.platform.is_none();
    let ctx = ServiceContext::new(options.platform.unwrap_or_else(Platform::unavailable));
    ctx.set_probes_ready(!detect);
    let builder =
        zbus::connection::Builder::session().context("cannot connect to the session bus")?;
    let connection = connect(builder, &ctx).await?;
    refuse_if_owned(&connection).await?;
    if detect {
        let base = session::base(&connection);
        ctx.update_platform(|_| base);
    }
    claim_name(&connection).await?;
    tracing::info!("serving {BUS_NAME}");
    let watchers = if detect {
        Box::pin(detect_then_spawn(&connection, &ctx)).await
    } else {
        spawn_tasks(&ctx)
    };

    wait_for_shutdown(&ctx, &connection).await?;
    tracing::info!("shutting down");
    for watcher in watchers {
        watcher.abort();
    }
    Ok(())
}

/// Connect `builder` with the objects of `ctx` served, take the name, then
/// start the watchers; returns the connection and the watchers' tasks.
///
/// Split from [`run`] so tests can run the service on a private bus.
///
/// # Errors
///
/// When the bus cannot be reached, or [`AlreadyRunning`].
pub async fn start(
    builder: zbus::connection::Builder<'_>,
    ctx: &ServiceContext,
) -> anyhow::Result<(zbus::Connection, Vec<JoinHandle<()>>)> {
    let connection = connect(builder, ctx).await?;
    claim_name(&connection).await?;
    Ok((connection, spawn_tasks(ctx)))
}

/// [`bus::connect`]: `builder` connected, with the objects of `ctx` served.
///
/// # Errors
///
/// When the bus cannot be reached.
async fn connect(
    builder: zbus::connection::Builder<'_>,
    ctx: &ServiceContext,
) -> anyhow::Result<zbus::Connection> {
    bus::connect(builder, ctx)
        .await
        .context("cannot connect to the bus and serve the D-Bus objects")
}

/// Every background task, the global-shortcut listener included.
fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    spawn_session_tasks(ctx)
        .into_iter()
        .chain(api::shortcuts::spawn_tasks(ctx))
        .collect()
}

/// The background tasks that follow the session probes.
fn spawn_session_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    std::iter::once(watch::spawn(ctx))
        .chain(api::default_browser::spawn_tasks(ctx))
        .chain(api::clipboard::spawn_tasks(ctx))
        .chain(api::link::spawn_tasks(ctx))
        .chain(api::tray::spawn_tasks(ctx))
        .chain(api::inventory::spawn_tasks(ctx))
        .chain(api::scripts::spawn_tasks(ctx))
        .collect()
}

/// Detect the session probes on `connection` for the service `ctx`, then
/// start the tasks that subscribe to them; the shortcuts portal follows in
/// the background, with its listener.
async fn detect_then_spawn(
    connection: &zbus::Connection,
    ctx: &ServiceContext,
) -> Vec<JoinHandle<()>> {
    let config = Environment::from_env()
        .inspect_err(
            |error| tracing::warn!(%error, "no configuration file for the preferred shortcuts"),
        )
        .ok()
        .map(|environment| environment.config);
    let reports = ctx.platform().kwin_reports.clone();
    let probes = Box::pin(session::probes(connection, &reports, |lock| {
        ctx.update_platform(|platform| Platform {
            lock: Arc::clone(lock),
            ..platform.clone()
        });
    }))
    .await;
    let shell = probes
        .shell_helper()
        .map(|helper| tokio::spawn(announce_shell(ctx.clone(), helper.presence())));
    ctx.update_platform(|platform| probes.apply(platform));
    ctx.set_probes_ready(true);
    let shortcuts = {
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let shortcuts = session::shortcuts(config.as_deref()).await;
            ctx.update_platform(|platform| Platform {
                shortcuts,
                ..platform.clone()
            });
            let _listeners = AbortOnDrop(api::shortcuts::spawn_tasks(&ctx));
            std::future::pending::<()>().await;
        })
    };
    spawn_session_tasks(ctx)
        .into_iter()
        .chain(std::iter::once(shortcuts))
        .chain(shell)
        .collect()
}

/// Announce `Status` of the service `ctx` each time `presence` says the
/// GNOME Shell helper came or went: the capabilities it reports follow it.
async fn announce_shell(ctx: ServiceContext, mut presence: tokio::sync::watch::Receiver<bool>) {
    while presence.changed().await.is_ok() {
        api::config::effects::changed(&ctx, bus::Property::Status);
    }
}

/// Aborts its tasks when dropped.
struct AbortOnDrop(Vec<JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

/// Route links with the files `environment` names instead of the session's
/// (tests point this at temporary directories).
pub fn use_environment(ctx: &ServiceContext, environment: Environment) {
    ctx.set_environment(environment);
}

/// Ask for [`BUS_NAME`]; refuse to run beside another service.
///
/// # Errors
///
/// [`AlreadyRunning`] when the name is taken, or the bus's own error.
pub async fn claim_name(connection: &zbus::Connection) -> anyhow::Result<()> {
    let reply = connection
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into())
        .await;
    match reply {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(()),
        Ok(RequestNameReply::InQueue | RequestNameReply::Exists) | Err(zbus::Error::NameTaken) => {
            Err(AlreadyRunning.into())
        }
        Err(error) => Err(anyhow::Error::new(error).context("cannot request the bus name")),
    }
}

async fn refuse_if_owned(connection: &zbus::Connection) -> anyhow::Result<()> {
    let bus = DBusProxy::new(connection)
        .await
        .context("cannot talk to the bus daemon")?;
    let name = BUS_NAME.try_into().context("the bus name is invalid")?;
    match bus.name_has_owner(name).await {
        Ok(true) => Err(AlreadyRunning.into()),
        // An unanswerable bus is the connection's problem, not a second
        // service's; requesting the name will tell.
        Ok(false) | Err(_) => Ok(()),
    }
}

/// Wait for SIGINT, SIGTERM, [`ServiceContext::request_shutdown`], or the
/// loss of the bus name or the bus itself: a service nobody can reach has
/// nothing left to do, and the next link starts a new one.
async fn wait_for_shutdown(
    ctx: &ServiceContext,
    connection: &zbus::Connection,
) -> anyhow::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut term = signal(SignalKind::terminate()).context("cannot listen for SIGTERM")?;
    let mut int = signal(SignalKind::interrupt()).context("cannot listen for SIGINT")?;
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
        () = ctx.until_shutdown() => tracing::info!("quit requested"),
        () = until_unreachable(connection) => tracing::info!("lost the bus or the bus name"),
    }
    Ok(())
}

/// Resolves when [`BUS_NAME`] is lost or the connection closes.
async fn until_unreachable(connection: &zbus::Connection) {
    let lost = async {
        let bus = DBusProxy::new(connection).await?;
        let mut lost = bus.receive_name_lost().await?;
        while let Some(signal) = lost.next().await {
            if signal.args().is_ok_and(|args| args.name() == BUS_NAME) {
                break;
            }
        }
        Ok::<_, zbus::Error>(())
    };
    if let Err(error) = lost.await {
        tracing::warn!(%error, "cannot watch the bus name");
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_already_running_error_survives_the_anyhow_wrapper() {
        let error: anyhow::Error = AlreadyRunning.into();
        assert!(is_already_running(&error));
        assert!(is_already_running(&error.context("starting the service")));
        assert!(!is_already_running(&anyhow::anyhow!("no session bus")));
    }
}
