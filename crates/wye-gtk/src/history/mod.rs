//! History (17-dialogs.md, DLG-HIS-01 to DLG-HIS-04): the links Wye opened,
//! newest first and grouped by day, with a search, **Clear History…**, a
//! menu per row (Open in Picker, Open in \<target\> Again, Copy Link, Copy
//! Original Link, Create Rule…, Delete Entry) and the empty states. While
//! the window is open it follows `HistoryRevision`, `InventoryRevision` and
//! `ConfigRevision` (`service::watch`), so links opened meanwhile appear,
//! and history switched off shows, without polling.
//!
//! One instance (SET-04): showing it again raises it.
//!
//! The rows, the search and the calls are `wye_ui_model::history`.
//!
//! Here: [`window`] (the frame), [`row`] (one entry), [`days`] (the day
//! headers and times).
//!
//! The self-test's argument is a JSON object: `fixture` (what `GetHistory`
//! and `GetTargets` would return), `scheme`, `query` (the search text),
//! `now` (Unix seconds the days are counted from), `menu` (open that row's
//! menu) and `confirm` (show the Clear History question).
//!
//! KDE counterpart: crates/wye-ui/qml/history/, crates/wye-ui/src/bridge/history.rs.

mod days;
mod row;
mod window;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use serde::Deserialize;
use serde_json::Value;
use wye_api::Error;
use wye_api::actions::Reopen;
use wye_ui_model::history::fixture::Fixture;
use wye_ui_model::history::sync::{self, Action, Known, Snapshot, Update};
use wye_ui_model::history::view::View;
use wye_ui_model::history::{filter, order};
use wye_ui_model::service::Change;
use wye_ui_model::service::FailureKind;

use crate::app::{Presenter, quit_after_writes};
use crate::error_text::{self, ErrorText};
use crate::service::{self, Subscription};
use crate::settings::icon::ICONS;
use crate::widgets::toast;
use row::{Act, HistoryRow, RowAction};
use window::{Frame, page};

/// The service properties the window follows (DLG-HIS-01); the
/// configuration's, for history switched off (DLG-HIS-04).
const WATCHED: &[&str] = &["HistoryRevision", "InventoryRevision", "ConfigRevision"];

/// How long the self-test lets the window map before it opens a menu.
const MENU_DELAY: Duration = Duration::from_millis(250);

/// What a `ShowWindow("history", …)` argument may hold (the self-test's).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    fixture: Option<Value>,
    query: Option<String>,
    now: Option<i64>,
    menu: Option<usize>,
    #[serde(default)]
    confirm: bool,
}

impl Request {
    fn parse(argument: &str) -> Option<Self> {
        if !argument.trim_start().starts_with('{') {
            return None;
        }
        serde_json::from_str(argument)
            .inspect_err(|error| tracing::warn!(%error, "history: the argument is not a request"))
            .ok()
    }
}

/// One day on screen: its group and its rows with their entry IDs.
type DayGroup = (adw::PreferencesGroup, Vec<(u64, HistoryRow)>);

/// The History surface.
#[derive(Debug)]
pub struct History {
    app: adw::Application,
    controller: OnceCell<Rc<Controller>>,
}

impl History {
    /// The surface; the window is built when first shown.
    #[must_use]
    pub fn new(app: &adw::Application) -> Self {
        Self {
            app: app.clone(),
            controller: OnceCell::new(),
        }
    }
}

impl Presenter for History {
    /// Show History for `argument`; the window name `_key` is implicit.
    fn present(&self, _key: &str, argument: &str) {
        let controller = self.controller.get_or_init(|| Controller::new(&self.app));
        controller.show(argument);
    }

    /// Take no more actions once a quit reaches the write drains (SET-06).
    fn freeze_edits_for_quit(&self) {
        if let Some(controller) = self.controller.get() {
            controller.quitting.set(true);
        }
    }

    /// Call `quit` once the changes asked for in the window are answered and
    /// any refusal is acknowledged (SET-06).
    fn before_quit(&self, quit: Box<dyn FnOnce()>) {
        let Some(controller) = self.controller.get().cloned() else {
            quit();
            return;
        };
        let refused = Rc::clone(&controller);
        quit_after_writes(
            "History changes",
            "History",
            move || controller.writes.get() == 0,
            move || refused.quit_failure.borrow().clone(),
            quit,
        );
    }
}

/// The window and what it shows.
struct Controller {
    frame: Frame,
    me: Weak<Self>,
    snapshot: RefCell<Snapshot>,
    /// A fixture stands in for the service (self-test).
    offline: Cell<bool>,
    /// The service answered once (or a fixture was loaded).
    loaded: Cell<bool>,
    /// The moment the days are counted from; now when unset.
    now: Cell<Option<i64>>,
    twelve_hour: bool,
    /// The rows on screen, by day, for the search.
    days: RefCell<Vec<DayGroup>>,
    /// Followed while the window is open.
    subscription: RefCell<Option<Subscription>>,
    /// Counts the services followed; an update from an earlier one is
    /// dropped, since its revisions do not compare with the later one's.
    epoch: Cell<u64>,
    /// Changes asked for and not answered yet, which a quit waits for (SET-06).
    writes: Cell<usize>,
    /// The latest change refused since a quit froze the window; empty for none.
    quit_failure: RefCell<ErrorText>,
    quitting: Cell<bool>,
}

impl std::fmt::Debug for Controller {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Controller")
            .field("offline", &self.offline.get())
            .finish_non_exhaustive()
    }
}

impl Controller {
    /// The controller of `app`'s History window, its signals connected.
    fn new(app: &adw::Application) -> Rc<Self> {
        let controller = Rc::new_cyclic(|me| Self {
            frame: Frame::new(app),
            me: me.clone(),
            snapshot: RefCell::default(),
            offline: Cell::new(false),
            loaded: Cell::new(false),
            now: Cell::new(None),
            twelve_hour: days::twelve_hour_clock(),
            days: RefCell::default(),
            subscription: RefCell::default(),
            epoch: Cell::new(0),
            writes: Cell::new(0),
            quit_failure: RefCell::default(),
            quitting: Cell::new(false),
        });
        controller.connect();
        controller
    }

    /// Run `then` with the controller, if it still exists.
    fn with(&self, then: impl Fn(&Self) + 'static) -> impl Fn() + 'static {
        let me = self.me.clone();
        move || {
            if let Some(controller) = me.upgrade() {
                then(&controller);
            }
        }
    }

    fn connect(&self) {
        let frame = &self.frame;
        let search = self.with(Self::filter);
        frame.search_entry.connect_search_changed(move |_| search());
        let turn_on = self.with(|this| this.act(Action::TurnOn));
        frame.turn_on.connect_clicked(move |_| turn_on());
        let ask = self.with(Self::ask_clear);
        frame.clear.connect_activate(move |_, _| ask());
        // DLG-HIS-01: follow the service only while the window is open.
        let stop = self.with(|this| drop(this.subscription.take()));
        frame.window.connect_close_request(move |_| {
            stop();
            glib::Propagation::Proceed
        });
    }

    /// Show, raise and focus the window (SET-04) for `argument`.
    fn show(&self, argument: &str) {
        let request = Request::parse(argument);
        if request.is_some() {
            // The self-test's next case: whatever the last one opened goes.
            if let Some(dialog) = self.frame.window.visible_dialog() {
                dialog.force_close();
            }
        }
        let request = request.unwrap_or_default();
        if let Some(fixture) = &request.fixture {
            self.load_fixture(fixture);
        }
        if let Some(now) = request.now {
            self.now.set(Some(now));
        }
        self.render();
        if let Some(query) = &request.query {
            self.frame.search_entry.set_text(query);
            self.frame.search_bar.set_search_mode(!query.is_empty());
            self.filter();
        }
        if !self.offline.get() {
            self.follow();
            self.reload(Known::default());
        }
        self.frame.window.present();
        if request.confirm {
            self.ask_clear();
        }
        if let Some(index) = request.menu {
            self.open_menu(index);
        }
    }

    fn load_fixture(&self, fixture: &Value) {
        match Fixture::parse(&fixture.to_string()) {
            Ok(fixture) => {
                self.offline.set(true);
                self.loaded.set(true);
                self.subscription.take();
                self.snapshot.replace(fixture.snapshot());
            }
            Err(error) => {
                glib::g_critical!(
                    "wye-gtk",
                    "history: the fixture is not service data: {error}"
                );
            }
        }
    }

    /// Follow the service's revisions while the window is open.
    fn follow(&self) {
        if self.subscription.borrow().is_some() {
            return;
        }
        self.new_epoch();
        let me = self.me.clone();
        let subscription = service::watch(WATCHED, move |change| {
            let Some(controller) = me.upgrade() else {
                return;
            };
            if matches!(change, Change::Restarted) {
                controller.new_epoch();
            }
            let known = controller.snapshot.borrow().known;
            controller.reload(known);
        });
        self.subscription.replace(Some(subscription));
    }

    /// A service whose revisions start over: forget the ones seen, so
    /// everything is read again, and drop the updates still on their way.
    fn new_epoch(&self) {
        self.epoch.set(self.epoch.get() + 1);
        let next = Snapshot {
            known: Known::default(),
            ..self.snapshot.borrow().clone()
        };
        self.snapshot.replace(next);
    }

    /// What to do with the answer to a read made now: show it. An update is
    /// dropped when another service has been followed meanwhile; an error is
    /// always shown.
    fn answer(&self) -> impl FnOnce(Result<Option<Update>, Error>) + 'static {
        let me = self.me.clone();
        let epoch = self.epoch.get();
        move |result| {
            if let Some(controller) = me.upgrade()
                && (result.is_err() || controller.epoch.get() == epoch)
            {
                controller.received(result);
            }
        }
    }

    /// Read what changed since `known`.
    fn reload(&self, known: Known) {
        service::request(
            move |proxy| async move { sync::poll(&proxy, known).await },
            self.answer(),
        );
    }

    /// Carry out `action` on the service, then read and show what it changed. A
    /// change counts in [`Self::writes`] until it is answered; the read after
    /// it is an ordinary refresh, and left out when another service has been
    /// followed meanwhile, which reads everything itself. Nothing is taken once
    /// a quit froze the window (SET-06).
    fn act(&self, action: Action) {
        if self.offline.get() {
            tracing::info!(?action, "a history action in the self-test");
            return;
        }
        if self.quitting.get() {
            return;
        }
        let writes = action.is_write();
        if writes {
            self.writes.set(self.writes.get() + 1);
        }
        let known = self.snapshot.borrow().known;
        let me = self.me.clone();
        let epoch = self.epoch.get();
        service::request(
            move |proxy| async move { sync::run(&proxy, action, known).await },
            move |result| {
                let Some(controller) = me.upgrade() else {
                    return;
                };
                if writes {
                    controller.write_answered(result.as_ref().err());
                }
                match result {
                    Ok(Some(known)) if controller.epoch.get() == epoch => controller.reload(known),
                    Ok(Some(_)) => {}
                    Ok(None) => controller.received(Ok(None)),
                    Err(error) => controller.received(Err(error)),
                }
            },
        );
    }

    /// Take a change off the count a quit waits on, keeping its `refused` error
    /// for the quit prompt once the window is frozen (SET-06).
    fn write_answered(&self, refused: Option<&Error>) {
        self.writes.set(self.writes.get().saturating_sub(1));
        if let Some(error) = refused.filter(|_| self.quitting.get()) {
            self.quit_failure.replace(error_text::describe(error));
        }
    }

    /// Show a read's or an action's answer, or its error. Answers may arrive
    /// out of order: parts older than the snapshot are dropped
    /// ([`order::newer`]), and all of them once a fixture has taken over.
    fn received(&self, result: Result<Option<Update>, Error>) {
        if self.offline.get() {
            return;
        }
        match result {
            Ok(update) => {
                self.frame.set_error("");
                let first = !self.loaded.replace(true);
                if let Some(update) = update {
                    let shown = self.snapshot.borrow().known;
                    let next = order::newer(update, shown).apply(&self.snapshot.borrow());
                    self.snapshot.replace(next);
                    self.render();
                } else if first {
                    self.render();
                }
            }
            Err(error) => {
                tracing::warn!(%error, "a history request failed");
                self.frame
                    .set_error(&crate::error_text::describe(&error).sentence());
            }
        }
    }

    /// Rebuild the list from the snapshot (DLG-HIS-02, DLG-HIS-04).
    fn render(&self) {
        for (group, _) in self.days.take() {
            self.frame.list.remove(&group);
        }
        let snapshot = self.snapshot.borrow();
        let view = View::build(&snapshot.history, &snapshot.targets, "", ICONS);
        self.frame.set_has_history(view.total > 0);
        let now = self
            .now
            .get()
            .unwrap_or_else(|| glib::DateTime::now_utc().map_or(0, |now| now.to_unix()));
        let zone = glib::TimeZone::local();
        let times: Vec<i64> = view.rows.iter().map(|row| row.time).collect();
        let act = self.row_act();
        let mut built = Vec::new();
        for day in days::group(&times, now, &zone) {
            let group = adw::PreferencesGroup::builder().title(&day.title).build();
            let list = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .activate_on_single_click(false)
                .build();
            list.add_css_class("boxed-list");
            let mut rows = Vec::new();
            // `days::group` hands out indices of `times`, one per row.
            for data in day
                .rows
                .into_iter()
                .filter_map(|index| view.rows.get(index))
            {
                let time = days::time_of_day(data.time, &zone, self.twelve_hour);
                let badge = badge_of(&snapshot, data.id);
                let shown = row::build(data, &time, badge.as_ref(), &act);
                list.append(&shown.row);
                rows.push((data.id, shown));
            }
            // DLG-HIS-03: double-click or Enter opens the link in the picker.
            let ids: Vec<u64> = rows.iter().map(|(id, _)| *id).collect();
            let open = Rc::clone(&act);
            list.connect_row_activated(move |_, row| {
                if let Some(&id) = usize::try_from(row.index()).ok().and_then(|i| ids.get(i)) {
                    open(RowAction::Picker(id));
                }
            });
            group.add(&list);
            self.frame.list.add(&group);
            built.push((group, rows));
        }
        self.days.replace(built);
        drop(snapshot);
        self.filter();
    }

    /// Show only the rows the search keeps (DLG-HIS-01), and pick the page.
    fn filter(&self) {
        let snapshot = self.snapshot.borrow();
        let history = &snapshot.history;
        let query = self.frame.search_entry.text();
        let matching: HashSet<u64> = filter::matching(&history.entries, &query)
            .iter()
            .map(|entry| entry.id)
            .collect();
        let mut any = false;
        for (group, rows) in self.days.borrow().iter() {
            let mut shown = false;
            for (id, row) in rows {
                let keep = matching.contains(id);
                row.row.set_visible(keep);
                shown |= keep;
            }
            group.set_visible(shown);
            any |= shown;
        }
        let name = if !self.loaded.get() {
            page::LOADING
        } else if !history.enabled {
            page::OFF
        } else if history.entries.is_empty() {
            page::EMPTY
        } else if any {
            page::LIST
        } else {
            let text = glib::markup_escape_text(query.as_str());
            self.frame
                .no_matches
                .set_description(Some(&format!("No link matches “{text}”.")));
            page::NO_MATCHES
        };
        self.frame.show_page(name);
    }

    /// What a row's menu item does.
    fn row_act(&self) -> Act {
        let me = self.me.clone();
        Rc::new(move |action| {
            if let Some(controller) = me.upgrade() {
                controller.on_row(action);
            }
        })
    }

    fn on_row(&self, action: RowAction) {
        match action {
            RowAction::Picker(id) => self.act(Action::Reopen(id, Reopen::Picker)),
            RowAction::SameTarget(id) => self.act(Action::Reopen(id, Reopen::SameTarget)),
            RowAction::Delete(id) => self.act(Action::Delete(id)),
            RowAction::Copy(text) => {
                self.frame.window.clipboard().set_text(&text);
                toast::show(&self.frame.window, adw::Toast::new("Link copied"));
            }
            RowAction::CreateRule(id) => self.create_rule(id),
        }
    }

    /// DLG-HIS-03, PICK-31: the rule editor, pre-filled with entry `id`'s
    /// host and source app; the banner says so when the entry is gone.
    fn create_rule(&self, id: u64) {
        let prefill = {
            let snapshot = self.snapshot.borrow();
            let Some(entry) = snapshot.history.entries.iter().find(|e| e.id == id) else {
                let gone = ErrorText {
                    kind: FailureKind::EntryGone,
                    ..ErrorText::default()
                };
                self.frame.set_error(&gone.sentence());
                return;
            };
            wye_core::rule::editor_prefill(&entry.final_url, entry.source.as_deref())
        };
        self.act(Action::CreateRule { prefill });
    }

    /// DLG-HIS-01: ask before forgetting everything.
    fn ask_clear(&self) {
        let dialog = window::confirm_clear();
        let clear = self.with(|this| this.act(Action::Clear));
        dialog.connect_response(Some("clear"), move |_, _| clear());
        dialog.present(Some(&self.frame.window));
    }

    /// The self-test: open the menu of the row at `index`, once it is shown.
    fn open_menu(&self, index: usize) {
        let button = self
            .days
            .borrow()
            .iter()
            .flat_map(|(_, rows)| rows.iter())
            .nth(index)
            .map(|(_, row)| row.menu_button.clone());
        if let Some(button) = button {
            glib::timeout_add_local_once(MENU_DELAY, move || button.popup());
        }
    }
}

/// The profile badge of the target entry `id` went to, as the icon takes it.
fn badge_of(snapshot: &Snapshot, id: u64) -> Option<Value> {
    let entry = snapshot.history.entries.iter().find(|e| e.id == id)?;
    let info = snapshot.targets.find(&entry.target)?;
    serde_json::to_value(info.badge.as_ref()?).ok()
}

/// The check that needs GTK, run in the kit test's child.
#[cfg(test)]
pub(crate) mod gtk_checks {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use adw::prelude::*;
    use gtk::glib;
    use wye_api::Error;
    use wye_api::names::OBJECT_PATH;
    use wye_ui_model::history::sync::Action;
    use wye_ui_model::test_support::bus::PrivateBus;

    use super::{Controller, History};
    use crate::app::Presenter as _;
    use crate::service;
    use crate::settings::store::tests::serve;

    /// A service that refuses every write once the test releases it.
    #[derive(Default)]
    struct Refusing(tokio::sync::Notify);

    #[zbus::interface(name = "dev.soldunov.wye1")]
    impl Refusing {
        /// Refuse `merge_patch` at `base_revision` once released.
        ///
        /// # Errors
        ///
        /// Always `Failed`.
        async fn update_config(&self, merge_patch: &str, base_revision: u64) -> Result<u64, Error> {
            tracing::debug!(merge_patch, base_revision, "held");
            self.0.notified().await;
            Err(Error::failed("the file is busy"))
        }
    }

    /// Run the main loop until `done`, for at most two seconds; whether it is.
    fn iterate_until(done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !done() && Instant::now() < deadline {
            glib::MainContext::default().iteration(false);
        }
        done()
    }

    /// SET-06, DLG-HIS-04: a quit waits for Turn On in the History window of
    /// `app`, and says why it was refused before the host goes.
    pub(crate) fn set_06_a_quit_waits_for_turn_on(app: &adw::Application) {
        let bus = PrivateBus::start();
        let runtime = service::new_runtime().expect("a runtime");
        let (fake, client) = runtime.block_on(serve(&bus, Refusing::default()));
        let held = runtime.block_on(fake.object_server().interface::<_, Refusing>(OBJECT_PATH));
        let held = held.expect("interface");
        service::with_bus(runtime.handle().clone(), client, || {
            let history = History::new(app);
            let controller = Rc::clone(history.controller.get_or_init(|| Controller::new(app)));
            controller.act(Action::TurnOn);
            history.freeze_edits_for_quit();
            let left = Rc::new(Cell::new(false));
            let mark = Rc::clone(&left);
            history.before_quit(Box::new(move || mark.set(true)));
            while glib::MainContext::default().iteration(false) {}
            assert!(!left.get(), "the write is not answered yet");
            runtime.block_on(async { held.get().await.0.notify_one() });
            assert!(iterate_until(|| !controller
                .quit_failure
                .borrow()
                .is_empty()));
            assert!(!left.get(), "the refusal is said first");
            controller.frame.window.destroy();
        });
    }

    /// DLG-HIS-01: a failed action shows even when the service was replaced or
    /// the window reopened (on `app`) before its answer.
    pub(crate) fn dlg_his_01_a_late_failure_still_shows(app: &adw::Application) {
        let controller = Controller::new(app);
        let failed = controller.answer();
        let read = controller.answer();
        controller.new_epoch();
        failed(Err(Error::failed("no reply")));
        assert!(controller.frame.banner.is_revealed(), "the banner says why");
        read(Ok(None));
        assert!(
            controller.frame.banner.is_revealed() && !controller.loaded.get(),
            "an earlier service's update is dropped"
        );
        controller.frame.window.destroy();
    }
}
