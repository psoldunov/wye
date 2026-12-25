//! Screen-lock state (PKS-05, PKS-07).
//!
//! [`SessionLockMonitor`] combines two sources and reports locked when
//! either says so: logind's `LockedHint` for the user's graphical session
//! (system bus; GNOME and Plasma both set it), and
//! `org.freedesktop.ScreenSaver.ActiveChanged` (session bus; Plasma and other
//! screen savers). Each bus owner is sampled independently when it appears.

use std::future::{Future, ready};
use std::sync::{Arc, Mutex, PoisonError};

use futures_lite::StreamExt as _;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;
use zbus::fdo::DBusProxy;
use zbus::names::BusName;
use zbus::proxy::{CacheProperties, PropertyStream};
use zbus::zvariant::OwnedObjectPath;

use super::LockMonitor;
use super::session::PROBE_DEADLINE;

/// Mechanism names reported in `Status.capabilities.lockDetection`.
const LOGIND: &str = "logind";
const SCREENSAVER: &str = "screensaver";
const BOTH: &str = "logind+screensaver";
const LOGIND_BUS: &str = "org.freedesktop.login1";
const SCREENSAVER_BUS: &str = "org.freedesktop.ScreenSaver";

#[zbus::proxy(
    interface = "org.freedesktop.ScreenSaver",
    default_service = "org.freedesktop.ScreenSaver",
    default_path = "/ScreenSaver"
)]
trait ScreenSaver {
    fn get_active(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn active_changed(&self, active: bool) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait LoginManager {
    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, pid: u32) -> zbus::Result<OwnedObjectPath>;

    /// Logind removed session `id` at object `path`.
    #[zbus(signal)]
    fn session_removed(&self, id: &str, path: OwnedObjectPath) -> zbus::Result<()>;

    /// Logind created session `id` at object `path`.
    #[zbus(signal)]
    fn session_new(&self, id: &str, path: OwnedObjectPath) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.User",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1/user/self"
)]
trait LoginUser {
    #[zbus(property)]
    fn display(&self) -> zbus::Result<(String, OwnedObjectPath)>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait LoginSession {
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
}

/// Which source a reading came from.
#[derive(Debug, Clone, Copy)]
enum Source {
    Logind,
    ScreenSaver,
}

/// The last reading of each source.
#[derive(Debug, Clone, Copy, Default)]
struct Sources {
    logind: Option<bool>,
    screensaver: Option<bool>,
}

impl Sources {
    /// Returns these readings with `locked` from `source`, or clears it with `None`.
    const fn with(self, source: Source, locked: Option<bool>) -> Self {
        match source {
            Source::Logind => Self {
                logind: locked,
                ..self
            },
            Source::ScreenSaver => Self {
                screensaver: locked,
                ..self
            },
        }
    }

    /// Locked when any source says so.
    const fn any(self) -> bool {
        matches!(self.logind, Some(true)) || matches!(self.screensaver, Some(true))
    }
}

/// The readings, and the combined state they publish.
#[derive(Debug)]
struct Readings {
    locked: Mutex<Sources>,
    state: watch::Sender<bool>,
}

impl Readings {
    /// Stores the available `locked` reading for `source` and publishes their union.
    fn set(&self, source: Source, locked: Option<bool>) {
        let mut readings = self.locked.lock().unwrap_or_else(PoisonError::into_inner);
        *readings = readings.with(source, locked);
        let any = readings.any();
        self.state.send_if_modified(|current| {
            let changed = *current != any;
            *current = any;
            changed
        });
    }
}

/// Lock state from logind and the screen saver.
#[derive(Debug)]
pub struct SessionLockMonitor {
    readings: Arc<Readings>,
    _tasks: JoinSet<()>,
}

impl SessionLockMonitor {
    /// Returns a monitor using `session` for the screen saver and the optional
    /// `system` bus for logind.
    pub async fn start(session: &zbus::Connection, system: Option<&zbus::Connection>) -> Self {
        Self::start_with_system(session, ready(system.cloned())).await
    }

    /// Returns a monitor by probing `session` and opening the logind bus with
    /// `system`, with a separate deadline for each source (PKS-05, PIPE-12).
    /// Both followers stay active after startup and are cancelled with the monitor.
    pub(super) async fn start_with_system(
        session: &zbus::Connection,
        system: impl Future<Output = Option<zbus::Connection>> + Send + 'static,
    ) -> Self {
        let readings = Arc::new(Readings {
            locked: Mutex::new(Sources::default()),
            state: watch::Sender::new(false),
        });
        let mut tasks = JoinSet::new();
        let (logind_ready, logind) = oneshot::channel();
        let (saver_ready, saver) = oneshot::channel();
        let session = session.clone();
        let saver_readings = Arc::clone(&readings);
        tasks.spawn(follow(
            session,
            SCREENSAVER_BUS,
            Source::ScreenSaver,
            saver_readings,
            saver_ready,
            sample_screensaver,
        ));
        let logind_readings = Arc::clone(&readings);
        tasks.spawn(async move {
            if let Some(system) = system.await {
                follow(
                    system,
                    LOGIND_BUS,
                    Source::Logind,
                    logind_readings,
                    logind_ready,
                    sample_logind,
                )
                .await;
            }
        });
        let ((), ()) = tokio::join!(settle(logind), settle(saver));
        Self {
            readings,
            _tasks: tasks,
        }
    }
}

impl LockMonitor for SessionLockMonitor {
    /// Subscribes to the combined lock state and its changes.
    fn locked(&self) -> watch::Receiver<bool> {
        self.readings.state.subscribe()
    }

    /// Returns the mechanism name for the sources with a current reading.
    fn mechanism(&self) -> Option<&'static str> {
        let sources = self
            .readings
            .locked
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match (sources.logind, sources.screensaver) {
            (Some(_), Some(_)) => Some(BOTH),
            (Some(_), None) => Some(LOGIND),
            (None, Some(_)) => Some(SCREENSAVER),
            (None, None) => None,
        }
    }
}

/// Waits for the first probe to finish, or releases startup at the deadline.
async fn settle(first_probe: oneshot::Receiver<()>) {
    if tokio::time::timeout(PROBE_DEADLINE, first_probe)
        .await
        .is_err()
    {
        tracing::debug!("lock probe still settling after startup deadline");
    }
}

/// Follows `name` on `bus`, sampling each owner with `sample` for `source`.
/// Updates `readings` and releases `ready` after the initial probe settles.
async fn follow<F, L>(
    bus: zbus::Connection,
    name: &'static str,
    source: Source,
    readings: Arc<Readings>,
    ready: oneshot::Sender<()>,
    sample: impl Fn(zbus::Connection, String, Arc<Readings>) -> F,
) where
    F: Future<Output = zbus::Result<L>>,
    L: Future<Output = ()>,
{
    if let Err(error) = follow_owners(&bus, name, source, &readings, ready, sample).await {
        tracing::warn!(%error, name, "cannot follow lock source owners");
    }
    readings.set(source, None);
}

/// Runs `sample` for each owner of `name` on `connection`. Keeps the last
/// `source` reading in `readings` during a direct handover until sampling
/// succeeds, fails, or times out. Signals `ready` once.
///
/// # Errors
///
/// Returns D-Bus errors from following or decoding owner changes.
async fn follow_owners<F, L>(
    connection: &zbus::Connection,
    name: &'static str,
    source: Source,
    readings: &Arc<Readings>,
    ready: oneshot::Sender<()>,
    sample: impl Fn(zbus::Connection, String, Arc<Readings>) -> F,
) -> zbus::Result<()>
where
    F: Future<Output = zbus::Result<L>>,
    L: Future<Output = ()>,
{
    let bus = DBusProxy::new(connection).await?;
    let mut owners = bus
        .receive_name_owner_changed_with_args(&[(0, name)])
        .await?;
    let mut owner = match bus.get_name_owner(BusName::try_from(name)?).await {
        Ok(owner) => Some(owner.to_string()),
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => None,
        Err(error) => return Err(error.into()),
    };
    let mut ready = Some(ready);
    loop {
        let listen = async {
            let listener = if let Some(owner) = owner.take() {
                match sample(connection.clone(), owner, Arc::clone(readings)).await {
                    Ok(listener) => Some(listener),
                    Err(error) => {
                        tracing::info!(%error, name, "cannot read lock source");
                        None
                    }
                }
            } else {
                None
            };
            if let Some(ready) = ready.take() {
                let _ = ready.send(());
            }
            if let Some(listener) = listener {
                listener.await;
            }
            readings.set(source, None);
        };
        let change = tokio::select! {
            biased;
            change = owners.next() => change,
            () = listen => owners.next().await,
        };
        let Some(change) = change else {
            return Ok(());
        };
        let args = change.args()?;
        owner = args.new_owner().as_ref().map(ToString::to_string);
        if owner.is_none() || args.old_owner().as_ref().is_none() {
            readings.set(source, None);
        }
    }
}

/// Samples the screen saver at `owner` on `connection` into `readings`,
/// returning the listener. A failed initial read clears the source's reading,
/// and the subscription stays live for subsequent lock events (PKS-05, PKS-07).
///
/// # Errors
///
/// Returns D-Bus errors or a timeout from establishing the subscription.
async fn sample_screensaver(
    connection: zbus::Connection,
    owner: String,
    readings: Arc<Readings>,
) -> zbus::Result<impl Future<Output = ()> + Send> {
    let deadline = tokio::time::Instant::now() + PROBE_DEADLINE;
    let (proxy, mut changes) = tokio::time::timeout_at(deadline, async {
        let proxy = ScreenSaverProxy::builder(&connection)
            .destination(owner)?
            .build()
            .await?;
        let changes = proxy.receive_active_changed().await?;
        Ok::<_, zbus::Error>((proxy, changes))
    })
    .await
    .map_err(|_| zbus::Error::Failure("screen saver subscription timed out".into()))??;
    let locked = match tokio::time::timeout_at(deadline, proxy.get_active()).await {
        Ok(Ok(locked)) => Some(locked),
        Ok(Err(error)) => {
            tracing::info!(%error, "cannot read the screen saver");
            None
        }
        Err(_) => {
            tracing::warn!("the screen saver did not answer in time");
            None
        }
    };
    readings.set(Source::ScreenSaver, locked);
    Ok(async move {
        while let Some(signal) = changes.next().await {
            match signal.args() {
                Ok(args) => readings.set(Source::ScreenSaver, Some(args.active)),
                Err(error) => tracing::warn!(%error, "unreadable ActiveChanged"),
            }
        }
    })
}

/// Subscribes to session lifecycle events from `owner` on `connection`, then
/// samples the selected session into `readings` and returns its watcher. The
/// subscriptions stay live when the first session lookup hangs, so a session
/// that starts later is still found (PKS-05).
///
/// # Errors
/// Returns D-Bus errors or a timeout from subscribing to the manager's signals.
async fn sample_logind(
    connection: zbus::Connection,
    owner: String,
    readings: Arc<Readings>,
) -> zbus::Result<impl Future<Output = ()> + Send> {
    let deadline = tokio::time::Instant::now() + PROBE_DEADLINE;
    let (manager, mut removed, mut created) = tokio::time::timeout_at(deadline, async {
        let manager = LoginManagerProxy::builder(&connection)
            .destination(owner.clone())?
            .build()
            .await?;
        let removed = manager.receive_session_removed().await?;
        let created = manager.receive_session_new().await?;
        Ok::<_, zbus::Error>((manager, removed, created))
    })
    .await
    .map_err(|_| zbus::Error::Failure("logind did not answer in time".into()))??;
    let mut session =
        probe_logind_session(&connection, &manager, &owner, &readings, deadline).await;
    Ok(async move {
        loop {
            let resample = tokio::select! {
                biased;
                event = removed.next() => {
                    let Some(event) = event else { return };
                    event.args().is_ok_and(|args| {
                        session.as_ref().is_some_and(|(path, _)| path == args.path())
                    })
                }
                event = created.next() => {
                    let Some(event) = event else { return };
                    session.is_none() && event.args().is_ok()
                }
                change = async {
                    match session.as_mut() {
                        Some((_, changes)) => changes.next().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let Some(change) = change {
                        let locked = match change.get().await {
                            Ok(locked) => Some(locked),
                            Err(error) => {
                                tracing::warn!(%error, "unreadable LockedHint");
                                None
                            }
                        };
                        readings.set(Source::Logind, locked);
                    } else {
                        session = None;
                        readings.set(Source::Logind, None);
                    }
                    false
                }
            };
            if resample {
                drop(session.take());
                readings.set(Source::Logind, None);
                let deadline = tokio::time::Instant::now() + PROBE_DEADLINE;
                session =
                    probe_logind_session(&connection, &manager, &owner, &readings, deadline).await;
            }
        }
    })
}

/// Resolves and samples the current session on `connection` using the
/// `manager` at `owner`. Updates `readings` and returns the path and property
/// stream if the probe finishes successfully before `deadline`.
async fn probe_logind_session(
    connection: &zbus::Connection,
    manager: &LoginManagerProxy<'_>,
    owner: &str,
    readings: &Readings,
    deadline: tokio::time::Instant,
) -> Option<(OwnedObjectPath, PropertyStream<'static, bool>)> {
    let probe = async {
        let path = session_path(connection, manager, owner).await?;
        let session = LoginSessionProxy::builder(connection)
            .destination(owner.to_owned())?
            .path(path.clone())?
            .build()
            .await?;
        let changes = session.receive_locked_hint_changed().await;
        let locked = session.locked_hint().await?;
        Ok::<_, zbus::Error>((path, changes, locked))
    };
    match tokio::time::timeout_at(deadline, probe).await {
        Ok(Ok((path, changes, locked))) => {
            readings.set(Source::Logind, Some(locked));
            Some((path, changes))
        }
        Ok(Err(error)) => {
            tracing::info!(%error, "cannot read logind session");
            readings.set(Source::Logind, None);
            None
        }
        Err(_) => {
            tracing::warn!("logind session did not answer in time");
            readings.set(Source::Logind, None);
            None
        }
    }
}

/// Returns the session path from the `manager` on `connection`. The user
/// manager at `owner` provides the graphical fallback outside a session.
///
/// # Errors
/// Returns D-Bus errors if the fallback session cannot be read.
async fn session_path(
    connection: &zbus::Connection,
    manager: &LoginManagerProxy<'_>,
    owner: &str,
) -> zbus::Result<OwnedObjectPath> {
    if let Ok(path) = manager.get_session_by_pid(std::process::id()).await {
        return Ok(path);
    }
    let user = LoginUserProxy::builder(connection)
        .destination(owner)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let (_, path) = user.display().await?;
    Ok(path)
}

/// The screen is never reported locked.
#[derive(Debug, Default)]
pub struct NoLockMonitor {
    state: watch::Sender<bool>,
}

impl LockMonitor for NoLockMonitor {
    fn locked(&self) -> watch::Receiver<bool> {
        self.state.subscribe()
    }

    fn mechanism(&self) -> Option<&'static str> {
        None
    }
}
