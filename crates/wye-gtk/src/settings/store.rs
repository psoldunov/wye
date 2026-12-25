//! [`SettingsStore`]: what the Settings window shows and how it changes it
//! (03-settings-window.md). Every page, widget and sheet of one window reads
//! and writes through the window's store; nothing else talks to the service
//! about the configuration.
//!
//! It holds the configuration, status, targets and services the service
//! returned ([`Snapshot`]). Every control turns its value into a merge patch
//! ([`patch`]) and the store saves it with `UpdateConfig` (SET-06):
//! the change shows at once ([`SettingsStore::connect_changed`] fires), the
//! saves go one at a time in order ([`writes`]), and a failure reloads the
//! truth and shows the error banner. A conflict reloads the revision and
//! applies the patch again ([`wye_ui_model::settings::save`]). The shared [`order`] also
//! says which reads still count. UI state goes out the same way, in a queue
//! of its own ([`ui_state`]). While the
//! window is on screen ([`SettingsStore::set_live`]) the store follows the
//! service's `PropertiesChanged` ([`crate::service::watch`]) and reads what
//! moved, so changes made elsewhere (`wye default`, a new browser) show
//! without a restart.
//!
//! Under `wye-gtk --self-test` there is no service:
//! [`SettingsStore::load_fixture`] fills the snapshot and every change stays
//! local (`offline`).
//!
//! Same behaviour as `SettingsBackend` in crates/wye-ui/src/bridge/settings.rs
//! and crates/wye-ui/src/settings/controls.rs; keep them in step.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;
use serde_json::Value;
use wye_api::Error;
use wye_api::targets::TargetInfo;
use wye_ui_model::settings::fixture::Fixture;
use wye_ui_model::settings::patch;
use wye_ui_model::settings::snapshot::Snapshot;
use wye_ui_model::settings::sync::{self, Action, Delta, Known};

use crate::error_text::{self, ErrorText};
use crate::service::{self, Change as ServiceChange};
use ui_state::UiWrites;
use writes::Writes;

/// The properties whose changes the window reads: `Status` (the default
/// browser, the file's health) and the two revisions `poll` compares.
const WATCHED: &[&str] = &["Status", "ConfigRevision", "InventoryRevision"];

mod imp {
    use std::cell::{Cell, RefCell};
    use std::sync::OnceLock;

    use adw::prelude::*;
    use adw::subclass::prelude::*;
    use gtk::glib;
    use gtk::glib::subclass::Signal;

    use super::{ErrorText, Known, Snapshot, UiWrites, Writes, service};

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::SettingsStore)]
    pub struct SettingsStore {
        /// The service answered once (or a fixture was loaded).
        #[property(get)]
        pub(super) loaded: Cell<bool>,
        /// A fixture stands in for the service; changes stay local.
        #[property(get)]
        pub(super) offline: Cell<bool>,
        /// The configuration file can be written (`Status.config.writable`).
        #[property(get)]
        pub(super) writable: Cell<bool>,
        /// The window is on screen: announced changes are read at once.
        #[property(get)]
        pub(super) live: Cell<bool>,
        pub(super) snapshot: RefCell<Snapshot>,
        pub(super) known: Cell<Known>,
        /// Saves not yet confirmed, and which reads still count.
        pub(super) writes: RefCell<Writes>,
        /// UI state patches not yet answered.
        pub(super) ui: RefCell<UiWrites>,
        /// A host quit is waiting for the accepted writes.
        pub(super) quitting: Cell<bool>,
        /// The first write refused since that quit froze edits.
        pub(super) quit_failure: RefCell<Option<ErrorText>>,
        /// Changes outside both queues (a global shortcut, a rules import
        /// from the moment its file is chosen, Clear History) taken on and
        /// not yet answered (`Changing`).
        pub(super) changing: Cell<usize>,
        /// The number of the last `GetShortcuts`; an older one's answer is
        /// out of date (ADV-05).
        pub(super) shortcut_reads: Cell<u64>,
        /// The inventory revision the targets shown belong to.
        pub(super) inventory: Cell<u64>,
        pub(super) error: RefCell<ErrorText>,
        pub(super) connection_error: RefCell<ErrorText>,
        pub(super) watch: RefCell<Option<service::Subscription>>,
        /// The installed apps a fixture named (`GetApps(true)`), for the
        /// app chooser while `offline`.
        pub(super) fixture_apps: RefCell<Option<wye_api::apps::AppList>>,
        /// The global shortcuts a fixture named (`GetShortcuts`), for the
        /// Advanced page while `offline`.
        pub(super) fixture_shortcuts: RefCell<Option<wye_api::shortcuts::Shortcuts>>,
        /// The expansion catalogue a fixture named
        /// (`GetExpansionCatalogue`), for the URL expansion sheet.
        pub(super) fixture_expansion: RefCell<Option<wye_api::expansion::ExpansionCatalogue>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SettingsStore {
        const NAME: &'static str = "WyeSettingsStore";
        type Type = super::SettingsStore;
    }

    #[glib::derived_properties]
    impl ObjectImpl for SettingsStore {
        /// `changed`: the snapshot changed, read it again.
        /// `messages-changed`: the error or the connection error changed.
        /// `returned`: the user came back to the window.
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    Signal::builder("changed").build(),
                    Signal::builder("messages-changed").build(),
                    Signal::builder("returned").build(),
                ]
            })
        }
    }
}

glib::wrapper! {
    /// The Settings window's data and the one way to change it. See the
    /// module docs.
    pub struct SettingsStore(ObjectSubclass<imp::SettingsStore>);
}

impl Default for SettingsStore {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl SettingsStore {
    /// A store with nothing loaded yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    // ----- Reading -----------------------------------------------------

    /// A copy of everything the pages read.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        self.imp().snapshot.borrow().clone()
    }

    /// Read the snapshot without copying it. Do not change the store from
    /// `read`.
    pub fn with_snapshot<T>(&self, read: impl FnOnce(&Snapshot) -> T) -> T {
        read(&self.imp().snapshot.borrow())
    }

    /// The configuration value at the dotted `path`
    /// (`general.show-tray-icon`), if the file sets it.
    #[must_use]
    pub fn value(&self, path: &str) -> Option<Value> {
        let pointer = format!("/{}", path.replace('.', "/"));
        self.with_snapshot(|snapshot| snapshot.config.pointer(&pointer).cloned())
    }

    /// The boolean at `path`, or `default`.
    #[must_use]
    pub fn bool_value(&self, path: &str, default: bool) -> bool {
        self.value(path)
            .and_then(|value| value.as_bool())
            .unwrap_or(default)
    }

    /// The string at `path`, or `default`.
    #[must_use]
    pub fn string_value(&self, path: &str, default: &str) -> String {
        self.value(path)
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_else(|| default.to_owned())
    }

    /// The last failed change, for the error banner; empty when there is
    /// none.
    #[must_use]
    pub fn error(&self) -> ErrorText {
        self.imp().error.borrow().clone()
    }

    /// Why the service cannot be read, for the warning banner; empty when it
    /// can.
    #[must_use]
    pub fn connection_error(&self) -> ErrorText {
        self.imp().connection_error.borrow().clone()
    }

    /// Stop accepting changes while the host settles its surfaces.
    pub(super) fn freeze_edits_for_quit(&self) {
        self.imp().quitting.set(true);
    }

    /// Wait for both write queues and the other changes on their way
    /// (SET-06, SET-08). Returns, for the quit prompt, the first of them
    /// refused since edits were frozen, or that they did not settle in time. An earlier error has been shown and
    /// does not hold up a quit.
    pub(super) async fn drain_for_quit(&self) -> Option<ErrorText> {
        let imp = self.imp();
        let settled = crate::app::drain_writes(|| {
            imp.writes.borrow().is_idle() && imp.ui.borrow().is_idle() && imp.changing.get() == 0
        })
        .await;
        let failure = imp.quit_failure.borrow().clone();
        if settled {
            return failure;
        }
        let detail = format!(
            "Wye could not confirm all Settings changes before quitting. {}",
            failure.unwrap_or_default().sentence()
        );
        Some(ErrorText::plain(detail.trim_end()))
    }

    // ----- Following the service ----------------------------------------

    /// Run `changed` whenever the snapshot changes.
    pub fn connect_changed<F: Fn(&Self) + 'static>(&self, changed: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "changed",
            false,
            glib::closure_local!(move |store: &Self| changed(store)),
        )
    }

    /// Run `changed` whenever the snapshot changes, for as long as `owner`
    /// lives: the handler goes with it. Rows that are built again (a list
    /// that changed) follow the store this way, so the rows they replace do
    /// not stay connected, with what they captured, for the window's life.
    pub fn connect_changed_while<F: Fn(&Self) + 'static>(
        &self,
        owner: &impl IsA<glib::Object>,
        changed: F,
    ) -> glib::SignalHandlerId {
        let owner = owner.upcast_ref::<glib::Object>();
        self.connect_closure(
            "changed",
            false,
            glib::closure_local!(
                #[watch]
                owner,
                move |store: &Self| {
                    // Only watched: the handler goes when `owner` does.
                    let _ = &owner;
                    changed(store);
                }
            ),
        )
    }

    /// Run `changed` whenever the error or the connection error changes.
    pub fn connect_messages_changed<F: Fn(&Self) + 'static>(
        &self,
        changed: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "messages-changed",
            false,
            glib::closure_local!(move |store: &Self| changed(store)),
        )
    }

    /// Say whether the window is on screen. While it is, the changes the
    /// service announces are read at once; becoming visible reads everything.
    pub fn set_live(&self, live: bool) {
        if self.imp().live.replace(live) != live {
            self.notify_live();
        }
        if live {
            self.refresh();
        }
    }

    /// Read everything again from the service, and follow its changes. The
    /// known revisions are forgotten until an answer is applied, so a newer
    /// read that overtakes this one asks for everything too.
    pub fn refresh(&self) {
        self.watch_service();
        self.imp().known.set(Known::default());
        self.poll();
    }

    /// Read what changed since the last read.
    pub fn poll(&self) {
        if self.offline() {
            return;
        }
        let (ticket, known) = (self.next_read(), self.imp().known.get());
        service::request(
            move |proxy| async move { sync::poll(&proxy, known).await },
            glib::clone!(
                #[weak(rename_to = store)]
                self,
                move |result| {
                    store.received(ticket, result);
                }
            ),
        );
    }

    /// The user came back to the window: read what changed, and let the
    /// pages read again what no property announces (KEY-40).
    pub fn returned(&self) {
        self.poll();
        self.emit_by_name::<()>("returned", &[]);
    }

    /// Run `returned` whenever the user comes back to the window.
    pub fn connect_returned<F: Fn(&Self) + 'static>(&self, returned: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "returned",
            false,
            glib::closure_local!(move |store: &Self| returned(store)),
        )
    }

    /// The inventory revision of the targets shown; it moves when apps are
    /// installed or removed.
    #[must_use]
    pub fn inventory_revision(&self) -> u64 {
        self.imp().inventory.get()
    }

    /// The ticket of a new read; the answers of earlier ones are dropped
    /// from now on.
    fn next_read(&self) -> u64 {
        self.imp().writes.borrow_mut().read()
    }

    /// Follow the properties the window shows, once (SET-06): no polling. A
    /// restarted service starts its revisions anew, and what the old one
    /// still answers is out of date.
    fn watch_service(&self) {
        let imp = self.imp();
        if imp.offline.get() || imp.watch.borrow().is_some() {
            return;
        }
        let subscription = service::watch(
            WATCHED,
            glib::clone!(
                #[weak(rename_to = store)]
                self,
                move |change| {
                    if change == ServiceChange::Restarted {
                        store.next_read();
                        store.imp().known.set(Known::default());
                    }
                    if store.live() {
                        store.poll();
                    }
                }
            ),
        );
        imp.watch.replace(Some(subscription));
    }

    /// The `result` of the read with `ticket`; false when something has
    /// overtaken it (a newer read, a save added or answered since, SET-06)
    /// or a fixture took over. A configuration read while a save is on its
    /// way is dropped: it would undo the change already shown, and the read
    /// after the last save fetches it. UI state patches still unanswered
    /// stay on top of the status. A poll that found nothing new rebuilds no
    /// row.
    fn received(&self, ticket: u64, result: Result<Delta, Error>) -> bool {
        let imp = self.imp();
        if self.offline() || !imp.writes.borrow().is_current(ticket) {
            return false;
        }
        match result {
            Ok(delta) => {
                let saving = !imp.writes.borrow().is_idle();
                let known = imp.known.get();
                let delta = Delta {
                    config: delta.config.filter(|_| !saving),
                    ..delta
                };
                let applied = delta
                    .apply(&imp.snapshot.borrow())
                    .map(|next| imp.ui.borrow().over(next));
                match applied {
                    Ok(next) => {
                        imp.known.set(delta.known(known));
                        if let Some(inventory) = &delta.inventory {
                            imp.inventory.set(inventory.revision);
                        }
                        if !self.loaded() || next != *imp.snapshot.borrow() {
                            self.publish(next);
                        }
                        self.set_connection_error(ErrorText::default());
                    }
                    Err(error) => self.set_connection_error(error_text::describe(&error)),
                }
            }
            Err(error) => {
                tracing::debug!(%error, "cannot read the service");
                self.set_connection_error(error_text::describe(&error));
            }
        }
        true
    }

    // ----- Changing ------------------------------------------------------

    /// Hide callout `id` for good (BLK-09).
    pub fn dismiss_callout(&self, id: &str) {
        let dismissed = self.with_snapshot(|s| s.status.ui_state.dismissed_callouts.clone());
        self.update_ui_state(&patch::dismiss_callout(&dismissed, id));
    }

    /// Remember an app just picked in the app chooser (TGT-06): its label is
    /// known before the service lists it.
    pub fn remember_chosen(&self, info: TargetInfo) {
        let next = self.with_snapshot(|snapshot| snapshot.with_chosen(info));
        self.show(next);
    }

    /// Remember the page shown last (SET-08).
    pub fn remember_page(&self, page: &str) {
        self.update_ui_state(&patch::last_page(page));
    }

    /// A button that acts on the machine (GEN-05, BRW-06, KEY-50), then read
    /// what it changed.
    pub fn act(&self, action: Action) {
        if self.offline() || self.imp().quitting.get() {
            return;
        }
        let (ticket, known) = (self.next_read(), self.imp().known.get());
        service::request(
            move |proxy| async move { sync::run(&proxy, action, known).await },
            glib::clone!(
                #[weak(rename_to = store)]
                self,
                move |result| match result {
                    Ok(Some(delta)) => {
                        if !store.received(ticket, Ok(delta)) {
                            store.poll();
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        store.fail(&error);
                        store.poll();
                    }
                }
            ),
        );
    }

    /// Open a link through Wye's own pipeline (BLK-17).
    pub fn open_link(&self, url: &str) {
        if self.offline() {
            tracing::info!(%url, "a link was activated in the self-test");
            return;
        }
        crate::links::open(
            url,
            glib::clone!(
                #[weak(rename_to = store)]
                self,
                move |error| store.fail(&error)
            ),
        );
    }

    /// Forget the last error.
    pub fn clear_error(&self) {
        self.set_error(ErrorText::default());
    }

    /// Show what a fixture says instead of asking the service; every change
    /// then stays local.
    ///
    /// # Errors
    ///
    /// When `fixture` is not service data; the store is unchanged then.
    pub fn load_fixture(&self, fixture: &Value) -> Result<(), serde_json::Error> {
        let fixture = Fixture::parse(&fixture.to_string())?;
        let imp = self.imp();
        if !imp.offline.replace(true) {
            self.notify_offline();
        }
        imp.watch.replace(None);
        imp.writes.replace(Writes::default());
        imp.ui.replace(UiWrites::default());
        self.set_error(ErrorText::default());
        self.set_connection_error(ErrorText::default());
        if fixture.apps.is_some() {
            imp.fixture_apps.replace(fixture.apps.clone());
        }
        if fixture.shortcuts.is_some() {
            imp.fixture_shortcuts.replace(fixture.shortcuts.clone());
        }
        if fixture.expansion.is_some() {
            imp.fixture_expansion.replace(fixture.expansion.clone());
        }
        let next = fixture.apply(&imp.snapshot.borrow());
        self.publish(next);
        Ok(())
    }

    // ----- Internals -------------------------------------------------------

    /// Show `snapshot`.
    fn show(&self, snapshot: Snapshot) {
        self.install(snapshot);
        self.emit_by_name::<()>("changed", &[]);
    }

    /// Show `snapshot` as loaded. It is in place before `loaded` is
    /// announced: what waits for that reads it (SET-08).
    fn publish(&self, snapshot: Snapshot) {
        self.install(snapshot);
        if !self.imp().loaded.replace(true) {
            self.notify_loaded();
        }
        self.emit_by_name::<()>("changed", &[]);
    }

    /// Hold `snapshot` from now on, without saying so.
    fn install(&self, snapshot: Snapshot) {
        let imp = self.imp();
        let writable = snapshot.writable();
        imp.snapshot.replace(snapshot);
        if imp.writable.replace(writable) != writable {
            self.notify_writable();
        }
    }

    /// Log the failed request's `error` and show it in the banner.
    fn fail(&self, error: &Error) {
        tracing::warn!(%error, "settings request failed");
        self.set_error(error_text::describe(error));
    }

    /// A change was refused with `error`: show it, and keep it for the quit
    /// prompt ([`Self::keep_for_quit`]).
    fn write_failed(&self, error: &Error) {
        self.keep_for_quit(error);
        self.fail(error);
    }

    /// Keep the refusal `error` for the quit prompt once edits are frozen,
    /// since the banner's window may be hidden then (SET-06).
    pub(crate) fn keep_for_quit(&self, error: &Error) {
        let imp = self.imp();
        if imp.quitting.get() {
            imp.quit_failure
                .borrow_mut()
                .get_or_insert_with(|| error_text::describe(error));
        }
    }

    fn set_error(&self, text: ErrorText) {
        if *self.imp().error.borrow() != text {
            self.imp().error.replace(text);
            self.emit_by_name::<()>("messages-changed", &[]);
        }
    }

    fn set_connection_error(&self, text: ErrorText) {
        if *self.imp().connection_error.borrow() != text {
            self.imp().connection_error.replace(text);
            self.emit_by_name::<()>("messages-changed", &[]);
        }
    }
}

mod calls;
mod lists;
mod reading;
mod ui_state;
mod writes;

#[cfg(test)]
pub(crate) mod tests;
