use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use wye_api::names::{BUS_NAME, OBJECT_PATH};

use super::*;
use crate::service::{Service, classify};
use crate::test_support::bus::PrivateBus;

/// A service in memory: revisions, canned replies, calls recorded. Clones
/// record together.
#[derive(Debug, Clone)]
struct Fake {
    calls: Arc<Mutex<Vec<String>>>,
    history_revision: u64,
    inventory_revision: u64,
    config_revision: u64,
    read_only: bool,
    /// Every read of the history fails.
    unreadable: bool,
}

impl Fake {
    /// A service at `history_revision` and `inventory_revision`, with
    /// `ConfigRevision` 9, that refuses nothing.
    fn at(history_revision: u64, inventory_revision: u64) -> Self {
        Self {
            calls: Arc::default(),
            history_revision,
            inventory_revision,
            config_revision: 9,
            read_only: false,
            unreadable: false,
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("lock").clone()
    }

    fn record(&self, call: impl Into<String>) {
        self.calls.lock().expect("lock").push(call.into());
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "the fake service answers at once; the trait's methods are async"
)]
impl Api for Fake {
    async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
        self.record(format!("update {patch} @{base}"));
        if self.read_only {
            return Err(Error::ReadOnly("home-manager".into()));
        }
        Ok(base + 1)
    }

    async fn history_revision(&self) -> Result<u64, Error> {
        Ok(self.history_revision)
    }

    async fn config_revision(&self) -> Result<u64, Error> {
        Ok(self.config_revision)
    }

    async fn inventory_revision(&self) -> Result<u64, Error> {
        Ok(self.inventory_revision)
    }

    /// One entry, unless the history is `unreadable`.
    async fn get_history(&self) -> Result<String, Error> {
        self.record("get-history");
        if self.unreadable {
            return Err(Error::failed("no answer"));
        }
        Ok(r#"{"enabled": true, "entries": [{"id": 4}]}"#.to_owned())
    }

    async fn get_targets(&self) -> Result<String, Error> {
        self.record("get-targets");
        Ok(r#"{"targets": []}"#.to_owned())
    }

    async fn clear_history(&self) -> Result<(), Error> {
        self.record("clear");
        Ok(())
    }

    async fn delete_history_entry(&self, id: u64) -> Result<(), Error> {
        self.record(format!("delete {id}"));
        Ok(())
    }

    async fn reopen_history_entry(&self, id: u64, how: &str) -> Result<(), Error> {
        self.record(format!("reopen {id} {how}"));
        Ok(())
    }

    async fn show_window(&self, window: &str, argument: &str) -> Result<(), Error> {
        self.record(format!("show {window} {argument}"));
        Ok(())
    }
}

/// DLG-HIS-01: the poll costs three property reads.
#[tokio::test]
async fn nothing_is_read_while_both_revisions_are_known() {
    let fake = Fake::at(3, 2);
    let known = Known {
        history: 3,
        inventory: 2,
        config: 9,
    };
    assert_eq!(poll(&fake, known).await.expect("poll"), None);
    assert_eq!(fake.calls(), [] as [String; 0]);
}

#[tokio::test]
async fn a_new_history_revision_reads_the_history_only() {
    let fake = Fake::at(4, 2);
    let known = Known {
        history: 3,
        inventory: 2,
        config: 9,
    };
    let update = poll(&fake, known).await.expect("poll").expect("update");
    assert_eq!(fake.calls(), ["get-history"]);
    let next = update.apply(&Snapshot::default());
    assert_eq!(next.history.entries.len(), 1);
    assert_eq!(next.known.history, 4);
    assert_eq!(next.known.inventory, 0);
}

/// DLG-HIS-04: switching history off moves `ConfigRevision` only, and the
/// window must turn to "History Is Off".
#[tokio::test]
async fn a_configuration_change_reads_the_history_again() {
    let fake = Fake::at(3, 2);
    let known = Known {
        history: 3,
        inventory: 2,
        config: 8,
    };
    let update = poll(&fake, known).await.expect("poll").expect("update");
    assert_eq!(fake.calls(), ["get-history"]);
    let next = update.apply(&Snapshot::default());
    assert_eq!(next.known.config, 9);
    assert_eq!(next.known.history, 3);
}

#[tokio::test]
async fn the_first_poll_reads_everything() {
    let fake = Fake::at(1, 1);
    let update = poll(&fake, Known::default())
        .await
        .expect("poll")
        .expect("update");
    assert_eq!(fake.calls(), ["get-history", "get-targets"]);
    let next = update.apply(&Snapshot::default());
    assert_eq!(
        next.known,
        Known {
            history: 1,
            inventory: 1,
            config: 9,
        }
    );
}

#[test]
fn an_update_keeps_what_it_does_not_name() {
    let base = Snapshot {
        history: History {
            enabled: true,
            entries: Vec::new(),
        },
        known: Known {
            history: 1,
            inventory: 5,
            config: 9,
        },
        ..Snapshot::default()
    };
    let update = Update {
        history: None,
        targets: Some((TargetInventory::default(), 6)),
    };
    let next = update.apply(&base);
    assert!(next.history.enabled);
    assert_eq!(next.known.inventory, 6);
    assert_eq!(next.known.history, 1);
}

/// DLG-HIS-01, DLG-HIS-03.
#[tokio::test]
async fn the_actions_call_the_service_and_reload() {
    let known = Known {
        history: 3,
        inventory: 2,
        config: 9,
    };
    for (action, first) in [
        (Action::Clear, "clear"),
        (Action::Delete(7), "delete 7"),
        (Action::Reopen(7, Reopen::Picker), "reopen 7 picker"),
        (
            Action::Reopen(7, Reopen::SameTarget),
            "reopen 7 same-target",
        ),
    ] {
        let fake = Fake::at(4, 2);
        let next = run(fake.clone(), action, known).await.expect("run");
        assert_eq!(fake.calls(), [first], "{first}");
        let next = next.expect("something to read");
        assert_eq!(next.known, known, "{first}");
        let update = next.read().await.expect("read");
        assert_eq!(fake.calls(), [first, "get-history"], "{first}");
        assert!(update.is_some());
    }
}

/// SET-06: a history that cannot be read after a change went through is not the
/// change's failure.
#[tokio::test]
async fn set_06_a_change_succeeds_when_get_history_fails_after_it() {
    let mut fake = Fake::at(4, 2);
    fake.unreadable = true;
    let next = run(fake.clone(), Action::Clear, Known::default())
        .await
        .expect("cleared")
        .expect("something to read");
    assert_eq!(fake.calls(), ["clear"]);
    let read = next.read().await;
    assert!(matches!(read, Err(Error::Failed(_))), "{read:?}");
    assert_eq!(fake.calls(), ["clear", "get-history"]);
}

/// DLG-HIS-04, ADV-09.
#[tokio::test]
async fn turning_history_on_patches_the_configuration_and_reads_everything() {
    let fake = Fake::at(1, 1);
    let known = Known {
        history: 1,
        inventory: 1,
        config: 9,
    };
    let next = run(fake.clone(), Action::TurnOn, known)
        .await
        .expect("run")
        .expect("something to read");
    next.read().await.expect("read");
    assert_eq!(
        fake.calls(),
        [
            r#"update {"advanced":{"history":true}} @0"#,
            "get-history",
            "get-targets"
        ]
    );
}

#[tokio::test]
async fn a_read_only_configuration_refuses_turning_history_on() {
    let mut fake = Fake::at(1, 1);
    fake.read_only = true;
    let result = run(fake, Action::TurnOn, Known::default()).await;
    assert!(matches!(result, Err(Error::ReadOnly(_))), "{result:?}");
}

/// DLG-HIS-03.
#[tokio::test]
async fn create_rule_opens_the_rule_editor_with_the_prefill() {
    let fake = Fake::at(1, 1);
    let prefill = r#"{"domain":"github.com","sourceApp":null}"#.to_owned();
    let next = run(
        fake.clone(),
        Action::CreateRule {
            prefill: prefill.clone(),
        },
        Known::default(),
    )
    .await
    .expect("run");
    assert!(next.is_none(), "{next:?}");
    assert_eq!(fake.calls(), [format!("show rule-editor {prefill}")]);
}

/// A service on the bus that takes every action and refuses every read, which
/// it counts.
#[derive(Default)]
struct Unreadable(Arc<AtomicUsize>);

#[allow(
    clippy::unused_self,
    reason = "zbus calls every method on the served object; the actions keep nothing"
)]
#[zbus::interface(name = "dev.soldunov.wye1")]
impl Unreadable {
    /// Count the read and refuse it.
    #[zbus(property)]
    fn history_revision(&self) -> zbus::fdo::Result<u64> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(zbus::fdo::Error::Failed("unreadable".into()))
    }

    /// Forget nothing, and say it went well.
    fn clear_history(&self) {}

    /// Show nothing of `window` and `argument`, and say it went well.
    fn show_window(&self, window: &str, argument: &str) {
        tracing::debug!(window, argument, "shown");
    }
}

/// Serve `service` under the service's name on `bus`.
async fn serve(bus: &PrivateBus, service: Unreadable) -> zbus::Connection {
    let builder = bus.builder().name(BUS_NAME).expect("name");
    let builder = builder.serve_at(OBJECT_PATH, service).expect("served");
    builder.build().await.expect("service")
}

/// A host's window in memory.
#[derive(Default)]
struct FakeWindow {
    epoch: u64,
    /// Whether each change went through, in the order they settled.
    settled: Vec<bool>,
    /// The read the window was told to do.
    next: Option<FollowUp<Wye1Proxy<'static>>>,
    /// The error on screen.
    error: Option<String>,
}

impl HistoryWindow for FakeWindow {
    /// The epoch the test set.
    fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Keep whether the change was `refused`.
    fn settle(&mut self, refused: Option<&Error>) {
        self.settled.push(refused.is_none());
    }

    /// Keep `read` for the test to run.
    fn follow_up(&mut self, read: FollowUp<Wye1Proxy<'static>>) {
        self.next = Some(read);
    }

    /// Keep the error of `result`; a success clears the last one.
    fn received(&mut self, result: Result<Option<Update>, Error>) {
        self.error = result.err().map(|error| classify(&error).1);
    }
}

impl FakeWindow {
    /// Carry out `action` on `service` and take its answer, as asked for in the
    /// epoch `asked`.
    async fn act(&mut self, service: &Service, asked: u64, action: Action) {
        let write = action.is_write();
        let known = Known::default();
        let answer = service.call(|proxy| run(proxy, action, known)).await;
        answered(self, asked, write, answer);
    }
}

/// SET-06: a read that fails after a change went through is not the change's
/// failure; the window shows it like any other failed refresh.
#[tokio::test]
async fn set_06_a_change_settles_with_its_own_answer_before_the_read() {
    let bus = PrivateBus::start();
    let reads = Arc::default();
    let _running = serve(&bus, Unreadable(Arc::clone(&reads))).await;
    let service = Service::new(bus.builder().build().await.expect("client"));
    let mut window = FakeWindow::default();
    window.act(&service, 0, Action::Clear).await;
    assert_eq!(window.settled, [true]);
    assert_eq!(reads.load(Ordering::SeqCst), 0, "settled before the read");
    let read = window.next.take().expect("something to read");
    refreshed(&mut window, 0, read.read().await);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(window.settled, [true]);
    assert!(window.error.is_some(), "the refresh failed");
}

/// TRAY-17: the read after a change goes to the service that made it. Once
/// that one left, D-Bus is not asked to start another, and one that runs by
/// then is not asked either.
#[tokio::test]
async fn tray_17_the_read_after_a_change_starts_and_asks_no_other_service() {
    for replaced in [false, true] {
        let bus = PrivateBus::start();
        let first = serve(&bus, Unreadable::default()).await;
        let owner = first.unique_name().expect("on a bus").to_string();
        let service = Service::new(bus.builder().build().await.expect("client"));
        let mut window = FakeWindow::default();
        window.act(&service, 0, Action::Clear).await;
        first.close().await.expect("left");
        let reads = Arc::default();
        let _next = if replaced {
            Some(serve(&bus, Unreadable(Arc::clone(&reads))).await)
        } else {
            None
        };
        let read = window.next.take().expect("something to read");
        refreshed(&mut window, 0, read.read().await);
        let error = window.error.expect("nobody answers");
        assert!(error.contains(&owner), "asked for {owner} only: {error}");
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        assert_eq!(window.settled, [true]);
    }
}

/// DLG-HIS-01: an action or a read asked of an earlier service leaves the error
/// of a later refresh on screen when it succeeds, and shows its own when not.
#[tokio::test]
async fn dlg_his_01_an_old_success_leaves_a_newer_error_in_place() {
    let bus = PrivateBus::start();
    let _running = serve(&bus, Unreadable::default()).await;
    let service = Service::new(bus.builder().build().await.expect("client"));
    let mut window = FakeWindow {
        epoch: 1,
        ..FakeWindow::default()
    };
    refreshed(&mut window, 1, Err(Error::failed("newer")));
    let prefill = String::new();
    window
        .act(&service, 0, Action::CreateRule { prefill })
        .await;
    window.act(&service, 0, Action::Clear).await;
    refreshed(&mut window, 0, Ok(None));
    assert_eq!(window.error.as_deref(), Some("newer"));
    assert_eq!(window.settled, [true], "the change still settles");
    assert!(
        window.next.is_none(),
        "the window has read everything again"
    );
    answered(&mut window, 0, true, Err(Error::failed("refused")));
    assert_eq!(window.error.as_deref(), Some("refused"));
    assert_eq!(window.settled, [true, false]);
}
