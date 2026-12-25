//! `HistoryBackend`: the Rust side of the History window (17-dialogs.md,
//! DLG-HIS-01 to DLG-HIS-04). It keeps what the service last said, hands
//! QML the rows for the current search, and turns the row actions into
//! service calls; the logic is in `wye_ui_model::history`.
//!
//! Used from `qml/history/`.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(QString, view_json, cxx_name = "viewJson")]
        #[qproperty(QString, error)]
        #[qproperty(QString, error_kind, cxx_name = "errorKind")]
        #[qproperty(bool, loaded)]
        #[qproperty(bool, offline)]
        #[qproperty(bool, live)]
        type HistoryBackend = super::HistoryBackendRust;

        /// Read everything from the service.
        #[qinvokable]
        fn refresh(self: Pin<&mut Self>);

        /// Read what changed since the last read (DLG-HIS-01, live refresh).
        /// The service's change signals call it while `live`; the window
        /// also calls it when it becomes active.
        #[qinvokable]
        fn poll(self: Pin<&mut Self>);

        /// Narrow the rows to `query` (DLG-HIS-01).
        #[qinvokable]
        fn search(self: Pin<&mut Self>, query: &QString);

        /// Open entry `id` again: `how` is `picker` or `same-target`
        /// (DLG-HIS-03).
        #[qinvokable]
        fn reopen(self: Pin<&mut Self>, id: u64, how: &QString);

        /// Forget entry `id` (DLG-HIS-03).
        #[qinvokable]
        #[cxx_name = "deleteEntry"]
        fn delete_entry(self: Pin<&mut Self>, id: u64);

        /// Forget every entry (DLG-HIS-01).
        #[qinvokable]
        #[cxx_name = "clearHistory"]
        fn clear_history(self: Pin<&mut Self>);

        /// Switch history on (DLG-HIS-04).
        #[qinvokable]
        #[cxx_name = "turnOn"]
        fn turn_on(self: Pin<&mut Self>);

        /// Open the rule editor for entry `id`'s host and source app
        /// (DLG-HIS-03).
        #[qinvokable]
        #[cxx_name = "createRule"]
        fn create_rule(self: Pin<&mut Self>, id: u64);

        /// Forget the last error.
        #[qinvokable]
        #[cxx_name = "clearError"]
        fn clear_error(self: Pin<&mut Self>);

        /// Show what a fixture says instead of asking the service. False
        /// when the fixture is not valid.
        #[qinvokable]
        #[cxx_name = "loadFixture"]
        fn load_fixture(self: Pin<&mut Self>, fixture_json: &QString) -> bool;
    }

    impl cxx_qt::Threading for HistoryBackend {}
}

use core::pin::Pin;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use wye_api::Error;
use wye_api::actions::Reopen;
use wye_api::proxy::Wye1Proxy;
use wye_ui_model::history::fixture::Fixture;
use wye_ui_model::history::order;
use wye_ui_model::history::sync::{self, Action, Snapshot, Update};
use wye_ui_model::history::view::View;
use wye_ui_model::service::Change;

use crate::error_text::{self, ErrorText};
use crate::service;
use crate::settings::icon::ICONS;

/// The properties' values and what the window shows.
#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one field per boolean Q_PROPERTY QML binds to, and whether the service is followed"
)]
pub struct HistoryBackendRust {
    view_json: QString,
    error: QString,
    error_kind: QString,
    loaded: bool,
    offline: bool,
    /// Set by QML while the window is on screen: the changes the service
    /// announces are read at once then, and on the next `refresh` otherwise.
    live: bool,
    /// The service's change signals are followed (`service::watch`).
    watching: bool,
    /// Counts the services seen taking the bus name. An update asked of an
    /// earlier one is dropped: its revisions do not compare with the new
    /// one's.
    epoch: u64,
    snapshot: Snapshot,
    query: String,
}

fn q(text: &str) -> QString {
    QString::from(text)
}

impl qobject::HistoryBackend {
    /// Show `text` in the message bar; empty clears it.
    fn show_error(mut self: Pin<&mut Self>, text: &ErrorText) {
        self.as_mut().set_error_kind(QString::from(text.kind));
        self.set_error(QString::from(text.detail.as_str()));
    }

    /// Publish the rows of `snapshot` for the current search.
    fn show(mut self: Pin<&mut Self>, snapshot: Snapshot) {
        let view = View::build(
            &snapshot.history,
            &snapshot.targets,
            &self.rust().query,
            ICONS,
        );
        let text = serde_json::to_string(&view).unwrap_or_else(|_| "{}".to_owned());
        self.as_mut().rust_mut().get_mut().snapshot = snapshot;
        self.as_mut().set_view_json(q(&text));
        self.set_loaded(true);
    }

    fn fail(mut self: Pin<&mut Self>, error: &Error) {
        tracing::warn!(%error, "history request failed");
        self.as_mut().show_error(&error_text::describe(error));
    }

    /// Take `result`, the answer to a read or an action: its error, or its
    /// update applied to what the window shows. Answers arrive in any order,
    /// so parts older than the snapshot are dropped ([`order::newer`]), and
    /// all of it once a fixture has taken over.
    fn received(mut self: Pin<&mut Self>, result: Result<Option<Update>, Error>) {
        if *self.offline() {
            return;
        }
        match result {
            Ok(Some(update)) => {
                let shown = self.rust().snapshot.known;
                let next = order::newer(update, shown).apply(&self.rust().snapshot);
                self.as_mut().show_error(&ErrorText::default());
                self.show(next);
            }
            Ok(None) => self.as_mut().show_error(&ErrorText::default()),
            Err(error) => self.fail(&error),
        }
    }

    /// Read what changed since `known` from the service.
    fn reload(self: Pin<&mut Self>, known: sync::Known) {
        if *self.offline() {
            return;
        }
        self.ask(move |proxy| async move { sync::poll(&proxy, known).await });
    }

    /// Carry out `action` on the service, then read what it changed.
    fn act(self: Pin<&mut Self>, action: Action) {
        if *self.offline() {
            return;
        }
        let known = self.rust().snapshot.known;
        self.ask(move |proxy| async move { sync::run(&proxy, action, known).await });
    }

    /// Run `work` against the service and hand its answer to
    /// [`Self::received`]. An update from a service that has been replaced
    /// since is dropped; an error is always shown.
    fn ask<W, F>(self: Pin<&mut Self>, work: W)
    where
        W: FnOnce(Wye1Proxy<'static>) -> F + Send + 'static,
        F: Future<Output = Result<Option<Update>, Error>> + Send + 'static,
    {
        let asked = self.rust().epoch;
        service::request(self.qt_thread(), work, move |backend, result| {
            if result.is_err() || backend.rust().epoch == asked {
                backend.received(result);
            }
        });
    }

    /// See the bridge declaration.
    pub fn refresh(mut self: Pin<&mut Self>) {
        self.as_mut().watch_service();
        self.reload(sync::Known::default());
    }

    /// Follow `HistoryRevision`, `InventoryRevision` and `ConfigRevision`
    /// (DLG-HIS-01, DLG-HIS-04) without polling. A restart resets the
    /// history and inventory counters and seeds the configuration revision
    /// from epoch milliseconds. Forget revisions from the previous owner.
    fn watch_service(mut self: Pin<&mut Self>) {
        if *self.offline() || self.rust().watching {
            return;
        }
        self.as_mut().rust_mut().get_mut().watching = true;
        service::watch(
            self.qt_thread(),
            &["HistoryRevision", "InventoryRevision", "ConfigRevision"],
            |mut backend, change| {
                if change == Change::Restarted {
                    let rust = backend.as_mut().rust_mut().get_mut();
                    rust.epoch += 1;
                    rust.snapshot.known = sync::Known::default();
                }
                if *backend.live() {
                    backend.poll();
                }
            },
        );
    }

    /// See the bridge declaration.
    pub fn poll(self: Pin<&mut Self>) {
        let known = self.rust().snapshot.known;
        self.reload(known);
    }

    /// See the bridge declaration.
    pub fn search(mut self: Pin<&mut Self>, query: &QString) {
        self.as_mut().rust_mut().get_mut().query = query.to_string();
        let snapshot = self.rust().snapshot.clone();
        self.show(snapshot);
    }

    /// See the bridge declaration.
    pub fn reopen(mut self: Pin<&mut Self>, id: u64, how: &QString) {
        match how.to_string().parse::<Reopen>() {
            Ok(how) => self.act(Action::Reopen(id, how)),
            Err(error) => self
                .as_mut()
                .show_error(&ErrorText::plain(error.to_string())),
        }
    }

    /// See the bridge declaration.
    pub fn delete_entry(self: Pin<&mut Self>, id: u64) {
        self.act(Action::Delete(id));
    }

    /// See the bridge declaration.
    pub fn clear_history(self: Pin<&mut Self>) {
        self.act(Action::Clear);
    }

    /// See the bridge declaration.
    pub fn turn_on(self: Pin<&mut Self>) {
        self.act(Action::TurnOn);
    }

    /// Open the rule editor with history entry `id`'s host and source app,
    /// or show an error if the entry is gone (DLG-HIS-03, PICK-31).
    pub fn create_rule(mut self: Pin<&mut Self>, id: u64) {
        let entry = self
            .rust()
            .snapshot
            .history
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .cloned();
        let Some(entry) = entry else {
            self.as_mut()
                .show_error(&ErrorText::kind(error_text::ENTRY_GONE));
            return;
        };
        let prefill = wye_core::rule::editor_prefill(&entry.final_url, entry.source.as_deref());
        self.act(Action::CreateRule { prefill });
    }

    /// See the bridge declaration.
    pub fn clear_error(self: Pin<&mut Self>) {
        self.show_error(&ErrorText::default());
    }

    /// See the bridge declaration.
    pub fn load_fixture(mut self: Pin<&mut Self>, fixture_json: &QString) -> bool {
        let fixture = match Fixture::parse(&fixture_json.to_string()) {
            Ok(fixture) => fixture,
            Err(error) => {
                tracing::warn!(%error, "cannot read the history fixture");
                return false;
            }
        };
        self.as_mut().set_offline(true);
        self.as_mut().show_error(&ErrorText::default());
        self.show(fixture.snapshot());
        true
    }
}
