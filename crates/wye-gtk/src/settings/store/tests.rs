use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::json;
use wye_api::names::{BUS_NAME, OBJECT_PATH};
use wye_ui_model::settings::menu::Surface;
use wye_ui_model::test_support::bus::PrivateBus;

use super::*;
use crate::rules::transfer::{self, Outcome};

/// A writable store on `config`, as a fixture loads it.
pub(crate) fn store_with(config: &Value) -> SettingsStore {
    let store = SettingsStore::new();
    store
        .load_fixture(&json!({"config": config, "status": {"config": {"writable": true}}}))
        .expect("a fixture");
    store
}

#[test]
fn values_are_read_by_dotted_path() {
    let store = store_with(&json!({"general": {"tray-icon": "wye", "show-tray-icon": false}}));
    assert_eq!(
        store.string_value("general.tray-icon", "primary-browser"),
        "wye"
    );
    assert!(!store.bool_value("general.show-tray-icon", true));
    assert!(store.bool_value("general.launch-at-login", true), "default");
    assert!(store.writable());
    assert!(store.loaded());
    assert!(store.offline());
}

#[test]
fn set_06_a_change_shows_at_once_and_stays_local_offline() {
    let store = store_with(&json!({"general": {"show-tray-icon": true}}));
    let seen = std::rc::Rc::new(std::cell::Cell::new(0));
    store.connect_changed(glib::clone!(
        #[strong]
        seen,
        move |_| seen.set(seen.get() + 1)
    ));
    store.set_value("general.show-tray-icon", json!(false));
    assert!(!store.bool_value("general.show-tray-icon", true));
    assert_eq!(seen.get(), 1);
    assert!(store.error().is_empty());
}

#[test]
fn loading_shows_loaded_already() {
    // A widget that reads `loaded` in its `changed` callback (the
    // callout, the default-browser button) sees it true.
    let store = SettingsStore::new();
    let seen = std::rc::Rc::new(std::cell::Cell::new(false));
    store.connect_changed(glib::clone!(
        #[strong]
        seen,
        move |store| seen.set(store.loaded())
    ));
    store.load_fixture(&json!({})).expect("a fixture");
    assert!(seen.get());
}

#[test]
fn a_bad_path_shows_an_error_and_changes_nothing() {
    let store = store_with(&json!({}));
    store.set_value("General.X", json!(1));
    assert!(!store.error().is_empty());
    store.clear_error();
    assert!(store.error().is_empty());
}

#[test]
fn blk_09_a_dismissed_callout_stays_dismissed() {
    let store = store_with(&json!({}));
    assert!(!store.callout_dismissed("general-links"));
    store.dismiss_callout("general-links");
    assert!(store.callout_dismissed("general-links"));
}

#[test]
fn set_08_the_last_page_is_remembered() {
    let store = store_with(&json!({}));
    store.remember_page("rules");
    assert_eq!(
        store.with_snapshot(|s| s.status.ui_state.last_page.clone()),
        Some("rules".to_owned())
    );
}

#[test]
fn tgt_01_the_closed_row_names_the_current_target() {
    let store = SettingsStore::new();
    store
        .load_fixture(&json!({
            "config": {"browsers": {"primary": {"app": "firefox.desktop"}}},
            "targets": {"targets": [
                {"target": {"picker": true}, "kind": "picker", "name": "Picker"},
                {"target": {"app": "firefox.desktop"}, "kind": "app", "name": "Firefox", "icon": "firefox"}
            ]}
        }))
        .expect("fixture");
    let current = store.value("browsers.primary").expect("set");
    let row = store.target_label(Surface::Browsers, &current, "");
    assert_eq!(
        (row.label.as_str(), row.icon.as_str()),
        ("Firefox", "firefox")
    );
    let rows = store.target_menu(Surface::Browsers, &current, "");
    assert!(rows.iter().any(|row| row.checked && row.label == "Firefox"));
}

#[test]
fn a_handler_goes_with_its_owner() {
    // A row built again must not stay connected, with what it captured.
    let store = store_with(&json!({}));
    let captured = std::rc::Rc::new(std::cell::Cell::new(0));
    let owner = glib::Object::new::<glib::Object>();
    store.connect_changed_while(
        &owner,
        glib::clone!(
            #[strong]
            captured,
            move |_| captured.set(captured.get() + 1)
        ),
    );
    store.set_value("general.show-tray-icon", json!(false));
    assert_eq!(captured.get(), 1);
    assert_eq!(std::rc::Rc::strong_count(&captured), 2);
    drop(owner);
    store.set_value("general.show-tray-icon", json!(true));
    assert_eq!(captured.get(), 1, "not run once the owner is gone");
    assert_eq!(
        std::rc::Rc::strong_count(&captured),
        1,
        "what the handler captured is released"
    );
}

/// The service after another writer saved behind this window's save.
struct Overtaken;

#[zbus::interface(name = "dev.soldunov.wye1")]
#[allow(
    clippy::unused_self,
    reason = "a D-Bus interface's members take the object"
)]
impl Overtaken {
    /// The `Status` property.
    #[zbus(property)]
    fn status(&self) -> String {
        "{}".to_owned()
    }

    /// The `ConfigRevision` property.
    #[zbus(property)]
    fn config_revision(&self) -> u64 {
        3
    }

    /// The `InventoryRevision` property.
    #[zbus(property)]
    fn inventory_revision(&self) -> u64 {
        1
    }

    /// `UpdateConfig`: the window's save is revision 2.
    fn update_config(&self, merge_patch: &str, base_revision: u64) -> u64 {
        tracing::debug!(merge_patch, base_revision, "saved");
        2
    }

    /// `GetConfig`: the other writer's.
    fn get_config(&self) -> (String, u64) {
        (json!({"general": {"tray-icon": "theirs"}}).to_string(), 3)
    }

    /// `GetTargets`: none.
    fn get_targets(&self) -> String {
        json!({"targets": []}).to_string()
    }

    /// `GetServices`: none.
    fn get_services(&self) -> String {
        json!({"services": []}).to_string()
    }
}

#[test]
fn set_06_the_service_is_read_again_after_the_last_save() {
    let bus = PrivateBus::start();
    let runtime = service::new_runtime().expect("a runtime");
    let (_fake, client) = runtime.block_on(serve(&bus, Overtaken));
    service::with_bus(runtime.handle().clone(), client, || {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let store = SettingsStore::new();
                store.set_value("general.tray-icon", json!("mine"));
                assert_eq!(store.string_value("general.tray-icon", ""), "mine");
                while !store.loaded() {
                    context.iteration(true);
                }
                assert_eq!(store.string_value("general.tray-icon", ""), "theirs");
                assert_eq!(store.inventory_revision(), 1);
            })
            .expect("the test owns its context");
    });
}

/// A service whose first SET-06 write waits for a release from the test.
#[derive(Default)]
struct DelayedWrites {
    release: tokio::sync::Notify,
    count: AtomicU32,
    held: std::sync::Mutex<Value>,
}

#[zbus::interface(name = "dev.soldunov.wye1")]
impl DelayedWrites {
    /// Accept `merge_patch` at `base_revision` after the test releases the
    /// first write. Return the new revision.
    async fn update_config(&self, merge_patch: &str, base_revision: u64) -> u64 {
        if self.count.fetch_add(1, Ordering::SeqCst) == 0 {
            self.release.notified().await;
        }
        let patch = serde_json::from_str(merge_patch).expect("a merge patch");
        let mut held = self.held.lock().expect("lock");
        *held = wye_core::merge_patch::apply(&held, &patch);
        base_revision + 1
    }

    /// Return the state and revision after the service accepted the writes.
    fn get_config(&self) -> (String, u64) {
        let count = self.count.load(Ordering::SeqCst);
        (
            self.held.lock().expect("lock").to_string(),
            u64::from(count),
        )
    }
}

/// SET-06: quit waits for the follower and refuses edits during the drain.
#[test]
fn set_06_quit_waits_for_both_writes_when_the_first_reply_is_delayed() {
    let bus = PrivateBus::start();
    let runtime = service::new_runtime().expect("a runtime");
    let (fake, client) = runtime.block_on(serve(&bus, DelayedWrites::default()));
    let interface = runtime.block_on(
        fake.object_server()
            .interface::<_, DelayedWrites>(OBJECT_PATH),
    );
    let interface = interface.expect("interface");
    service::with_bus(runtime.handle().clone(), client, || {
        glib::MainContext::new().block_on(async {
            let store = SettingsStore::new();
            store.set_value("general.show-tray-icon", json!(false));
            store.set_value("general.launch-at-login", json!(false));
            store.freeze_edits_for_quit();
            let mut drain = std::pin::pin!(store.drain_for_quit());
            assert!(futures_lite::future::poll_once(&mut drain).await.is_none());
            store.set_value("general.launch-at-login", json!(true));
            assert!(!store.bool_value("general.launch-at-login", true));
            interface.get().await.release.notify_one();
            assert_eq!(drain.await, None);
            let (wire, revision) = interface.get().await.get_config();
            assert_eq!(revision, 2);
            assert_eq!(
                serde_json::from_str::<Value>(&wire).expect("saved configuration"),
                json!({"general": {"show-tray-icon": false, "launch-at-login": false}})
            );
        });
    });
}

/// A service whose `GetDefaults` waits for a release from the test.
#[derive(Default)]
struct DelayedDefaults {
    release: tokio::sync::Notify,
    saved: std::sync::Mutex<Vec<Value>>,
}

#[zbus::interface(name = "dev.soldunov.wye1")]
impl DelayedDefaults {
    /// The defaults of `section`, once released: one key.
    async fn get_defaults(&self, section: &str) -> String {
        tracing::debug!(section, "asked");
        self.release.notified().await;
        json!({"open": ["Return"]}).to_string()
    }

    /// Take the write `merge_patch` and return the next revision.
    fn update_config(&self, merge_patch: &str, base_revision: u64) -> u64 {
        let patch = serde_json::from_str(merge_patch).expect("a merge patch");
        self.saved.lock().expect("lock").push(patch);
        base_revision + 1
    }
}

/// KEY-04, SET-06: a quit waits for a reset still reading its defaults, and
/// for the write that follows.
#[test]
fn key_04_set_06_quit_waits_for_a_reset_and_saves_it() {
    let bus = PrivateBus::start();
    let runtime = service::new_runtime().expect("a runtime");
    let (fake, client) = runtime.block_on(serve(&bus, DelayedDefaults::default()));
    let interface = runtime.block_on(
        fake.object_server()
            .interface::<_, DelayedDefaults>(OBJECT_PATH),
    );
    let interface = interface.expect("interface");
    service::with_bus(runtime.handle().clone(), client, || {
        glib::MainContext::new().block_on(async {
            let store = SettingsStore::new();
            store.reset_section("picker.keys");
            store.freeze_edits_for_quit();
            let mut drain = std::pin::pin!(store.drain_for_quit());
            assert!(futures_lite::future::poll_once(&mut drain).await.is_none());
            interface.get().await.release.notify_one();
            assert_eq!(drain.await, None);
            let saved = interface.get().await.saved.lock().expect("lock").clone();
            assert_eq!(saved, [json!({"picker": {"keys": {"open": ["Return"]}}})]);
        });
    });
}

/// A service that takes every write, noting the revision it was made on, and
/// answers no read of the configuration.
#[derive(Default)]
struct Unread {
    bases: std::sync::Mutex<Vec<u64>>,
}

#[zbus::interface(name = "dev.soldunov.wye1")]
impl Unread {
    /// Take the write on `base_revision` and return the next revision.
    fn update_config(&self, merge_patch: &str, base_revision: u64) -> u64 {
        tracing::debug!(merge_patch, base_revision, "saved");
        self.bases.lock().expect("lock").push(base_revision);
        base_revision + 1
    }

    /// Never answers.
    #[allow(
        clippy::unused_self,
        reason = "a D-Bus interface's members take the object"
    )]
    async fn get_config(&self) -> (String, u64) {
        std::future::pending().await
    }
}

/// SET-06: a queued change waits for the write before it and for no read, and
/// goes out unchecked when it replaces no list.
#[test]
fn set_06_a_queued_change_is_sent_when_no_read_answers() {
    let bus = PrivateBus::start();
    let runtime = service::new_runtime().expect("a runtime");
    let (fake, client) = runtime.block_on(serve(&bus, Unread::default()));
    let interface = runtime.block_on(fake.object_server().interface::<_, Unread>(OBJECT_PATH));
    let interface = interface.expect("interface");
    service::with_bus(runtime.handle().clone(), client, || {
        glib::MainContext::new().block_on(async {
            let store = SettingsStore::new();
            store.set_value("general.show-tray-icon", json!(false));
            store.set_value("general.launch-at-login", json!(false));
            store.freeze_edits_for_quit();
            assert_eq!(store.drain_for_quit().await, None);
            assert_eq!(*interface.get().await.bases.lock().expect("lock"), [0, 0]);
        });
    });
}

/// A service whose `SetShortcut` waits for a release from the test and then
/// refuses.
#[derive(Default)]
struct Refusing {
    release: tokio::sync::Notify,
}

#[zbus::interface(name = "dev.soldunov.wye1")]
impl Refusing {
    /// Refuse binding `action` to `binding` once released.
    async fn set_shortcut(&self, action: &str, binding: &str) -> Result<(), wye_api::Error> {
        self.release.notified().await;
        Err(wye_api::Error::failed(format!(
            "cannot bind {action} to {binding}"
        )))
    }
}

/// SET-06: quit waits for a global shortcut still being bound and reports
/// its refusal.
#[test]
fn set_06_quit_waits_for_a_shortcut_on_its_way() {
    let bus = PrivateBus::start();
    let runtime = service::new_runtime().expect("a runtime");
    let (fake, client) = runtime.block_on(serve(&bus, Refusing::default()));
    let interface = runtime.block_on(fake.object_server().interface::<_, Refusing>(OBJECT_PATH));
    let interface = interface.expect("interface");
    service::with_bus(runtime.handle().clone(), client, || {
        glib::MainContext::new().block_on(async {
            let store = SettingsStore::new();
            store.set_shortcut("menu", "Meta+W", || {});
            store.freeze_edits_for_quit();
            let mut drain = std::pin::pin!(store.drain_for_quit());
            assert!(futures_lite::future::poll_once(&mut drain).await.is_none());
            interface.get().await.release.notify_one();
            let reported = drain.await.expect("reported");
            assert!(reported.sentence().contains("Meta+W"), "{reported:?}");
        });
    });
}

/// A service whose first `GetShortcuts` waits for a release from the test.
#[derive(Default)]
struct SlowShortcuts {
    release: tokio::sync::Notify,
    reads: AtomicU32,
}

#[zbus::interface(name = "dev.soldunov.wye1")]
impl SlowShortcuts {
    /// No mechanism the first time, X11 afterwards.
    async fn get_shortcuts(&self) -> String {
        let mechanism = if self.reads.fetch_add(1, Ordering::SeqCst) == 0 {
            self.release.notified().await;
            "none"
        } else {
            "x11"
        };
        json!({"mechanism": mechanism, "bindings": []}).to_string()
    }
}

#[test]
fn adv_05_an_older_answer_never_replaces_newer_shortcuts() {
    let bus = PrivateBus::start();
    let runtime = service::new_runtime().expect("a runtime");
    let (fake, client) = runtime.block_on(serve(&bus, SlowShortcuts::default()));
    let interface = runtime.block_on(
        fake.object_server()
            .interface::<_, SlowShortcuts>(OBJECT_PATH),
    );
    let interface = interface.expect("interface");
    service::with_bus(runtime.handle().clone(), client, || {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let store = SettingsStore::new();
                let shown = Rc::new(RefCell::new(Vec::new()));
                let read = || {
                    let shown = Rc::clone(&shown);
                    store.shortcuts(move |wire| shown.borrow_mut().push(wire.map(|w| w.mechanism)));
                };
                read();
                while runtime
                    .block_on(interface.get())
                    .reads
                    .load(Ordering::SeqCst)
                    == 0
                {
                    context.iteration(false);
                }
                read();
                while shown.borrow().is_empty() {
                    context.iteration(false);
                }
                runtime.block_on(interface.get()).release.notify_one();
                while Rc::strong_count(&shown) > 1 {
                    context.iteration(false);
                }
                assert_eq!(
                    *shown.borrow(),
                    [Some(wye_api::shortcuts::ShortcutMechanism::X11)]
                );
            })
            .expect("the test owns its context");
    });
}

/// A service that notes the calls it gets.
#[derive(Default)]
struct Noting(std::sync::Mutex<Vec<&'static str>>);

impl Noting {
    /// Note `call`.
    fn note(&self, call: &'static str) {
        self.0.lock().expect("lock").push(call);
    }
}

#[zbus::interface(name = "dev.soldunov.wye1")]
impl Noting {
    /// The first thing a read asks for.
    #[zbus(property)]
    fn status(&self) -> String {
        self.note("Status");
        "{}".to_owned()
    }

    /// Take every write.
    fn update_config(&self, merge_patch: &str, base_revision: u64) -> u64 {
        tracing::debug!(merge_patch, base_revision, "saved");
        self.note("UpdateConfig");
        1
    }

    /// `Quit`.
    fn quit(&self) {
        self.note("Quit");
    }
}

/// KEY-50: Ctrl+Q right after an edit. The service is asked to quit once it
/// answered the edit, and no call after that starts it again.
#[test]
fn key_50_the_service_quits_after_the_write_and_is_not_called_again() {
    let bus = PrivateBus::start();
    let runtime = service::new_runtime().expect("a runtime");
    let (fake, client) = runtime.block_on(serve(&bus, Noting::default()));
    let interface = runtime.block_on(fake.object_server().interface::<_, Noting>(OBJECT_PATH));
    let interface = interface.expect("interface");
    service::with_bus(runtime.handle().clone(), client, || {
        glib::MainContext::new().block_on(async {
            let store = SettingsStore::new();
            store.set_value("general.show-tray-icon", json!(false));
            store.freeze_edits_for_quit();
            assert_eq!(store.drain_for_quit().await, None);
            store.refresh();
            let (done, asked) = tokio::sync::oneshot::channel();
            service::quit_service(move || done.send(()).expect("awaited"));
            asked.await.expect("answered");
            let (done, late) = tokio::sync::oneshot::channel();
            service::request(
                |proxy| async move { proxy.quit().await },
                move |answer| done.send(answer).expect("awaited"),
            );
            assert!(late.await.expect("answered").is_err());
            let calls = interface.get().await.0.lock().expect("lock").clone();
            assert_eq!(calls, ["UpdateConfig", "Quit"]);
        });
    });
}

/// A service that counts the rules files it imports.
#[derive(Default)]
struct Importing(AtomicU32);

#[zbus::interface(name = "dev.soldunov.wye1")]
impl Importing {
    /// `ImportRules`: one rule added.
    fn import_rules(&self, text: &str) -> u32 {
        tracing::debug!(text, "imported");
        self.0.fetch_add(1, Ordering::SeqCst);
        1
    }
}

/// Import the rules file at `path` through `store`, noting its outcome in
/// `ended`.
fn import(store: &SettingsStore, path: &std::path::Path, ended: &Rc<RefCell<Vec<Outcome>>>) {
    let ended = Rc::clone(ended);
    transfer::import_file(store, gtk::gio::File::for_path(path), move |outcome| {
        ended.borrow_mut().push(outcome);
    });
}

/// RUL-02, SET-06: quit waits for an import from the moment its file is
/// chosen, reports a file that cannot be read, and none chosen afterwards is
/// imported.
#[test]
fn rul_02_set_06_quit_waits_for_an_import_from_the_chosen_file_on() {
    let bus = PrivateBus::start();
    let path = std::env::temp_dir().join(format!("wye-gtk-import-{}.toml", std::process::id()));
    std::fs::write(&path, "").expect("a rules file");
    let runtime = service::new_runtime().expect("a runtime");
    let (fake, client) = runtime.block_on(serve(&bus, Importing::default()));
    let interface = runtime.block_on(fake.object_server().interface::<_, Importing>(OBJECT_PATH));
    let interface = interface.expect("interface");
    service::with_bus(runtime.handle().clone(), client, || {
        glib::MainContext::new().block_on(async {
            let store = SettingsStore::new();
            let ended = Rc::default();
            import(&store, &path, &ended);
            import(&store, &path.with_extension("missing"), &ended);
            store.freeze_edits_for_quit();
            import(&store, &path, &ended);
            let reported = store.drain_for_quit().await.expect("the unread file");
            assert!(
                reported.sentence().contains("Cannot read the file"),
                "{reported:?}"
            );
            assert_eq!(interface.get().await.0.load(Ordering::SeqCst), 1);
            let ended = ended.borrow();
            assert_eq!(ended.len(), 2, "{ended:?}");
            assert!(ended.contains(&Outcome::Imported(1)), "{ended:?}");
        });
    });
    std::fs::remove_file(path).expect("removed");
}

/// `fake` served as the service on `bus`, and a client's connection to it.
pub(crate) async fn serve<I: zbus::object_server::Interface>(
    bus: &PrivateBus,
    fake: I,
) -> (zbus::Connection, zbus::Connection) {
    let service = bus
        .builder()
        .name(BUS_NAME)
        .expect("name")
        .serve_at(OBJECT_PATH, fake)
        .expect("served")
        .build()
        .await
        .expect("service");
    (service, bus.builder().build().await.expect("client"))
}

/// SET-06: quit reports a write refused while it waited, even one answered
/// before this window's drain began, and not an error shown before.
#[test]
fn set_06_quit_reports_only_writes_refused_while_it_waits() {
    glib::MainContext::new().block_on(async {
        let store = SettingsStore::new();
        store.write_failed(&wye_api::Error::failed("an earlier refusal"));
        store.freeze_edits_for_quit();
        assert_eq!(store.drain_for_quit().await, None, "already shown");
        store.write_failed(&wye_api::Error::failed("refused during the quit"));
        let reported = store.drain_for_quit().await.expect("reported");
        assert!(
            reported.sentence().contains("refused during the quit"),
            "{reported:?}"
        );
    });
}

#[test]
fn set_08_the_last_page_is_there_when_loaded_is_announced() {
    let store = SettingsStore::new();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
    store.connect_loaded_notify(glib::clone!(
        #[strong]
        seen,
        move |store| {
            seen.replace(store.with_snapshot(|s| s.status.ui_state.last_page.clone()));
        }
    ));
    store
        .load_fixture(&json!({"status": {"uiState": {"lastPage": "advanced"}}}))
        .expect("a fixture");
    assert_eq!(*seen.borrow(), Some("advanced".to_owned()));
}
