//! Calls to the session's picker and window hosts (ADV-12). The order comes
//! from [`super::frontend`]: a host that is neither running nor installed
//! is skipped, and a picker host that fails hands the request to the next
//! one, so no link is lost. A window host that answers with an error keeps
//! it; only a host that cannot be reached hands a window over. A whole chain
//! of hosts shares one deadline, so the stand-in (PIPE-13) never waits
//! longer than a single host did. A picker request goes to the host's unique
//! bus name, which alone may answer it.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_lite::StreamExt as _;
use tokio::sync::oneshot;
use tokio::time::Instant;
use wye_api::Error;
use wye_api::actions::Window;
use wye_api::names::{GNOME_BUS_NAME, PICKER_HOST_INTERFACE};
use wye_api::proxy::{PickerHost1Proxy, Windows1Proxy};
use wye_core::config::Frontend;
use zbus::DBusError as _;
use zbus::fdo::DBusProxy;
use zbus::names::WellKnownName;

use super::frontend::{self, Host};
use crate::api::link;
use crate::context::ServiceContext;
use crate::platform::gnome_shell;

/// Longest a call to the UI may take, bus activation of a cold `wye-ui`
/// included; also the budget of a whole chain of hosts.
const UI_DEADLINE: Duration = Duration::from_secs(10);

/// Maximum time a best-effort close may spend sending to its exact owner.
const CLOSE_DEADLINE: Duration = Duration::from_secs(1);

/// How long a `ShowPicker` the chain gave up on is still listened for.
// shortcut: a host that shows a request without replying within this keeps that window; have hosts refuse superseded requests if one is seen.
const LATE_REPLY: Duration = Duration::from_secs(60);

/// How long the link held for the unlock (PKS-07) waits for the GNOME Shell
/// picker, which the Shell switches off while the screen is locked.
const SHELL_GRACE: Duration = Duration::from_secs(2);

/// D-Bus errors indicating that a host does not serve the requested method.
const NOT_SERVED: [&str; 3] = [
    "org.freedesktop.DBus.Error.UnknownInterface",
    "org.freedesktop.DBus.Error.UnknownMethod",
    "org.freedesktop.DBus.Error.UnknownObject",
];

/// Whether this is a GNOME Shell session (ADV-12), asked of the bus each
/// time ([`gnome_shell::is_gnome_session`]).
pub(super) async fn is_gnome(ctx: &ServiceContext) -> bool {
    match ctx.connection() {
        Some(connection) => gnome_shell::is_gnome_session(connection).await,
        None => false,
    }
}

/// `advanced.frontend` (ADV-12) from the cached configuration; `auto` when
/// it cannot be read, so a broken file still reaches a picker.
pub(super) async fn configured_frontend(ctx: &ServiceContext) -> Frontend {
    let frontend =
        link::with_snapshot(ctx, |snapshot| snapshot.pipeline.config().advanced.frontend).await;
    frontend.unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot read the frontend setting; using auto");
        Frontend::Auto
    })
}

/// DLG-ABT-02: the picker frontend for the troubleshooting report: the
/// setting, the hosts tried in order, and the first of them running now.
pub(crate) async fn describe(ctx: &ServiceContext) -> String {
    let frontend = configured_frontend(ctx).await;
    let order = frontend::picker_hosts(frontend, is_gnome(ctx).await);
    let running = match ctx.connection() {
        Some(connection) => running_hosts(connection).await,
        None => Vec::new(),
    };
    frontend::describe(frontend, order, &running)
}

async fn picker_hosts(ctx: &ServiceContext) -> &'static [Host] {
    frontend::picker_hosts(configured_frontend(ctx).await, is_gnome(ctx).await)
}

/// PICK-25: whether `bus_name` leaving the bus restarts the warm-up.
pub(super) async fn rewarms(ctx: &ServiceContext, frontend: Frontend, bus_name: &str) -> bool {
    frontend::rewarms(frontend, is_gnome(ctx).await, bus_name)
}

fn connection(ctx: &ServiceContext) -> Result<&zbus::Connection, Error> {
    ctx.connection()
        .ok_or_else(|| Error::Unavailable("the service is not on the session bus".to_owned()))
}

fn bus_name(host: Host) -> Result<WellKnownName<'static>, Error> {
    WellKnownName::try_from(host.bus_name()).map_err(|error| zbus::Error::from(error).into())
}

/// A UI host that cannot be reached (not installed, not activatable, gone)
/// is `Unavailable`; what the UI itself answered stays as it is.
fn unreachable(error: Error) -> Error {
    match error {
        Error::Bus(error) => Error::Unavailable(format!("the UI host cannot be reached: {error}")),
        other => other,
    }
}

/// Whether `error` indicates an older host that lacks the requested method.
fn not_served(error: &Error) -> bool {
    match error {
        Error::Bus(zbus::Error::MethodError(name, _, _)) => NOT_SERVED.contains(&name.as_str()),
        Error::Bus(zbus::Error::FDO(error)) => NOT_SERVED.contains(&error.name().as_str()),
        _ => false,
    }
}

async fn within<T>(
    deadline: Duration,
    what: &str,
    call: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::time::timeout(deadline, call)
        .await
        .map_err(|_| Error::Unavailable(format!("the UI did not answer {what} in time")))?
        .map_err(unreachable)
}

/// What is left of a chain's [`UI_DEADLINE`].
#[derive(Debug, Clone, Copy)]
struct Budget {
    end: Instant,
}

impl Budget {
    fn start() -> Self {
        Self {
            end: Instant::now() + UI_DEADLINE,
        }
    }

    fn left(self) -> Duration {
        self.end.saturating_duration_since(Instant::now())
    }

    /// What a host with others behind it may take.
    fn share(self) -> Duration {
        share_of(self.left())
    }
}

/// Half of what is left: a host that hangs leaves the other half to the
/// hosts behind it, and the last one takes all that remains.
fn share_of(left: Duration) -> Duration {
    left / 2
}

async fn owned(connection: &zbus::Connection, host: Host) -> Result<bool, Error> {
    Ok(DBusProxy::new(connection)
        .await?
        .name_has_owner(bus_name(host)?.into())
        .await?)
}

/// Whether `host` runs now or D-Bus can start it. A host that cannot be
/// checked within `deadline` counts as absent.
async fn available(connection: &zbus::Connection, host: Host, deadline: Duration) -> bool {
    let checked = within(deadline, "checking the UI host", async {
        if owned(connection, host).await? {
            return Ok(true);
        }
        if !host.activatable() {
            return Ok(false);
        }
        Ok(DBusProxy::new(connection)
            .await?
            .list_activatable_names()
            .await?
            .iter()
            .any(|name| name.as_str() == host.bus_name()))
    })
    .await;
    checked.unwrap_or_else(|error| {
        tracing::warn!(%error, host = host.label(), "cannot check the UI host; skipping it");
        false
    })
}

/// The hosts that own their name now. A host that cannot be checked counts
/// as not running, so one failed lookup does not stop the others.
async fn running_hosts(connection: &zbus::Connection) -> Vec<Host> {
    let mut running = Vec::new();
    for host in Host::ALL {
        match within(UI_DEADLINE, "checking the UI host", owned(connection, host)).await {
            Ok(true) => running.push(host),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, host = host.label(), "cannot check the UI host; skipping it");
            }
        }
    }
    running
}

/// When a host that was called hands the call to the next one.
#[derive(Debug, Clone, Copy)]
enum Handover {
    /// On any error: a picker must reach someone (PIPE-13).
    OnAnyError,
    /// Only when the host cannot be reached; what it answered stands.
    OnUnreachable,
}

impl Handover {
    fn applies(self, error: &Error) -> bool {
        match self {
            Self::OnAnyError => true,
            Self::OnUnreachable => matches!(error, Error::Unavailable(_)),
        }
    }
}

/// Call `hosts` in order until one serves `what`; the host that did. Hosts
/// that are neither running nor installed are skipped; the last one is
/// always called, so its error is the one reported. The chain shares one
/// [`UI_DEADLINE`]: each host before the last gets half of what is left, the
/// last all of it (with one host, the whole deadline, as before ADV-12).
/// Each attempt calls `call` with that host and its share, bounded by
/// `connection`'s availability checks and the `handover` policy.
///
/// # Errors
///
/// When no host serves `what` or the handover policy stops the chain.
async fn first_serving<T, F, Fut>(
    connection: &zbus::Connection,
    hosts: &[Host],
    what: &str,
    handover: Handover,
    call: F,
) -> Result<(T, Host), Error>
where
    F: Fn(Host, Duration) -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    let Some((&last, earlier)) = hosts.split_last() else {
        return Err(Error::Unavailable(format!("no UI host for {what}")));
    };
    let budget = Budget::start();
    for &host in earlier {
        if !available(connection, host, budget.share()).await {
            if host.activatable() {
                tracing::warn!(
                    host = host.label(),
                    "{what}: the host is not installed; trying the next frontend"
                );
            }
            continue;
        }
        let label = format!("{what} ({})", host.label());
        let share = budget.share();
        match within(share, &label, call(host, share)).await {
            Ok(value) => return Ok((value, host)),
            Err(error) if handover.applies(&error) => {
                tracing::warn!(%error, host = host.label(), "{what} failed; trying the next frontend");
            }
            Err(error) => return Err(error),
        }
    }
    let label = format!("{what} ({})", last.label());
    let remaining = budget.left();
    let value = within(remaining, &label, call(last, remaining)).await?;
    Ok((value, last))
}

/// `PickerHost1` of `host`, by its well-known name.
async fn picker_proxy(
    connection: &zbus::Connection,
    host: Host,
) -> zbus::Result<PickerHost1Proxy<'static>> {
    picker_proxy_at(connection, host.bus_name().to_owned(), host).await
}

/// `PickerHost1` of `host` at the bus name `destination`.
async fn picker_proxy_at(
    connection: &zbus::Connection,
    destination: String,
    host: Host,
) -> zbus::Result<PickerHost1Proxy<'static>> {
    PickerHost1Proxy::builder(connection)
        .destination(destination)?
        .path(host.path())?
        .build()
        .await
}

/// The unique bus name behind `host`'s name, after starting an activatable
/// host that does not run.
///
/// # Errors
///
/// When the host cannot be started or nothing owns its name.
async fn unique_owner(connection: &zbus::Connection, host: Host) -> Result<String, Error> {
    let bus = DBusProxy::new(connection).await?;
    if host.activatable() && !owned(connection, host).await? {
        bus.start_service_by_name(bus_name(host)?, 0).await?;
    }
    Ok(bus
        .get_name_owner(bus_name(host)?.into())
        .await?
        .to_string())
}

/// Send `ClosePicker(request_id)` on the bus of `ctx` to `host` at
/// `owner`, without waiting for a reply.
///
/// # Remarks
///
/// A host may apply this before the `ShowPicker` it follows, so a show that
/// is answered late is closed once more ([`super::shown_late`]).
pub(super) async fn close_abandoned(
    ctx: &ServiceContext,
    host: Host,
    owner: String,
    request_id: &str,
) {
    let Ok(connection) = connection(ctx) else {
        return;
    };
    let sent = within(CLOSE_DEADLINE, "ClosePicker", async {
        picker_proxy_at(connection, owner, host)
            .await?
            .inner()
            .call_noreply("ClosePicker", &(request_id,))
            .await
            .map_err(Error::from)
    })
    .await;
    if let Err(error) = sent {
        tracing::debug!(%error, host = host.label(), "cannot close the abandoned picker");
    }
}

/// Send the host's `shown` result through `reply`. A successful show
/// needs repair if the caller never confirms receipt, even when the result
/// reached the channel before the caller gave up (PICK-27).
async fn needs_late_repair(
    reply: oneshot::Sender<Result<oneshot::Sender<()>, Error>>,
    shown: Result<(), Error>,
) -> bool {
    match shown {
        Ok(()) => {
            let (accept, accepted) = oneshot::channel();
            reply.send(Ok(accept)).is_err() || accepted.await.is_err()
        }
        Err(error) => {
            if let Err(Err(error)) = reply.send(Err(error)) {
                tracing::debug!(%error, "abandoned picker show failed");
            }
            false
        }
    }
}

/// One request on its way down the chain of picker hosts.
struct Delivery<'a> {
    ctx: &'a ServiceContext,
    request_id: &'a str,
    request: &'a str,
    /// The host tried last, and its unique bus name.
    attempted: Mutex<Option<(Host, String)>>,
}

impl Delivery<'_> {
    /// One attempt of the chain: let the unique owner of `host`, and nobody
    /// else, answer the request; close what an earlier attempt may still
    /// show (ADV-12); then `ShowPicker` there. Returns its unique bus name.
    ///
    /// # Errors
    ///
    /// When the request ended or `host` cannot show it.
    async fn show_on(&self, host: Host) -> Result<String, Error> {
        if !self.ctx.picker().pending.is_current(self.request_id) {
            return Err(Error::Unavailable("the picker request ended".to_owned()));
        }
        let connection = connection(self.ctx)?;
        let owner = unique_owner(connection, host).await?;
        if !self
            .ctx
            .picker()
            .pending
            .bind(self.request_id, host, &owner)
        {
            return Err(Error::Unavailable("the picker request ended".to_owned()));
        }
        let before = self
            .attempted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace((host, owner.clone()));
        if let Some((abandoned, there)) = before {
            close_abandoned(self.ctx, abandoned, there, self.request_id).await;
        }
        let proxy = picker_proxy_at(connection, owner.clone(), host).await?;
        self.show_to_the_end(proxy, host, owner.clone()).await?;
        Ok(owner)
    }

    /// `ShowPicker` through `proxy`, `host` at `owner`, in a task of its own:
    /// when the chain stops waiting (this future is dropped), the reply is
    /// still heard, and a successful show that was not accepted goes to
    /// [`super::shown_late`] (PICK-27).
    ///
    /// # Errors
    ///
    /// What the host answers.
    async fn show_to_the_end(
        &self,
        proxy: PickerHost1Proxy<'static>,
        host: Host,
        owner: String,
    ) -> Result<(), Error> {
        let (reply, answered) = oneshot::channel();
        let ctx = self.ctx.clone();
        let id = self.request_id.to_owned();
        let request = self.request.to_owned();
        tokio::spawn(async move {
            let shown = within(LATE_REPLY, "ShowPicker", proxy.show_picker(&id, &request)).await;
            if needs_late_repair(reply, shown).await {
                super::shown_late(ctx, id, host, owner).await;
            }
        });
        let accept = answered
            .await
            .map_err(|_| Error::failed("ShowPicker ended without an answer"))??;
        accept
            .send(())
            .map_err(|()| Error::failed("ShowPicker ended before acceptance"))
    }
}

/// `PickerHost1.ShowPicker` (PICK-01, PICK-27) of request `request_id`,
/// JSON `request`, on the first host in the chain of `ctx` that shows it
/// (ADV-12). Returns the host and its unique bus name.
///
/// # Errors
///
/// When no host shows it.
pub(crate) async fn show_picker(
    ctx: &ServiceContext,
    request_id: &str,
    request: &str,
) -> Result<(Host, String), Error> {
    let connection = connection(ctx)?;
    let hosts = picker_hosts(ctx).await;
    let delivery = &Delivery {
        ctx,
        request_id,
        request,
        attempted: Mutex::new(None),
    };
    let shown = first_serving(
        connection,
        hosts,
        "ShowPicker",
        Handover::OnAnyError,
        move |host, _| delivery.show_on(host),
    )
    .await;
    if shown.is_err() {
        let abandoned = delivery
            .attempted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((host, owner)) = abandoned {
            super::close_in_background(ctx, request_id.to_owned(), host, owner);
        }
    }
    shown.map(|(owner, host)| (host, owner))
}

/// Toggle the tray `menu` through the first available host for `ctx`
/// (TRAY-08). Pass each host its own deadline when supported (ADV-12).
///
/// # Errors
///
/// When no host toggles the menu.
pub(crate) async fn show_menu(ctx: &ServiceContext, menu: &str) -> Result<(), Error> {
    let connection = connection(ctx)?;
    let hosts = picker_hosts(ctx).await;
    first_serving(
        connection,
        hosts,
        "ShowMenu",
        Handover::OnAnyError,
        |host, remaining| {
            let deadline = menu_deadline(SystemTime::now(), remaining);
            async move {
                let proxy = picker_proxy(connection, host).await?;
                match proxy.show_menu_until(menu, deadline?).await {
                    Err(error) if not_served(&error) => proxy.show_menu(menu).await,
                    result => result,
                }
            }
        },
    )
    .await
    .map(|((), _)| ())
}

/// Return the end of `remaining` from `now` in Unix milliseconds, including
/// time spent activating the host (ADV-12).
///
/// # Errors
///
/// When the clock cannot be represented in Unix milliseconds.
fn menu_deadline(now: SystemTime, remaining: Duration) -> Result<u64, Error> {
    now.checked_add(remaining)
        .and_then(|end| end.duration_since(UNIX_EPOCH).ok())
        .and_then(|end| u64::try_from(end.as_millis()).ok())
        .ok_or_else(|| Error::failed("cannot encode the tray menu deadline"))
}

/// `Windows1.ShowWindow` on the first window host that can be reached
/// (ADV-12). An installed host that fails reports it rather than letting
/// the other frontend hide the failure.
pub(crate) async fn show_window(
    ctx: &ServiceContext,
    window: Window,
    argument: &str,
) -> Result<(), Error> {
    let connection = connection(ctx)?;
    let hosts = frontend::window_hosts(configured_frontend(ctx).await, is_gnome(ctx).await);
    first_serving(
        connection,
        hosts,
        "ShowWindow",
        Handover::OnUnreachable,
        |host, _| async move {
            Windows1Proxy::builder(connection)
                .destination(host.bus_name())?
                .path(host.path())?
                .build()
                .await?
                .show_window(window.as_str(), argument)
                .await
        },
    )
    .await
    .map(|((), _)| ())
}

/// Whether a running `host` serves `PickerHost1`: the GTK host may serve
/// `Windows1` alone. A host that cannot be asked counts as serving it, so
/// no second toolkit starts on a guess.
pub(super) async fn serves_picker(ctx: &ServiceContext, host: Host) -> bool {
    let Some(connection) = ctx.connection() else {
        return true;
    };
    let introspected = within(UI_DEADLINE, "checking the picker host", async {
        Ok(zbus::fdo::IntrospectableProxy::builder(connection)
            .destination(host.bus_name())?
            .path(host.path())?
            .build()
            .await?
            .introspect()
            .await?)
    })
    .await;
    match introspected {
        Ok(xml) => xml.contains(&format!("\"{PICKER_HOST_INTERFACE}\"")),
        Err(error) => {
            tracing::warn!(%error, host = host.label(), "cannot check the picker host");
            true
        }
    }
}

/// The host to start ahead of the next picker (decision 2, ADV-12): the
/// first one that would show it, or none when that is the running GNOME
/// Shell, which needs nothing started. A running host without `PickerHost1`
/// is passed over, as [`show_picker`] passes it over, and so is `besides`
/// (a host that did not start or serves no picker).
pub(crate) async fn warm_host(
    ctx: &ServiceContext,
    frontend: Frontend,
    besides: Option<Host>,
) -> Option<Host> {
    let connection = ctx.connection()?;
    let hosts = frontend::picker_hosts(frontend, is_gnome(ctx).await);
    let (&last, earlier) = hosts.split_last()?;
    for &host in earlier {
        if besides == Some(host) || !available(connection, host, UI_DEADLINE).await {
            continue;
        }
        if !host.activatable() {
            return None;
        }
        let running = owned(connection, host).await.unwrap_or(false);
        if !running || serves_picker(ctx, host).await {
            return Some(host);
        }
        tracing::info!(
            host = host.label(),
            "the host serves no picker; keeping the next frontend ready"
        );
    }
    (last.activatable() && besides != Some(last)).then_some(last)
}

/// Start `host` ahead of the first picker (decision 2), so the first link
/// does not wait for its toolkit to load.
pub(crate) async fn activate(ctx: &ServiceContext, host: Host) -> Result<(), Error> {
    let connection = connection(ctx)?;
    within(UI_DEADLINE, "StartServiceByName", async {
        DBusProxy::new(connection)
            .await?
            .start_service_by_name(bus_name(host)?, 0)
            .await?;
        Ok(())
    })
    .await
}

/// PKS-07 on GNOME: the Shell switches its extensions off while the screen
/// is locked and on again after the unlock, so the picker of a link held
/// for the unlock waits up to [`SHELL_GRACE`] for the extension's name,
/// instead of going to the next host, when the Shell heads the hosts of `ctx`.
pub(super) async fn wait_for_shell(ctx: &ServiceContext) {
    let Some(connection) = ctx.connection() else {
        return;
    };
    if picker_hosts(ctx).await.first() != Some(&Host::Shell) || !is_gnome(ctx).await {
        return;
    }
    let back = async {
        // Subscribed before asking, so an owner that comes in between counts.
        let mut owners = DBusProxy::new(connection)
            .await?
            .receive_name_owner_changed_with_args(&[(0, GNOME_BUS_NAME)])
            .await?;
        if owned(connection, Host::Shell).await? {
            return Ok(());
        }
        while let Some(change) = owners.next().await {
            if change.args().is_ok_and(|args| args.new_owner().is_some()) {
                return Ok(());
            }
        }
        Ok::<_, Error>(())
    };
    match tokio::time::timeout(SHELL_GRACE, back).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "cannot wait for the GNOME Shell picker"),
        Err(_) => tracing::info!("the GNOME Shell picker did not come back after the unlock"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pick27_a_superseded_request_stops_before_contacting_the_bus() {
        let ctx = ServiceContext::new(crate::platform::Platform::unavailable());
        let registry = &ctx.picker().pending;
        let (old, _) = registry.open(None, Vec::new(), String::new()).expect("old");
        registry.open(None, Vec::new(), String::new()).expect("new");
        let delivery = Delivery {
            ctx: &ctx,
            request_id: &old,
            request: "",
            attempted: Mutex::new(None),
        };
        assert!(matches!(
            delivery.show_on(Host::Gtk).await,
            Err(Error::Unavailable(message)) if message == "the picker request ended"
        ));
    }

    #[tokio::test]
    async fn pick27_a_buffered_show_reply_without_acceptance_needs_repair() {
        let (reply, answered) = oneshot::channel();
        let repair = needs_late_repair(reply, Ok(()));
        tokio::pin!(repair);
        assert!(futures_lite::future::poll_once(&mut repair).await.is_none());
        drop(answered);
        assert!(repair.await);
    }

    /// An earlier host's spent share does not go into the next menu deadline.
    #[test]
    fn adv_12_menu_deadline_uses_only_the_current_host_share() {
        let now = UNIX_EPOCH + Duration::from_secs(100);
        let after_first = UI_DEADLINE.saturating_sub(share_of(UI_DEADLINE));
        let end = menu_deadline(now, share_of(after_first)).expect("deadline fits");
        assert_eq!(end, 102_500);
    }

    #[test]
    fn a_chain_of_hanging_hosts_stays_within_one_deadline() {
        // ADV-12 with PIPE-13: Shell, GTK and Qt all hanging still reach
        // the stand-in within the deadline a single host had.
        let mut left = UI_DEADLINE;
        let mut spent = Duration::ZERO;
        for _ in 0..2 {
            let share = share_of(left);
            assert!(share > Duration::ZERO);
            spent += share;
            left -= share;
        }
        spent += left;
        assert_eq!(spent, UI_DEADLINE);
        assert_eq!(share_of(UI_DEADLINE), Duration::from_secs(5));
    }
}
