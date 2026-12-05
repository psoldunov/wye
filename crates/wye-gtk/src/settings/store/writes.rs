//! Saving changes (SET-06): one `UpdateConfig` at a time, in the order the
//! user made them, so the last click is the one the file keeps. A change
//! shows at once; the ones behind it wait in [`Writes`].

use std::collections::VecDeque;

use adw::subclass::prelude::*;
use gtk::glib;
use serde_json::Value;
use wye_api::Error;

use super::SettingsStore;
use crate::error_text::{self, ErrorText};
use crate::service;
use crate::settings::patch::{self, PatchError};
use crate::settings::save::{self, Change};
use crate::settings::snapshot::Snapshot;

/// What a caller does once its change is saved, or is not.
type Done = Box<dyn FnOnce(Result<(), ErrorText>)>;

/// The configuration the service last confirmed, and its revision.
type Confirmed = (Value, u64);

/// One change waiting for the service.
struct Write {
    change: Change,
    done: Option<Done>,
}

/// The changes not yet confirmed; the first one is on its way.
#[derive(Default)]
pub(super) struct Writes {
    queue: VecDeque<Write>,
    /// What to show again when a save fails.
    confirmed: Option<Confirmed>,
}

impl Writes {
    /// Whether every change is confirmed.
    pub(super) fn is_idle(&self) -> bool {
        self.queue.is_empty()
    }

    /// Queue `write`, made on `shown`. Returns the change to send now, if
    /// none is on its way.
    fn push(&mut self, write: Write, shown: Confirmed) -> Option<Change> {
        let idle = self.queue.is_empty();
        if idle {
            self.confirmed = Some(shown);
        }
        let send = idle.then(|| write.change.clone());
        self.queue.push_back(write);
        send
    }

    /// The change on its way was saved and the service holds `held`.
    /// Returns its callback and the change to send next.
    fn confirm(&mut self, held: Confirmed) -> (Option<Done>, Option<Change>) {
        let done = self.queue.pop_front().and_then(|write| write.done);
        self.confirmed = Some(held);
        let next = self.queue.front().map(|write| write.change.clone());
        (done, next)
    }

    /// The change on its way failed. The ones behind it were built on it,
    /// so they go too. Returns every callback and what to show again.
    fn fail(&mut self) -> (Vec<Done>, Option<Confirmed>) {
        let dropped = self
            .queue
            .drain(..)
            .filter_map(|write| write.done)
            .collect();
        (dropped, self.confirmed.take())
    }
}

impl SettingsStore {
    /// Save a merge patch (SET-06): show it now, send it in its turn.
    pub fn apply_patch(&self, patch: &Value) {
        self.write(patch, None);
    }

    /// [`Self::apply_patch`], then run `done` once the service saved the
    /// change or refused it. While `offline` it counts as saved at once.
    pub fn apply_patch_then(
        &self,
        patch: &Value,
        done: impl FnOnce(Result<(), ErrorText>) + 'static,
    ) {
        self.write(patch, Some(Box::new(done)));
    }

    /// Save what a patch builder returned, or show why it failed.
    pub fn save_built(&self, built: Result<Value, PatchError>) {
        match built {
            Ok(patch) => self.apply_patch(&patch),
            Err(error) => self.set_error(ErrorText::plain(error.to_string())),
        }
    }

    /// Show `patch` and queue it. The change is built from the configuration
    /// shown, which includes changes still on their way, and queued before it
    /// shows: a change made while showing comes after it.
    fn write(&self, patch: &Value, done: Option<Done>) {
        let imp = self.imp();
        let before = imp.snapshot.borrow().clone();
        let next = before.with_patch(patch, before.revision);
        if self.offline() {
            self.show(next);
            if let Some(done) = done {
                done(Ok(()));
            }
            return;
        }
        let change = Change {
            patch: patch.clone(),
            base_revision: before.revision,
            base_config: before.config.clone(),
        };
        let send = imp
            .writes
            .borrow_mut()
            .push(Write { change, done }, (before.config, before.revision));
        self.show(next);
        if let Some(change) = send {
            self.send(change);
        }
    }

    /// Send `change` to the service.
    fn send(&self, change: Change) {
        service::request(
            move |proxy| async move { save::save(&proxy, &change).await },
            glib::clone!(
                #[weak(rename_to = store)]
                self,
                move |result| store.saved(result)
            ),
        );
    }

    /// The service's answer to the change on its way.
    fn saved(&self, result: Result<(String, u64), Error>) {
        if self.offline() {
            return;
        }
        match result {
            Ok((config, revision)) => self.confirmed(&config, revision),
            Err(error) => self.refused(&error),
        }
    }

    /// The change on its way is saved; send the next, or show what the
    /// service holds once none waits.
    fn confirmed(&self, config: &str, revision: u64) {
        let imp = self.imp();
        let current = imp.snapshot.borrow().clone();
        let held = current
            .with_config(config, revision)
            .unwrap_or_else(|_| current.clone());
        let (done, next) = imp
            .writes
            .borrow_mut()
            .confirm((held.config.clone(), revision));
        let mut known = imp.known.get();
        known.config = revision;
        imp.known.set(known);
        if next.is_none() {
            self.show(held);
        }
        if let Some(done) = done {
            done(Ok(()));
        }
        if let Some(change) = next {
            self.send(change);
        }
    }

    /// A save failed: show the last confirmed configuration and the error,
    /// read the truth again and tell every waiting caller.
    fn refused(&self, error: &Error) {
        let imp = self.imp();
        let (dropped, confirmed) = imp.writes.borrow_mut().fail();
        self.fail(error);
        if let Some((config, revision)) = confirmed {
            let current = imp.snapshot.borrow().clone();
            self.show(Snapshot {
                config,
                revision,
                ..current
            });
        }
        self.refresh();
        let text = error_text::describe(error);
        for done in dropped {
            done(Err(text.clone()));
        }
    }

    /// Set the key at the dotted `path` to `value`: switches, radio groups,
    /// entries. `Value::Null` returns it to its default.
    pub fn set_value(&self, path: &str, value: Value) {
        self.save_built(patch::set(path, value));
    }

    /// Set the target at `path` (`browsers.primary`) to `target`.
    pub fn set_target(&self, path: &str, target: &Value) {
        self.save_built(patch::set_target(path, target));
    }

    /// Map web service `service` to `target` (APP-04, APP-06).
    pub fn set_service_target(&self, service: &str, target: &Value) {
        self.save_built(patch::set_service_target(service, target));
    }

    /// Set the modifier chooser at `path` to the pressed buttons (KEY-01).
    pub fn set_modifiers(&self, path: &str, names: &[String]) {
        self.save_built(patch::set_modifiers(path, names));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A write that sets `size` and notes in `seen` how it ended.
    fn write(size: &str, seen: &std::rc::Rc<std::cell::RefCell<Vec<String>>>) -> Write {
        let (seen, name) = (std::rc::Rc::clone(seen), size.to_owned());
        Write {
            change: Change::unchecked(json!({"picker": {"icon-size": size}})),
            done: Some(Box::new(move |result| {
                let ended = if result.is_ok() { "saved" } else { "dropped" };
                seen.borrow_mut().push(format!("{name} {ended}"));
            })),
        }
    }

    /// The size a change sets.
    fn size(change: Option<Change>) -> Option<String> {
        change?.patch["picker"]["icon-size"]
            .as_str()
            .map(str::to_owned)
    }

    #[test]
    fn set_06_changes_are_sent_one_at_a_time_in_order() {
        let seen = std::rc::Rc::default();
        let mut writes = Writes::default();
        let shown = (json!({}), 1);
        assert_eq!(
            size(writes.push(write("large", &seen), shown.clone())).as_deref(),
            Some("large")
        );
        assert_eq!(
            size(writes.push(write("small", &seen), shown.clone())),
            None
        );
        assert_eq!(size(writes.push(write("medium", &seen), shown)), None);
        for next in [Some("small"), Some("medium"), None] {
            let (done, change) = writes.confirm((json!({}), 2));
            done.expect("a callback")(Ok(()));
            assert_eq!(size(change).as_deref(), next);
        }
        assert!(writes.is_idle());
        assert_eq!(
            *seen.borrow(),
            ["large saved", "small saved", "medium saved"]
        );
    }

    #[test]
    fn set_06_a_failure_drops_what_was_built_on_it() {
        let seen = std::rc::Rc::default();
        let mut writes = Writes::default();
        writes.push(write("large", &seen), (json!({"a": 0}), 1));
        writes.push(write("small", &seen), (json!({"a": 1}), 1));
        writes.push(write("medium", &seen), (json!({"a": 2}), 1));
        writes.confirm((json!({"a": 1}), 2));
        let (dropped, confirmed) = writes.fail();
        assert_eq!(confirmed, Some((json!({"a": 1}), 2)));
        for done in dropped {
            done(Err(ErrorText::default()));
        }
        assert_eq!(*seen.borrow(), ["small dropped", "medium dropped"]);
        assert!(writes.is_idle());
    }
}
