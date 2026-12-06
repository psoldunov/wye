//! The Rules page's parts (08-rules.md, 17-dialogs.md "Rule tester"): the
//! rule list, the rule editor, the rule tester, the rules help, the
//! source-app chooser and import/export. The page itself is
//! `crate::settings::pages::rules`.
//!
//! GTK-free, compiled from wye-ui's Qt-free model (one source for both
//! frontends; crates/wye-ui owns it):
//!
//! - [`list`]: the rows and their one-line summaries (RUL-07).
//! - [`ops`]: move, toggle, delete, undo, duplicate, save, each a new list
//!   and the merge patch that stores it (RUL-02 to RUL-28).
//! - [`draft`]: the editor's draft, its prefill and validity (RUL-10 to
//!   RUL-28, PICK-31).
//! - [`tester`]: `TestLink`'s trace as rows, and the context it sends
//!   (DLG-TST-01, DLG-TST-02).
//!
//! wye-ui's `rules/files.rs` is not shared: `GtkFileDialog` hands over a
//! `GFile`, read and written with GIO ([`transfer`]).
//!
//! On GTK:
//!
//! - [`origin`]: the rule an editor opened, and where Reload finds it
//!   (RUL-20, RUL-28).
//! - [`rule_list`]: the list card's rows (RUL-04 to RUL-07).
//! - [`editor`] with [`matcher_row`]: the rule editor sheet.
//! - [`tester_sheet`] with [`trace_rows`]: the rule tester sheet.
//! - [`help`]: the rules help dialog (RUL-19).
//! - [`transfer`]: Import Rules… and Export Rules… (RUL-02).
//! - [`script`]: opening a rule's transform script (RUL-25).

#[path = "../../../wye-ui/src/rules/draft.rs"]
pub mod draft;
pub mod editor;
pub mod help;
// `app_names` reads apps as JSON; the GTK page has them typed (`Apps::names`).
#[allow(
    dead_code,
    reason = "the file is shared whole; the GTK page uses only part of it"
)]
#[path = "../../../wye-ui/src/rules/list.rs"]
pub mod list;
pub mod matcher_row;
#[path = "../../../wye-ui/src/rules/ops.rs"]
pub mod ops;
pub mod origin;
pub mod rule_list;
pub mod script;
#[path = "../../../wye-ui/src/rules/tester.rs"]
pub mod tester;
pub mod tester_sheet;
pub mod trace_rows;
pub mod transfer;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk::prelude::ObjectExt as _;
use serde_json::Value;
use wye_api::Error;
use wye_api::apps::AppList;
use wye_core::{Modifiers, Rule};

use crate::error_text::ErrorText;
use crate::service::{self, Change, Subscription};
use crate::settings::store::SettingsStore;

/// The rules the store holds, or `None` (logged) when they cannot be read:
/// a change built on an empty list instead would delete every rule.
#[must_use]
pub fn rules(store: &SettingsStore) -> Option<Vec<Rule>> {
    let config = store.with_snapshot(|snapshot| snapshot.config.to_string());
    list::rules_of(&config)
        .inspect_err(|error| tracing::warn!(%error, "cannot change the rules"))
        .ok()
}

/// Save `rules` as the whole list (an array: the patch carries all of it,
/// SET-06).
pub fn save(store: &SettingsStore, rules: &[Rule]) {
    match ops::patch(rules) {
        Ok(patch) => store.apply_patch(&patch),
        Err(error) => tracing::warn!(%error, "cannot write the rules"),
    }
}

/// [`save`], then run `done` once the service saved the list or refused it.
pub fn save_then(
    store: &SettingsStore,
    rules: &[Rule],
    done: impl FnOnce(Result<(), ErrorText>) + 'static,
) {
    match ops::patch(rules) {
        Ok(patch) => store.apply_patch_then(&patch, done),
        Err(error) => done(Err(ErrorText::plain(format!(
            "The rules cannot be written: {error}"
        )))),
    }
}

/// RUL-06: put the `removed` rules back. Nothing is written when the list
/// holds them already, or cannot be read.
pub fn restore(store: &SettingsStore, removed: &ops::Removed) {
    if let Some(current) = rules(store).filter(|current| removed.restorable(current)) {
        save(store, &removed.restored(&current));
    }
}

/// RUL-23: whether the inventory `store` holds says `target` (a configuration
/// target) can be told to open a new window.
#[must_use]
pub fn can_force_new_window(store: &SettingsStore, target: &Value) -> bool {
    store
        .with_snapshot(|snapshot| serde_json::to_string(&snapshot.targets))
        .is_ok_and(|targets| list::opens_new_window(&targets, target))
}

/// `browsers.alternative-key`, which wins over a rule's held keys (RUL-27).
#[must_use]
pub fn alternative_key(store: &SettingsStore) -> Modifiers {
    store.with_snapshot(|snapshot| snapshot.typed_config().browsers.alternative_key)
}

/// A seed for new rule IDs ([`draft::fresh_id`]): the time in milliseconds.
#[must_use]
pub fn seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| {
            u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The installed apps (`GetApps(true)`), read once and again when the
/// inventory moves or another service takes over: names and icons for source
/// apps (RUL-07, RUL-16) and the tester's Source app popup (DLG-TST-01).
/// Clones share the list.
#[derive(Debug, Clone, Default)]
pub struct Apps {
    state: Rc<RefCell<AppsState>>,
}

/// What waits for a read of the apps.
type Waiter = Box<dyn FnOnce()>;

/// One read of the apps: which service was asked ([`AppsState::owner`]) and
/// at which inventory revision.
type Read = (u64, u64);

/// What [`Apps`] holds.
#[derive(Default)]
struct AppsState {
    list: AppList,
    /// How many times another service has taken the bus name: each counts its
    /// inventory revisions from 1 again.
    owner: u64,
    /// The read the list was asked by; `None` before the first one and after
    /// a failed one.
    asked: Option<Read>,
    /// Who waits for the read on its way; `None` when none is.
    waiting: Option<Vec<Waiter>>,
    /// Hears of a new service, once the apps come from one.
    restarts: Option<Subscription>,
}

impl std::fmt::Debug for AppsState {
    /// The list and the read it came from; the waiting callbacks have nothing
    /// to print.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AppsState")
            .field("list", &self.list)
            .field("asked", &self.asked)
            .finish_non_exhaustive()
    }
}

impl Apps {
    /// Read the apps through `store` (the fixture's under the self-test)
    /// unless they were read from its service for its inventory already.
    /// `loaded` runs once a read this call started or found on its way is in.
    /// A failed read is tried again on the next call.
    pub fn ensure(&self, store: &SettingsStore, loaded: impl FnOnce() + 'static) {
        if !store.loaded() {
            return;
        }
        self.follow_restarts(store);
        let read = {
            let mut state = self.state.borrow_mut();
            let read = (state.owner, store.inventory_revision());
            if state.asked == Some(read) {
                if let Some(waiting) = &mut state.waiting {
                    waiting.push(Box::new(loaded));
                }
                return;
            }
            state.asked = Some(read);
            state.waiting.get_or_insert_default().push(Box::new(loaded));
            read
        };
        let apps = self.clone();
        store.apps(move |result| apps.arrived(read, result));
    }

    /// Hear of another service taking the bus name, once; not under the
    /// self-test, where `store` has none.
    fn follow_restarts(&self, store: &SettingsStore) {
        if store.offline() || self.state.borrow().restarts.is_some() {
            return;
        }
        let state = Rc::downgrade(&self.state);
        let store = store.downgrade();
        let restarts = service::watch(&[], move |change| {
            if change == Change::Restarted
                && let (Some(state), Some(store)) = (state.upgrade(), store.upgrade())
            {
                Apps { state }.restarted(&store);
            }
        });
        self.state.borrow_mut().restarts = Some(restarts);
    }

    /// Another service owns the bus name: nothing read before, or still on
    /// its way, counts. Read again, then have what follows `store` read the
    /// new list: the snapshot may be the same, and then the store says
    /// nothing itself.
    fn restarted(&self, store: &SettingsStore) {
        self.state.borrow_mut().owner += 1;
        let followers = store.clone();
        self.ensure(store, move || {
            followers.emit_by_name::<()>("changed", &[]);
        });
    }

    /// `read` answered: keep the list and tell who waits, unless a newer read
    /// is on its way.
    fn arrived(&self, read: Read, result: Result<AppList, Error>) {
        let waiting = {
            let mut state = self.state.borrow_mut();
            if state.asked != Some(read) {
                return;
            }
            let waiting = state.waiting.take().unwrap_or_default();
            match result {
                Ok(list) => {
                    state.list = list;
                    waiting
                }
                Err(error) => {
                    state.asked = None;
                    tracing::info!(%error, "no apps for the rule summaries");
                    Vec::new()
                }
            }
        };
        for loaded in waiting {
            loaded();
        }
    }

    /// The list as `GetApps` returns it, for [`list::source_rows`].
    #[must_use]
    pub fn json(&self) -> String {
        serde_json::to_string(&self.state.borrow().list).unwrap_or_default()
    }

    /// Name by desktop ID, for [`list::rows`].
    #[must_use]
    pub fn names(&self) -> list::AppNames {
        self.state
            .borrow()
            .list
            .apps
            .iter()
            .map(|app| (app.id.clone(), app.name.clone()))
            .collect()
    }

    /// A copy of the list.
    #[must_use]
    pub fn get(&self) -> AppList {
        self.state.borrow().list.clone()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wye_api::apps::AppInfo;

    use super::*;

    #[test]
    fn dlg_tst_01_everyone_waiting_for_the_apps_hears_of_them() {
        let store = SettingsStore::new();
        let apps = Apps::default();
        store.load_fixture(&json!({})).expect("a fixture");
        let heard = Rc::new(std::cell::Cell::new(0));
        let hear = || {
            let heard = Rc::clone(&heard);
            move || heard.set(heard.get() + 1)
        };
        let read = (0, store.inventory_revision());
        apps.state.borrow_mut().asked = Some(read);
        apps.state.borrow_mut().waiting = Some(Vec::new());
        apps.ensure(&store, hear());
        apps.ensure(&store, hear());
        apps.arrived(read, Ok(list_of("Slack")));
        assert_eq!(heard.get(), 2);
        assert_eq!(apps.get().apps.len(), 1);
    }

    /// A list holding the one app `name`.
    fn list_of(name: &str) -> AppList {
        AppList {
            apps: vec![AppInfo {
                id: format!("{name}.desktop"),
                name: name.to_owned(),
                ..AppInfo::default()
            }],
            ..AppList::default()
        }
    }

    #[test]
    fn dlg_tst_01_a_new_service_is_asked_again_at_the_same_revision() {
        let store = SettingsStore::new();
        store
            .load_fixture(&json!({"apps": {"apps": [{"id": "new.desktop", "name": "New"}]}}))
            .expect("a fixture");
        let apps = Apps::default();
        let old = (0, store.inventory_revision());
        apps.state.borrow_mut().asked = Some(old);
        apps.state.borrow_mut().waiting = Some(Vec::new());
        apps.restarted(&store);
        apps.arrived(old, Ok(list_of("Old")));
        assert_eq!(apps.get().apps[0].name, "New");
    }

    #[test]
    fn rul_06_undo_writes_only_what_is_missing() {
        let store = SettingsStore::new();
        store
            .load_fixture(&json!({"config": {"rules": [{"id": "a", "name": "a"}]}}))
            .expect("a fixture");
        let held = rules(&store).expect("rules");
        let (rest, removed) = ops::removed(&held, 0);
        let writes = Rc::new(std::cell::Cell::new(0));
        let counted = Rc::clone(&writes);
        store.connect_changed(move |_| counted.set(counted.get() + 1));
        restore(&store, &removed);
        assert_eq!(writes.get(), 0, "the rule was never deleted");
        save(&store, &rest);
        restore(&store, &removed);
        assert_eq!(rules(&store), Some(held));
    }

    #[test]
    fn rul_23_force_new_window_follows_the_inventory() {
        let store = SettingsStore::new();
        let target = |id: &str, new_window: bool| {
            json!({"target": {"app": id}, "kind": "app", "name": id,
                   "capabilities": {"newWindow": new_window}})
        };
        store
            .load_fixture(&json!({"targets": {"targets": [
                target("firefox.desktop", true),
                target("slack.desktop", false)
            ]}}))
            .expect("a fixture");
        assert!(can_force_new_window(
            &store,
            &json!({"app": "firefox.desktop"})
        ));
        assert!(!can_force_new_window(
            &store,
            &json!({"app": "slack.desktop"})
        ));
        assert!(!can_force_new_window(&store, &json!({"default": true})));
    }
}
