//! The real session integrations against fake servers on private buses:
//! notifications (PIPE-02, LAUNCH-07), lock state (PKS-05, PKS-07) and
//! systemd scopes (LAUNCH-06). Skips without `dbus-daemon`.

mod support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use support::{Desktop, ONE, PrivateBus, eventually};
use tokio::sync::Notify;
use wye_api::proxy::Wye1Proxy;
use wye_core::DesktopId;
use wye_desktop::launch::scope::ScopeApp;
use wye_service::platform::fake::FakePlatform;
use wye_service::platform::lock::SessionLockMonitor;
use wye_service::platform::notify::DesktopNotifier;
use wye_service::platform::scope::SystemdScopes;
use wye_service::platform::{
    LockMonitor as _, Notification, Notifier as _, Platform, ScopeManager as _,
};
use wye_service::{ServiceContext, run};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const WAIT: Duration = Duration::from_secs(5);

/// What the fake notification server received.
#[derive(Debug, Clone)]
struct Received {
    app_name: String,
    replaces_id: u32,
    app_icon: String,
    body: String,
    expire_timeout: i32,
    summary: String,
    actions: Vec<String>,
    desktop_entry: Option<String>,
}

#[derive(Default)]
struct FakeNotifications {
    received: Arc<Mutex<Vec<Received>>>,
    stall: bool,
    release: Option<Arc<Notify>>,
    closed: Arc<Mutex<Vec<u32>>>,
}

#[allow(
    clippy::needless_pass_by_value,
    clippy::unused_self,
    reason = "a fake server takes the real interface's arguments, used or not"
)]
#[zbus::interface(name = "org.freedesktop.Notifications")]
impl FakeNotifications {
    /// Records the fields of the Notify request and returns its ID, unless stalled.
    #[allow(clippy::too_many_arguments, reason = "the specification's signature")]
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let desktop_entry = hints
            .get("desktop-entry")
            .and_then(|value| String::try_from(value.clone()).ok());
        let id = {
            let mut received = self.received.lock().expect("lock");
            received.push(Received {
                app_name,
                replaces_id,
                app_icon,
                body,
                expire_timeout,
                summary,
                actions,
                desktop_entry,
            });
            u32::try_from(received.len()).expect("few notifications")
        };
        if self.stall {
            std::future::pending::<()>().await;
        }
        if let Some(release) = &self.release {
            release.notified().await;
        }
        id
    }

    /// Records that the service closed notification `id`.
    fn close_notification(&self, id: u32) {
        self.closed.lock().expect("lock").push(id);
    }

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// PIPE-02, LAUNCH-07: ordinary delivery returns promptly even when Notify stalls.
#[tokio::test]
async fn pipe02_launch07_a_stalled_notification_returns_a_timeout() {
    use wye_service::platform::PlatformError;

    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let fake = FakeNotifications {
        stall: true,
        ..FakeNotifications::default()
    };
    let received = Arc::clone(&fake.received);
    let _server = bus
        .builder()
        .name("org.freedesktop.Notifications")
        .expect("name")
        .serve_at("/org/freedesktop/Notifications", fake)
        .expect("serve")
        .build()
        .await
        .expect("connected");
    let notifier = DesktopNotifier::new(bus.connect().await);
    let notice = Notification::default();
    assert!(matches!(
        tokio::time::timeout(WAIT, notifier.notify(&notice)).await,
        Ok(Err(PlatformError::Timeout(_)))
    ));
    assert_eq!(received.lock().expect("lock").len(), 1);
}

/// DEF-03, ONB-11: a notice can repair the default before its reply and still
/// close when the daemon replies after the former 30-second deadline.
#[tokio::test]
async fn def03_onb11_a_notice_accepts_actions_and_closes_around_a_late_dbus_reply() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let release = Arc::new(Notify::new());
    let fake = FakeNotifications {
        release: Some(Arc::clone(&release)),
        ..FakeNotifications::default()
    };
    let received = Arc::clone(&fake.received);
    let closed = Arc::clone(&fake.closed);
    let server = bus.serving("/org/freedesktop/Notifications", fake).await;
    server
        .request_name("org.freedesktop.Notifications")
        .await
        .expect("notification server name");

    let desktop = Desktop::new();
    desktop.install_wye();
    let ctx = ServiceContext::new(Platform {
        notifier: Arc::new(DesktopNotifier::new(bus.connect().await)),
        ..FakePlatform::default().platform()
    });
    ctx.set_environment(desktop.environment());
    let (_service, _tasks) = run::start(bus.builder(), &ctx).await.expect("service");
    let client = bus.connect().await;
    let wye = Wye1Proxy::new(&client).await.expect("proxy");
    wye.make_default().await.expect("make Wye default");
    desktop.replace(
        "config/mimeapps.list",
        &format!(
            "[Default Applications]\nx-scheme-handler/http={ONE}\nx-scheme-handler/https={ONE}\n"
        ),
    );
    eventually("desktop Notify received", || async {
        !received.lock().expect("lock").is_empty()
    })
    .await;
    let action = received.lock().expect("lock")[0].actions[0].clone();
    let emitter = SignalEmitter::new(&server, "/org/freedesktop/Notifications").expect("emitter");
    FakeNotifications::action_invoked(&emitter, 1, &action)
        .await
        .expect("emitted");
    eventually(
        "the notice could repair the default before its reply",
        || async { desktop.read("config/mimeapps.list").contains(support::WYE) },
    )
    .await;
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(31)).await;
    tokio::time::resume();
    release.notify_one();
    eventually("the late desktop notification was closed", || async {
        closed.lock().expect("lock").as_slice() == [1]
    })
    .await;
    assert_eq!(received.lock().expect("lock")[0].expire_timeout, -1);
}

/// DEF-03: cleanup addresses the old daemon when a new one reuses its notice ID.
#[tokio::test]
async fn def03_cleanup_closes_only_the_notice_from_the_replying_daemon() {
    const NAME: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let old = FakeNotifications::default();
    let old_closed = Arc::clone(&old.closed);
    let old = bus.serving(PATH, old).await;
    old.request_name(NAME).await.expect("first owner");
    let notifier = DesktopNotifier::new(bus.connect().await);
    let notice = Notification::default();
    let retired = notifier.notify_with_reply(&notice).await.expect("old ID");

    old.release_name(NAME).await.expect("released");
    let new = FakeNotifications::default();
    let new_closed = Arc::clone(&new.closed);
    let new = bus.serving(PATH, new).await;
    new.request_name(NAME).await.expect("new owner");
    let current = notifier.notify_with_reply(&notice).await.expect("new ID");
    assert_eq!(current.id, retired.id, "the new daemon reused the ID");
    notifier.close(retired).await.expect("close old ID");
    assert_eq!(old_closed.lock().expect("lock").as_slice(), [1]);
    assert!(new_closed.lock().expect("lock").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notifications_carry_the_desktop_entry_and_report_buttons() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let fake = FakeNotifications::default();
    let received = Arc::clone(&fake.received);
    let server = bus.serving("/org/freedesktop/Notifications", fake).await;
    server
        .request_name("org.freedesktop.Notifications")
        .await
        .expect("name");

    let notifier = DesktopNotifier::new(bus.connect().await);
    let mut presses = notifier.actions();
    let id = notifier
        .notify(&Notification {
            summary: "Couldn't open Firefox".into(),
            actions: vec![("open:0".into(), "Open in Chromium".into())],
            ..Notification::default()
        })
        .await
        .expect("shown");
    let seen = received.lock().expect("lock").clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].summary, "Couldn't open Firefox");
    assert_eq!(seen[0].app_name, "Wye");
    assert_eq!(seen[0].app_icon, "dev.soldunov.wye");
    assert_eq!((seen[0].replaces_id, seen[0].expire_timeout), (0, -1));
    assert_eq!(seen[0].body, "");
    assert_eq!(seen[0].actions, ["open:0", "Open in Chromium"]);
    assert_eq!(seen[0].desktop_entry.as_deref(), Some("dev.soldunov.wye"));

    let emitter = SignalEmitter::new(&server, "/org/freedesktop/Notifications").expect("emitter");
    FakeNotifications::action_invoked(&emitter, id, "open:0")
        .await
        .expect("emitted");
    let press = tokio::time::timeout(WAIT, presses.recv())
        .await
        .expect("in time")
        .expect("a press");
    assert_eq!((press.id, press.action.as_str()), (id, "open:0"));
}

struct FakeScreenSaver {
    active: Option<bool>,
}

#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl FakeScreenSaver {
    /// Returns the configured lock state, or waits indefinitely when it is absent.
    async fn get_active(&self) -> bool {
        match self.active {
            Some(active) => active,
            None => std::future::pending().await,
        }
    }

    #[zbus(signal)]
    async fn active_changed(emitter: &SignalEmitter<'_>, active: bool) -> zbus::Result<()>;
}

struct StalledScreenSaver(Arc<Notify>);

#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl StalledScreenSaver {
    /// Marks the lock probe as received and leaves it pending.
    async fn get_active(&self) -> bool {
        self.0.notify_one();
        std::future::pending().await
    }

    /// Announces the new `active` state through `emitter` (PKS-05).
    #[zbus(signal)]
    async fn active_changed(emitter: &SignalEmitter<'_>, active: bool) -> zbus::Result<()>;
}

#[derive(Default)]
struct FakeLoginManager {
    asked: Arc<Mutex<Vec<u32>>>,
    /// Leaves session lookups unanswered while set.
    hung: Arc<AtomicBool>,
}

#[allow(
    clippy::needless_pass_by_value,
    clippy::unused_self,
    reason = "a fake server takes the real interface's arguments, used or not"
)]
#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl FakeLoginManager {
    /// Records `pid` and returns the fake session's path, or never answers
    /// while `hung` is set.
    #[zbus(name = "GetSessionByPID")]
    async fn get_session_by_pid(&self, pid: u32) -> OwnedObjectPath {
        if self.hung.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.asked.lock().expect("lock").push(pid);
        OwnedObjectPath::try_from("/org/freedesktop/login1/session/_31").expect("path")
    }

    /// Announces the removal of session `id` at `path` through `emitter`.
    #[zbus(signal)]
    async fn session_removed(
        emitter: &SignalEmitter<'_>,
        id: &str,
        path: &OwnedObjectPath,
    ) -> zbus::Result<()>;

    /// Announces the creation of session `id` at `path` through `emitter`.
    #[zbus(signal)]
    async fn session_new(
        emitter: &SignalEmitter<'_>,
        id: &str,
        path: &OwnedObjectPath,
    ) -> zbus::Result<()>;
}

struct FakeSession {
    locked: bool,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl FakeSession {
    #[zbus(property)]
    fn locked_hint(&self) -> bool {
        self.locked
    }
}

/// Sets the fake session `connection` serves to `locked` and announces it.
async fn set_locked(connection: &zbus::Connection, locked: bool) {
    let session = connection
        .object_server()
        .interface::<_, FakeSession>("/org/freedesktop/login1/session/_31")
        .await
        .expect("served");
    session.get_mut().await.locked = locked;
    session
        .get()
        .await
        .locked_hint_changed(session.signal_emitter())
        .await
        .expect("emitted");
}

/// Waits until the monitor publishes the expected `locked` state.
async fn changed_to(monitor: &SessionLockMonitor, locked: bool) {
    let mut state = monitor.locked();
    tokio::time::timeout(WAIT, state.wait_for(|now| *now == locked))
        .await
        .expect("in time")
        .expect("monitor alive");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pks05_screen_saver_owners_are_sampled_without_a_transition() {
    const NAME: &str = "org.freedesktop.ScreenSaver";
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let monitor = SessionLockMonitor::start(&bus.connect().await, None).await;
    assert!(!*monitor.locked().borrow());

    let active = bus
        .serving("/ScreenSaver", FakeScreenSaver { active: Some(true) })
        .await;
    active.request_name(NAME).await.expect("active owner");
    changed_to(&monitor, true).await;

    let inactive = bus
        .serving(
            "/ScreenSaver",
            FakeScreenSaver {
                active: Some(false),
            },
        )
        .await;
    active.release_name(NAME).await.expect("released");
    inactive.request_name(NAME).await.expect("inactive owner");
    changed_to(&monitor, false).await;
    eventually("the replacement screen saver is sampled", || async {
        monitor.mechanism() == Some("screensaver")
    })
    .await;
    let emitter = SignalEmitter::new(&inactive, "/ScreenSaver").expect("emitter");
    FakeScreenSaver::active_changed(&emitter, true)
        .await
        .expect("emitted");
    changed_to(&monitor, true).await;
}

/// PKS-05: a stalled replacement probe keeps the lock and still follows later signals.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pks05_direct_screen_saver_handover_keeps_the_lock_until_the_probe_times_out() {
    const NAME: &str = "org.freedesktop.ScreenSaver";
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let original = bus
        .serving("/ScreenSaver", FakeScreenSaver { active: Some(true) })
        .await;
    original
        .request_name_with_flags(NAME, RequestNameFlags::AllowReplacement.into())
        .await
        .expect("replaceable owner");
    let monitor = SessionLockMonitor::start(&bus.connect().await, None).await;
    assert!(*monitor.locked().borrow());

    let probing = Arc::new(Notify::new());
    let replacement = bus
        .serving("/ScreenSaver", StalledScreenSaver(Arc::clone(&probing)))
        .await;
    let reply = replacement
        .request_name_with_flags(NAME, RequestNameFlags::ReplaceExisting.into())
        .await
        .expect("replacement owner");
    assert_eq!(reply, RequestNameReply::PrimaryOwner);

    tokio::time::timeout(WAIT, probing.notified())
        .await
        .expect("replacement was probed");
    assert!(*monitor.locked().borrow(), "handover must keep the lock");
    changed_to(&monitor, false).await;

    let emitter = SignalEmitter::new(&replacement, "/ScreenSaver").expect("emitter");
    StalledScreenSaver::active_changed(&emitter, true)
        .await
        .expect("same owner emits after the probe times out");
    changed_to(&monitor, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_lock_state_follows_the_screen_saver_and_logind() {
    let (Some(session_bus), Some(system_bus)) = (PrivateBus::start(), PrivateBus::start()) else {
        return;
    };
    let saver = session_bus
        .serving(
            "/ScreenSaver",
            FakeScreenSaver {
                active: Some(false),
            },
        )
        .await;
    saver
        .request_name("org.freedesktop.ScreenSaver")
        .await
        .expect("name");
    let manager = FakeLoginManager::default();
    let asked = Arc::clone(&manager.asked);
    let logind = system_bus
        .builder()
        .serve_at("/org/freedesktop/login1", manager)
        .expect("served")
        .serve_at(
            "/org/freedesktop/login1/session/_31",
            FakeSession { locked: false },
        )
        .expect("served")
        .build()
        .await
        .expect("connected to the private bus");
    logind
        .request_name("org.freedesktop.login1")
        .await
        .expect("name");

    let session = session_bus.connect().await;
    let system = system_bus.connect().await;
    let monitor = SessionLockMonitor::start(&session, Some(&system)).await;
    assert_eq!(monitor.mechanism(), Some("logind+screensaver"));
    assert_eq!(*asked.lock().expect("lock"), [std::process::id()]);
    assert!(!*monitor.locked().borrow());

    let emitter = SignalEmitter::new(&saver, "/ScreenSaver").expect("emitter");
    FakeScreenSaver::active_changed(&emitter, true)
        .await
        .expect("emitted");
    changed_to(&monitor, true).await;
    FakeScreenSaver::active_changed(&emitter, false)
        .await
        .expect("emitted");
    changed_to(&monitor, false).await;

    set_locked(&logind, true).await;
    changed_to(&monitor, true).await;
    logind
        .release_name("org.freedesktop.login1")
        .await
        .expect("released");
    changed_to(&monitor, false).await;
    assert_eq!(monitor.mechanism(), Some("screensaver"));
}

/// Verifies that session removal and creation are followed without an owner change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pks05_logind_session_lifetime_is_independent_of_the_owner() {
    const MANAGER: &str = "/org/freedesktop/login1";
    const SESSION: &str = "/org/freedesktop/login1/session/_31";
    let (Some(session_bus), Some(system_bus)) = (PrivateBus::start(), PrivateBus::start()) else {
        return;
    };
    let logind = system_bus
        .serving(MANAGER, FakeLoginManager::default())
        .await;
    let objects = logind.object_server();
    objects
        .at(SESSION, FakeSession { locked: true })
        .await
        .expect("served");
    logind
        .request_name("org.freedesktop.login1")
        .await
        .expect("name");

    let session = session_bus.connect().await;
    let system = system_bus.connect().await;
    let monitor = SessionLockMonitor::start(&session, Some(&system)).await;
    assert!(*monitor.locked().borrow());
    assert_eq!(monitor.mechanism(), Some("logind"));

    let emitter = SignalEmitter::new(&logind, MANAGER).expect("emitter");
    let path = OwnedObjectPath::try_from(SESSION).expect("session path");
    objects
        .remove::<FakeSession, _>(SESSION)
        .await
        .expect("removed");
    FakeLoginManager::session_removed(&emitter, "1", &path)
        .await
        .expect("emitted");
    changed_to(&monitor, false).await;
    assert_eq!(monitor.mechanism(), None);

    objects
        .at(SESSION, FakeSession { locked: true })
        .await
        .expect("served");
    FakeLoginManager::session_new(&emitter, "1", &path)
        .await
        .expect("emitted");
    changed_to(&monitor, true).await;
    assert_eq!(monitor.mechanism(), Some("logind"));
}

/// PKS-05: a logind that hangs at startup is still followed afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pks05_logind_is_followed_after_a_session_lookup_that_hung() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let manager = FakeLoginManager::default();
    let hung = Arc::clone(&manager.hung);
    hung.store(true, Ordering::SeqCst);
    let logind = bus
        .builder()
        .serve_at("/org/freedesktop/login1", manager)
        .expect("served")
        .serve_at(
            "/org/freedesktop/login1/session/_31",
            FakeSession { locked: true },
        )
        .expect("served")
        .build()
        .await
        .expect("connected to the private bus");
    logind
        .request_name("org.freedesktop.login1")
        .await
        .expect("name");
    let connection = bus.connect().await;
    let monitor = SessionLockMonitor::start(&connection, Some(&connection)).await;
    assert_eq!(monitor.mechanism(), None);

    hung.store(false, Ordering::SeqCst);
    let emitter = SignalEmitter::new(&logind, "/org/freedesktop/login1").expect("emitter");
    let path =
        OwnedObjectPath::try_from("/org/freedesktop/login1/session/_31").expect("session path");
    FakeLoginManager::session_new(&emitter, "1", &path)
        .await
        .expect("emitted");
    changed_to(&monitor, true).await;
    assert_eq!(monitor.mechanism(), Some("logind"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pks05_a_hung_screen_saver_preserves_logind_lock_detection() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let server = bus
        .builder()
        .serve_at("/ScreenSaver", FakeScreenSaver { active: None })
        .expect("served")
        .serve_at("/org/freedesktop/login1", FakeLoginManager::default())
        .expect("served")
        .serve_at(
            "/org/freedesktop/login1/session/_31",
            FakeSession { locked: true },
        )
        .expect("served")
        .build()
        .await
        .expect("connected to the private bus");
    server
        .request_name("org.freedesktop.ScreenSaver")
        .await
        .expect("name");
    server
        .request_name("org.freedesktop.login1")
        .await
        .expect("name");

    let connection = bus.connect().await;
    let monitor = tokio::time::timeout(
        WAIT,
        SessionLockMonitor::start(&connection, Some(&connection)),
    )
    .await
    .expect("a hung screen saver must not stall lock detection");
    assert_eq!(monitor.mechanism(), Some("logind"));
    assert!(*monitor.locked().borrow());

    set_locked(&server, false).await;
    changed_to(&monitor, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_sources_the_screen_is_never_locked() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let monitor = SessionLockMonitor::start(&bus.connect().await, None).await;
    assert_eq!(monitor.mechanism(), None);
    assert!(!*monitor.locked().borrow());
}

/// Unit name, job mode, PIDs and how many auxiliary units were asked for.
type Started = Arc<Mutex<Vec<(String, String, Vec<u32>, usize)>>>;

#[derive(Default)]
struct FakeSystemd {
    started: Started,
}

#[allow(
    clippy::needless_pass_by_value,
    clippy::unused_self,
    reason = "a fake server takes the real interface's arguments, used or not"
)]
#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl FakeSystemd {
    #[allow(clippy::type_complexity, reason = "systemd's a(sa(sv))")]
    fn start_transient_unit(
        &self,
        name: String,
        mode: String,
        properties: Vec<(String, OwnedValue)>,
        aux: Vec<(String, Vec<(String, OwnedValue)>)>,
    ) -> OwnedObjectPath {
        let pids = properties
            .into_iter()
            .find(|(key, _)| key == "PIDs")
            .and_then(|(_, value)| Vec::<u32>::try_from(value).ok())
            .unwrap_or_default();
        self.started
            .lock()
            .expect("lock")
            .push((name, mode, pids, aux.len()));
        OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").expect("path")
    }
}

/// LAUNCH-06: systemd receives a transient scope request with the launched PID.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launched_apps_get_a_transient_scope() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let fake = FakeSystemd::default();
    let started = Arc::clone(&fake.started);
    let server = bus.serving("/org/freedesktop/systemd1", fake).await;
    server
        .request_name("org.freedesktop.systemd1")
        .await
        .expect("name");

    let scopes = SystemdScopes::new(bus.connect().await);
    let id = DesktopId::new("fake-one.desktop").expect("desktop ID");
    scopes
        .adopt(4242, ScopeApp::Desktop(&id), "Fake One")
        .await
        .expect("scoped");
    let started = started.lock().expect("lock").clone();
    assert_eq!(started.len(), 1);
    let (name, mode, pids, aux) = &started[0];
    assert!(name.starts_with("app-wye-fake\\x2done-"), "{name}");
    assert_eq!(mode, "fail");
    assert_eq!(pids, &[4242]);
    assert_eq!(*aux, 0);
}

/// LAUNCH-06: missing systemd reports a scope error through the adapter.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_systemd_a_scope_fails_softly() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let scopes = SystemdScopes::new(bus.connect().await);
    assert!(
        scopes
            .adopt(1, ScopeApp::Program("fake-one"), "Fake One")
            .await
            .is_err()
    );
}
