//! Saving changes (SET-06): one `UpdateConfig` at a time, in the order the
//! user made them, so the last click is the one the file keeps. A change
//! shows at once; the ones behind it wait in [`Writes`]: the shared
//! [`Order`] queues them and says which read answers still count, and on top
//! of it a failed save drops the ones behind it and shows the last confirmed
//! configuration again. The read after an accepted change is waited for only
//! briefly ([`ReadBack`]): the changes behind it and a quit do not hang on it.

use adw::prelude::ObjectExt as _;
use adw::subclass::prelude::*;
use serde_json::Value;
use wye_api::Error;
use wye_api::proxy::Wye1Proxy;

use super::SettingsStore;
use crate::error_text::{self, ErrorText};
use crate::service;
use crate::settings::order::Order;
use crate::settings::patch::{self, PatchError};
use crate::settings::read_back::{ReadBack, rebased_unread};
use crate::settings::save::{self, Change, ConfigApi};
use crate::settings::snapshot::Snapshot;

/// What a caller does once its change is saved, or is not.
type Done = Box<dyn FnOnce(Result<(), ErrorText>)>;

/// The configuration the service last confirmed, and its revision.
type Confirmed = (Value, u64);

/// What the service holds after a save.
struct Saved {
    /// The configuration, as it was read back or as the patch leaves it.
    config: String,
    /// Its revision; out of date when the read back did not answer.
    revision: u64,
    /// The revision of the write when it was not read back.
    unread: Option<u64>,
}

/// The service for one save of the window's.
struct Saving {
    proxy: Wye1Proxy<'static>,
    read: ReadBack,
}

impl ConfigApi for Saving {
    /// `UpdateConfig` with `patch` on revision `base`; the new revision.
    ///
    /// # Errors
    ///
    /// The service's.
    async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
        self.read
            .write(ConfigApi::update_config(&self.proxy, patch, base))
            .await
    }

    /// `GetConfig`; the configuration and its revision.
    ///
    /// # Errors
    ///
    /// The service's, or `Failed` when the read after a write is given up.
    async fn get_config(&self) -> Result<(String, u64), Error> {
        self.read.config(ConfigApi::get_config(&self.proxy)).await
    }
}

/// One change for the service, and who waits for its answer.
struct Write {
    change: Change,
    done: Option<Done>,
}

/// The window's saves in order, and the tickets of its reads.
#[derive(Default)]
pub(super) struct Writes {
    order: Order<Write>,
    /// What to show again when a save fails.
    confirmed: Option<Confirmed>,
}

impl Writes {
    /// Whether every change is answered.
    pub(super) fn is_idle(&self) -> bool {
        self.order.is_idle()
    }

    /// The ticket of a read sent now.
    pub(super) fn read(&mut self) -> u64 {
        self.order.read()
    }

    /// Whether the answer of the read with `ticket` is still news.
    pub(super) fn is_current(&self, ticket: u64) -> bool {
        self.order.is_current(ticket)
    }

    /// Add `write`, made on `shown`. Returns it when it is to be sent now,
    /// and `None` when it waits for the one on its way.
    fn push(&mut self, write: Write, shown: Confirmed) -> Option<Write> {
        if self.order.is_idle() {
            self.confirmed = Some(shown);
        }
        self.order.write(write)
    }

    /// The change on its way was saved: the service holds `held`, `text` as
    /// it sent it, and `unread` is the write's revision when `held` was not
    /// read back. Returns the change to send next, moved to the new revision
    /// when no list it replaces changed meanwhile ([`Change::rebased`]), or,
    /// after an unread write, when it replaces none ([`rebased_unread`]).
    fn confirm(&mut self, held: Confirmed, text: &str, unread: Option<u64>) -> Option<Write> {
        let revision = held.1;
        self.confirmed = Some(held);
        self.order.written().map(|write| Write {
            change: match unread {
                Some(written) => rebased_unread(write.change, written),
                None => write.change.rebased(text, revision),
            },
            ..write
        })
    }

    /// The change on its way failed. The ones behind it were built on it,
    /// so they go too. Returns their callbacks and what to show again.
    fn fail(&mut self) -> (Vec<Done>, Option<Confirmed>) {
        let dropped = std::iter::from_fn(|| self.order.written())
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

    /// Show `patch` and queue it, with `done` to run on its answer. The
    /// change is built from the configuration shown, which includes changes
    /// still on their way, and queued before it shows: a change made while
    /// showing comes after it.
    fn write(&self, patch: &Value, done: Option<Done>) {
        let imp = self.imp();
        if imp.quitting.get() {
            if let Some(done) = done {
                done(Err(ErrorText::plain("Wye is quitting.")));
            }
            return;
        }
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
        let due = imp
            .writes
            .borrow_mut()
            .push(Write { change, done }, (before.config, before.revision));
        self.show(next);
        if let Some(write) = due {
            self.send(write);
        }
    }

    /// Send `write` to the service; [`Self::saved`] gets the answer.
    fn send(&self, write: Write) {
        let Write { change, done } = write;
        let store = self.downgrade();
        service::request(
            move |proxy| async move {
                let api = Saving {
                    proxy,
                    read: ReadBack::default(),
                };
                let (config, revision) = save::save(&api, &change).await?;
                Ok(Saved {
                    config,
                    revision,
                    unread: api.read.unread(),
                })
            },
            move |result| {
                if let Some(store) = store.upgrade() {
                    store.saved(done, result);
                }
            },
        );
    }

    /// The service's answer, `result`, to the change on its way; `done` is
    /// its caller's callback.
    fn saved(&self, done: Option<Done>, result: Result<Saved, Error>) {
        if self.offline() {
            return;
        }
        match result {
            Ok(saved) => self.confirmed(done, &saved),
            Err(error) => self.refused(done, &error),
        }
    }

    /// The change on its way is saved and the service holds what `saved`
    /// says: send the next. Once none waits, show that configuration and
    /// read the service again: a read answered while saves were out left the
    /// configuration alone, and may have seen another writer's change that no
    /// further signal announces (SET-06).
    fn confirmed(&self, done: Option<Done>, saved: &Saved) {
        let Saved {
            config,
            revision,
            unread,
        } = saved;
        let revision = *revision;
        let imp = self.imp();
        let current = imp.snapshot.borrow().clone();
        let held = current
            .with_config(config, revision)
            .unwrap_or_else(|_| current.clone());
        let next =
            imp.writes
                .borrow_mut()
                .confirm((held.config.clone(), revision), config, *unread);
        let mut known = imp.known.get();
        known.config = revision;
        imp.known.set(known);
        if next.is_none() {
            self.show(held);
        }
        if let Some(done) = done {
            done(Ok(()));
        }
        match next {
            Some(write) => self.send(write),
            None => self.poll(),
        }
    }

    /// A save failed with `error`: show the last confirmed configuration and
    /// the error, read the truth again and tell `done` and every waiting
    /// caller.
    fn refused(&self, done: Option<Done>, error: &Error) {
        let imp = self.imp();
        let (dropped, confirmed) = imp.writes.borrow_mut().fail();
        self.write_failed(error);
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
        for done in done.into_iter().chain(dropped) {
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
    use std::cell::RefCell;
    use std::rc::Rc;

    use serde_json::json;

    use super::*;

    /// A write on revision 1 that sets `size` and notes in `seen` how it
    /// ended.
    fn write(size: &str, seen: &Rc<RefCell<Vec<String>>>) -> Write {
        let (seen, name) = (Rc::clone(seen), size.to_owned());
        Write {
            change: Change {
                patch: json!({"picker": {"icon-size": size}}),
                base_revision: 1,
                base_config: json!({}),
            },
            done: Some(Box::new(move |result| {
                let ended = if result.is_ok() { "saved" } else { "dropped" };
                seen.borrow_mut().push(format!("{name} {ended}"));
            })),
        }
    }

    /// The size `write` sets.
    fn size(write: &Write) -> &str {
        write.change.patch["picker"]["icon-size"]
            .as_str()
            .unwrap_or_default()
    }

    #[test]
    fn set_06_changes_are_sent_one_at_a_time_in_order() {
        let seen = Rc::default();
        let mut writes = Writes::default();
        let shown = (json!({}), 1);
        let first = writes.push(write("large", &seen), shown.clone());
        assert!(writes.push(write("small", &seen), shown.clone()).is_none());
        assert!(writes.push(write("medium", &seen), shown).is_none());
        let mut sent = first;
        for expected in ["large", "small", "medium"] {
            let write = sent.expect("sent");
            assert_eq!(size(&write), expected);
            sent = writes.confirm((json!({}), 2), "{}", None);
            write.done.expect("a callback")(Ok(()));
        }
        assert!(sent.is_none());
        assert!(writes.is_idle());
        assert_eq!(
            *seen.borrow(),
            ["large saved", "small saved", "medium saved"]
        );
    }

    #[test]
    fn set_06_a_queued_change_moves_to_the_confirmed_revision() {
        let seen = Rc::default();
        let mut writes = Writes::default();
        writes.push(write("large", &seen), (json!({}), 1));
        writes.push(write("small", &seen), (json!({}), 1));
        let next = writes.confirm((json!({}), 2), "{}", None).expect("queued");
        assert_eq!(next.change.base_revision, 2);
    }

    #[test]
    fn set_06_rul_25_a_list_queued_behind_an_unread_write_keeps_its_base() {
        let held = json!({"rules": [{"name": "A"}, {"name": "B"}]});
        let reorder = Write {
            change: Change {
                patch: json!({"rules": [{"name": "B"}, {"name": "A"}]}),
                base_revision: 1,
                base_config: held.clone(),
            },
            done: None,
        };
        let seen = Rc::default();
        let mut writes = Writes::default();
        writes.push(write("large", &seen), (held.clone(), 1));
        writes.push(reorder, (held.clone(), 1));
        writes.push(write("small", &seen), (held.clone(), 1));
        let next = writes
            .confirm((held.clone(), 1), &held.to_string(), Some(2))
            .expect("the list");
        assert_eq!(next.change.base_revision, 1, "the service has to judge it");
        let next = writes
            .confirm((held.clone(), 1), &held.to_string(), Some(3))
            .expect("the switch");
        assert_eq!(next.change.base_revision, 3, "no list to confirm");
    }

    #[test]
    fn set_06_a_failure_drops_what_was_built_on_it() {
        let seen = Rc::default();
        let mut writes = Writes::default();
        writes.push(write("large", &seen), (json!({"a": 0}), 1));
        writes.push(write("small", &seen), (json!({"a": 1}), 1));
        writes.push(write("medium", &seen), (json!({"a": 2}), 1));
        let sent = writes
            .confirm((json!({"a": 1}), 2), "{}", None)
            .expect("small");
        let (dropped, confirmed) = writes.fail();
        assert_eq!(confirmed, Some((json!({"a": 1}), 2)));
        for done in sent.done.into_iter().chain(dropped) {
            done(Err(ErrorText::default()));
        }
        assert_eq!(*seen.borrow(), ["small dropped", "medium dropped"]);
        assert!(writes.is_idle());
        assert!(writes.push(write("later", &seen), (json!({}), 2)).is_some());
    }
}
