//! The GNOME Shell extension as the session helper (`SessionHelper1`): a
//! fake extension on a private bus answers the service's clipboard,
//! modifier, pointer and focus queries, and sends clipboard changes only
//! while the service asked for them (EXT-12). Skips without `dbus-daemon`.

mod support;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use support::{Desktop, PrivateBus, eventually};
use tokio::sync::Notify;
use wye_api::context::Modifier;
use wye_api::names::{GNOME_BUS_NAME, GNOME_OBJECT_PATH, SESSION_HELPER_INTERFACE};
use wye_api::picker::Placement;
use wye_api::proxy::Wye1Proxy;
use wye_service::platform::fake::FakePlatform;
use wye_service::platform::gnome_shell::{MECHANISM, ShellHelper};
use wye_service::platform::{
    ClipboardProvider as _, FocusSource as _, FocusedApp, ModifierSource as _, Platform,
    PlatformError, PointerSource as _,
};
use wye_service::{ServiceContext, run};

/// What the fake extension was asked.
#[derive(Debug, Default)]
struct Log {
    watch: Vec<bool>,
    written: Vec<String>,
    hold_write: Option<Arc<HeldWrite>>,
    /// Set by a test: the clipboard's text now comes with formatting.
    formatted: bool,
}

/// Lets a test resume a clipboard write after the service's reply deadline.
#[derive(Debug, Default)]
struct HeldWrite {
    dispatched: Notify,
    release: Notify,
    finished: Notify,
}

/// `SessionHelper1` as the extension serves it.
struct FakeHelper {
    clipboard: String,
    pointer: (i32, i32, String),
    modifiers: Vec<String>,
    focused: String,
    log: Arc<Mutex<Log>>,
    stalled_watch: Option<Arc<Notify>>,
}

#[zbus::interface(name = "dev.soldunov.wye.SessionHelper1")]
impl FakeHelper {
    fn query_pointer(&self) -> (i32, i32, String) {
        self.pointer.clone()
    }

    fn query_modifiers(&self) -> Vec<String> {
        self.modifiers.clone()
    }

    fn focused_app(&self) -> String {
        self.focused.clone()
    }

    fn read_clipboard(&self) -> String {
        self.clipboard.clone()
    }

    /// As the extension: nothing for a formatted copy.
    fn read_watched_clipboard(&self) -> String {
        if self.lock().formatted {
            String::new()
        } else {
            self.clipboard.clone()
        }
    }

    /// Writes manually copied `text` without a deadline.
    fn write_clipboard(&self, text: String) {
        self.lock().written.push(text);
    }

    /// Waits for any test hold and applies `text` only before `deadline_mono_us`.
    async fn rewrite_clipboard_until(&self, text: String, deadline_mono_us: u64) -> bool {
        let hold = self.lock().hold_write.clone();
        if let Some(hold) = &hold {
            hold.dispatched.notify_one();
            hold.release.notified().await;
        }
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        let applied = Duration::try_from(now).expect("valid clock").as_micros()
            < u128::from(deadline_mono_us);
        if applied {
            self.lock().written.push(text);
        }
        if let Some(hold) = hold {
            hold.finished.notify_one();
        }
        applied
    }

    /// Records the requested `watch` state, or signals that the call has stalled.
    async fn watch_clipboard(&self, watch: bool) {
        if let Some(started) = &self.stalled_watch {
            started.notify_one();
            std::future::pending::<()>().await;
        }
        self.lock().watch.push(watch);
    }
}

impl FakeHelper {
    fn lock(&self) -> std::sync::MutexGuard<'_, Log> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A fake extension on `bus` that owns the helper's name and, when `serves`,
/// answers it with `clipboard` as its text. Returns its connection and what
/// it was asked.
async fn start_extension(
    bus: &PrivateBus,
    clipboard: &str,
    serves: bool,
) -> (zbus::Connection, Arc<Mutex<Log>>) {
    let log = Arc::new(Mutex::new(Log::default()));
    let connection = if serves {
        let fake = FakeHelper {
            clipboard: clipboard.to_owned(),
            pointer: (640, 400, "Meta-0".to_owned()),
            modifiers: vec!["Ctrl".to_owned(), "Shift".to_owned()],
            focused: "org.gnome.Ptyxis.desktop".to_owned(),
            log: Arc::clone(&log),
            stalled_watch: None,
        };
        bus.serving(GNOME_OBJECT_PATH, fake).await
    } else {
        bus.connect().await
    };
    connection
        .request_name(GNOME_BUS_NAME)
        .await
        .expect("named");
    (connection, log)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext12_a_stalled_clipboard_watch_does_not_hold_up_the_replacement() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let started = Arc::new(Notify::new());
    let old = bus
        .serving(
            GNOME_OBJECT_PATH,
            FakeHelper {
                clipboard: String::new(),
                pointer: (0, 0, String::new()),
                modifiers: Vec::new(),
                focused: String::new(),
                log: Arc::default(),
                stalled_watch: Some(Arc::clone(&started)),
            },
        )
        .await;
    old.request_name(GNOME_BUS_NAME).await.expect("named");
    let service = bus.connect().await;
    let helper = ShellHelper::start(&service);
    helper.set_watching(true);
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("old helper received WatchClipboard");
    assert!(!helper.present(), "the old attachment has yet to settle");

    old.release_name(GNOME_BUS_NAME).await.expect("released");
    let (_new, log) = start_extension(&bus, "replacement", true).await;
    eventually("the replacement attaches and starts watching", || async {
        helper.read().await.ok().flatten().as_deref() == Some("replacement")
            && watches(&log) == [true]
    })
    .await;
}

/// The extension's unicast change signal, as `Gio.DBusConnection.emit_signal`
/// sends it with a destination.
async fn copied(extension: &zbus::Connection, to: &zbus::Connection, text: &str) {
    let destination = to.unique_name().expect("a unique name").to_owned();
    extension
        .emit_signal(
            Some(destination),
            GNOME_OBJECT_PATH,
            SESSION_HELPER_INTERFACE,
            "ClipboardChanged",
            &(text,),
        )
        .await
        .expect("sent");
}

/// Check that `happened` stays false for a while. A slow helper can only
/// make this pass, never fail, so it needs no settling time.
async fn never(what: &str, mut happened: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(300);
    while tokio::time::Instant::now() < deadline {
        assert!(!happened(), "unexpected: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn watches(log: &Arc<Mutex<Log>>) -> Vec<bool> {
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .watch
        .clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_extension_answers_every_query_while_it_runs() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let service = bus.connect().await;
    let helper = ShellHelper::start(&service);
    let mut presence = helper.presence();
    assert!(
        !helper.present(),
        "nothing to ask before the extension runs"
    );
    assert!(matches!(
        helper.read().await,
        Err(PlatformError::Unavailable(_))
    ));
    assert_eq!(helper.capabilities().read, None);

    let (extension, log) = start_extension(&bus, "  https://example.com/a \n", true).await;
    eventually("the helper finds the extension", || async {
        helper.present()
    })
    .await;
    assert!(presence.has_changed().expect("followed"), "announced");
    assert!(*presence.borrow_and_update());
    assert_eq!(helper.capabilities().read, Some(MECHANISM));
    assert_eq!(helper.capabilities().watch, Some(MECHANISM));
    assert_eq!(
        helper.read().await.expect("read"),
        Some("https://example.com/a".to_owned())
    );
    helper
        .write("https://example.com/b")
        .await
        .expect("written");
    assert_eq!(
        log.lock().unwrap_or_else(PoisonError::into_inner).written,
        vec!["https://example.com/b".to_owned()]
    );
    assert_eq!(
        helper.held().await,
        Some(vec![Modifier::Ctrl, Modifier::Shift])
    );
    assert_eq!(
        helper.pointer().await,
        Some(Placement {
            output: "Meta-0".to_owned(),
            x: 640,
            y: 400,
        })
    );
    assert_eq!(
        helper.focused().await,
        Some(FocusedApp {
            desktop_id: Some("org.gnome.Ptyxis.desktop".to_owned()),
            ..FocusedApp::default()
        })
    );

    extension
        .release_name(GNOME_BUS_NAME)
        .await
        .expect("released");
    eventually("the helper notices the extension left", || async {
        !helper.present()
    })
    .await;
    // Told just after the helper went.
    eventually("the extension leaving is announced", || async {
        presence.has_changed().expect("followed")
    })
    .await;
    assert!(!*presence.borrow());
    assert_eq!(helper.held().await, None);
    assert_eq!(helper.capabilities().write, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext12_clipboard_changes_come_only_while_a_rewrite_wants_them() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let service = bus.connect().await;
    let helper = ShellHelper::start(&service);
    let mut changes = helper.watch().expect("the helper can watch");
    let (extension, log) = start_extension(&bus, "", true).await;
    eventually("the helper finds the extension", || async {
        helper.present()
    })
    .await;
    eventually("the helper says it does not watch yet", || async {
        watches(&log) == [false]
    })
    .await;

    helper.set_watching(true);
    eventually("the extension is asked to watch", || async {
        watches(&log) == [false, true]
    })
    .await;
    let impostor = bus.connect().await;
    copied(&impostor, &service, "https://example.com/impostor").await;
    copied(&extension, &service, "two\nlines").await;
    copied(&extension, &service, "https://example.com/kept").await;
    let change = tokio::time::timeout(Duration::from_secs(2), changes.recv())
        .await
        .expect("a change in time")
        .expect("a change");
    assert_eq!(
        change.text, "https://example.com/kept",
        "only single lines, only from the extension, only while watching"
    );

    helper.set_watching(false);
    eventually("the extension is told to stop", || async {
        watches(&log) == [false, true, false]
    })
    .await;
    // A change the extension sends all the same is dropped.
    copied(&extension, &service, "https://example.com/ignored").await;
    never("a change while not watching", || {
        matches!(
            changes.try_recv(),
            Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
        )
    })
    .await;

    // A restarted Shell is told again what the service wants.
    helper.set_watching(true);
    extension
        .release_name(GNOME_BUS_NAME)
        .await
        .expect("released");
    eventually("gone", || async { !helper.present() }).await;
    let (_again, log) = start_extension(&bus, "", true).await;
    eventually("the new extension is asked to watch", || async {
        watches(&log) == [true]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_extension_without_the_helper_is_not_used() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let service = bus.connect().await;
    let helper = ShellHelper::start(&service);
    let (_extension, _log) = start_extension(&bus, "", false).await;
    never("the helper to use an extension without it", || {
        helper.present()
    })
    .await;
    assert_eq!(helper.capabilities().read, None);
}

/// A pre-upgrade helper with watched reads but no expiring writes (EXT-12).
struct LegacyHelper {
    clipboard: String,
    log: Arc<Mutex<Log>>,
}

#[zbus::interface(name = "dev.soldunov.wye.SessionHelper1")]
impl LegacyHelper {
    /// Returns the ordinary clipboard text.
    fn read_clipboard(&self) -> &str {
        &self.clipboard
    }

    /// Returns this helper's current plain `ReadWatchedClipboard` text.
    fn read_watched_clipboard(&self) -> &str {
        &self.clipboard
    }

    /// Replaces this helper's clipboard with `text`.
    fn write_clipboard(&mut self, text: &str) {
        text.clone_into(&mut self.clipboard);
    }

    /// Records the requested `watch` state.
    fn watch_clipboard(&self, watch: bool) {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .watch
            .push(watch);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext12_an_old_helper_keeps_manual_clipboard_access_until_reloaded() {
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let log = Arc::new(Mutex::new(Log::default()));
    let old = bus
        .serving(
            GNOME_OBJECT_PATH,
            LegacyHelper {
                clipboard: "https://example.com/old".to_owned(),
                log: Arc::clone(&log),
            },
        )
        .await;
    old.request_name(GNOME_BUS_NAME).await.expect("named");

    let session = bus.connect().await;
    let helper = ShellHelper::start(&session);
    helper.set_watching(true);
    eventually("the old helper attaches", || async { helper.present() }).await;
    assert_eq!(helper.capabilities().read, Some(MECHANISM));
    assert_eq!(helper.capabilities().write, Some(MECHANISM));
    assert_eq!(helper.capabilities().watch, None);
    assert_eq!(helper.read_replaceable().await.expect("no safe read"), None);
    assert_eq!(
        helper.read().await.expect("read").as_deref(),
        Some("https://example.com/old")
    );
    helper
        .write("https://example.com/new")
        .await
        .expect("written");
    assert_eq!(
        helper.read().await.expect("read").as_deref(),
        Some("https://example.com/new")
    );
    assert_eq!(watches(&log), [] as [bool; 0]);

    old.release_name(GNOME_BUS_NAME).await.expect("released");
    let (_new, log) = start_extension(&bus, "", true).await;
    eventually("the reloaded extension starts watching", || async {
        helper.capabilities().watch == Some(MECHANISM) && watches(&log) == [true]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext12_a_formatted_copy_of_the_same_link_is_not_rewritten() {
    const COPIED: &str = "https://example.com/a?utm_source=x&b=1";
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let desktop = Desktop::new();
    desktop.config("[extras]\nstrip-tracking-on-copy = true\n");
    let session = bus.connect().await;
    let (extension, log) = start_extension(&bus, COPIED, true).await;
    let ctx = ServiceContext::new(Platform {
        clipboard: Arc::new(ShellHelper::start(&session)),
        ..FakePlatform::new().platform()
    });
    run::use_environment(&ctx, desktop.environment());
    let (_service, _tasks) = run::start(bus.builder(), &ctx)
        .await
        .expect("service started");
    eventually("the extension is asked to watch", || async {
        watches(&log).last() == Some(&true)
    })
    .await;
    let written = || {
        log.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .written
            .clone()
    };

    // The plain copy is announced, and a formatted one takes its place.
    log.lock().unwrap_or_else(PoisonError::into_inner).formatted = true;
    copied(&extension, &session, COPIED).await;
    never("a rewrite over the formatted copy", || {
        !written().is_empty()
    })
    .await;

    log.lock().unwrap_or_else(PoisonError::into_inner).formatted = false;
    copied(&extension, &session, COPIED).await;
    eventually("the plain copy is rewritten", || async {
        written().contains(&"https://example.com/a?b=1".to_owned())
    })
    .await;
}

/// EXT-12, EXT-15: disabling a rewrite also protects against writes already on the bus.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext12_disabling_a_rewrite_discards_a_dispatched_shell_write() {
    const COPIED: &str = "https://example.com/a?utm_source=x&b=1";
    let Some(bus) = PrivateBus::start() else {
        return;
    };
    let desktop = Desktop::new();
    desktop.config("[extras]\nstrip-tracking-on-copy = true\n");
    let session = bus.connect().await;
    let (extension, log) = start_extension(&bus, COPIED, true).await;
    let hold = Arc::new(HeldWrite::default());
    log.lock().expect("log").hold_write = Some(Arc::clone(&hold));
    let ctx = ServiceContext::new(Platform {
        clipboard: Arc::new(ShellHelper::start(&session)),
        ..FakePlatform::new().platform()
    });
    run::use_environment(&ctx, desktop.environment());
    let (_service, _tasks) = run::start(bus.builder(), &ctx).await.expect("service");
    eventually("the extension is watching", || async {
        watches(&log).last() == Some(&true)
    })
    .await;
    copied(&extension, &session, COPIED).await;
    tokio::time::timeout(Duration::from_secs(5), hold.dispatched.notified())
        .await
        .expect("Shell received the rewrite");

    let client = bus.connect().await;
    let wye = Wye1Proxy::new(&client).await.expect("proxy");
    wye.update_config(r#"{"extras":{"strip-tracking-on-copy":false}}"#, 0)
        .await
        .expect("rewrites disabled");
    hold.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), hold.finished.notified())
        .await
        .expect("Shell handled the queued write");
    assert_eq!(log.lock().expect("log").written, [] as [String; 0]);
}
