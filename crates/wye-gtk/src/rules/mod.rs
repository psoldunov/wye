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
//! - [`origin`]: finding the rule an editor opened when it saves or deletes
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
// Compiled from wye-ui's Qt-free model; `all_removed` is the one part the GTK
// page words differently (its own undo for Delete All Rules…).
#[allow(
    dead_code,
    reason = "the file is shared whole; the GTK page uses only part of it"
)]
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

use wye_api::Error;
use wye_api::apps::AppList;
use wye_core::{Modifiers, Rule};

use crate::error_text::ErrorText;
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
/// inventory moves: names and icons for source apps (RUL-07, RUL-16) and the
/// tester's Source app popup (DLG-TST-01). Clones share the list.
#[derive(Debug, Clone, Default)]
pub struct Apps {
    state: Rc<RefCell<AppsState>>,
}

/// What waits for a read of the apps.
type Waiter = Box<dyn FnOnce()>;

/// What [`Apps`] holds.
#[derive(Default)]
struct AppsState {
    list: AppList,
    /// The inventory revision the list was asked at; `None` before the
    /// first read and after a failed one.
    asked: Option<u64>,
    /// Who waits for the read on its way; `None` when none is.
    waiting: Option<Vec<Waiter>>,
}

impl std::fmt::Debug for AppsState {
    /// The list and the revision; the waiting callbacks have nothing to
    /// print.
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
    /// unless they were read for its inventory already. `loaded` runs once a
    /// read this call started or found on its way is in. A failed read is
    /// tried again on the next call.
    pub fn ensure(&self, store: &SettingsStore, loaded: impl FnOnce() + 'static) {
        if !store.loaded() {
            return;
        }
        let revision = store.inventory_revision();
        {
            let mut state = self.state.borrow_mut();
            if state.asked == Some(revision) {
                if let Some(waiting) = &mut state.waiting {
                    waiting.push(Box::new(loaded));
                }
                return;
            }
            state.asked = Some(revision);
            state.waiting.get_or_insert_default().push(Box::new(loaded));
        }
        let apps = self.clone();
        store.apps(move |result| apps.arrived(revision, result));
    }

    /// The read asked at `revision` answered: keep the list and tell who
    /// waits, unless a newer read is on its way.
    fn arrived(&self, revision: u64, result: Result<AppList, Error>) {
        let waiting = {
            let mut state = self.state.borrow_mut();
            if state.asked != Some(revision) {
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
        apps.state.borrow_mut().asked = Some(store.inventory_revision());
        apps.state.borrow_mut().waiting = Some(Vec::new());
        apps.ensure(&store, hear());
        apps.ensure(&store, hear());
        let list = AppList {
            apps: vec![AppInfo {
                id: "slack.desktop".to_owned(),
                name: "Slack".to_owned(),
                ..AppInfo::default()
            }],
            ..AppList::default()
        };
        apps.arrived(store.inventory_revision(), Ok(list));
        assert_eq!(heard.get(), 2);
        assert_eq!(apps.get().apps.len(), 1);
    }
}
