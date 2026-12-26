//! Changing the configuration and the UI state (SET-06, SET-08). Every change
//! goes through the window's [`Edits`](wye_ui_model::edits::Edits), which
//! orders them and says what to do next; this module runs its calls and does
//! what each step says.

use adw::prelude::ObjectExt as _;
use adw::subclass::prelude::*;
use serde_json::Value;
use wye_ui_model::edits::{Call, Step, Write};
use wye_ui_model::settings::patch::{self, PatchError};

use super::SettingsStore;
use crate::error_text::{self, ErrorText};
use crate::service;

/// What a caller does once its change is saved, or is not.
pub(super) type Done = Box<dyn FnOnce(Result<(), ErrorText>)>;

impl SettingsStore {
    /// Save a merge patch (SET-06): show it now, send it in its turn.
    pub fn apply_patch(&self, patch: &Value) {
        self.edit(Write::Config(patch.clone()), None);
    }

    /// [`Self::apply_patch`], then run `done` once the service saved the
    /// change or refused it. While `offline` it counts as saved at once.
    pub fn apply_patch_then(
        &self,
        patch: &Value,
        done: impl FnOnce(Result<(), ErrorText>) + 'static,
    ) {
        self.edit(Write::Config(patch.clone()), Some(Box::new(done)));
    }

    /// Merge `patch` into `Status.uiState` (`UpdateUiState`).
    pub fn update_ui_state(&self, patch: &Value) {
        self.edit(Write::UiState(patch.clone()), None);
    }

    /// Save what a patch builder returned, or show why it failed.
    pub fn save_built(&self, built: Result<Value, PatchError>) {
        match built {
            Ok(patch) => self.apply_patch(&patch),
            Err(error) => self.set_error(ErrorText::plain(error.to_string())),
        }
    }

    /// Make `write`, with `done` to run once it ended. Refused once a quit
    /// froze edits.
    fn edit(&self, write: Write, done: Option<Done>) {
        if self.imp().quitting.get() {
            if let Some(done) = done {
                done(Err(ErrorText::plain("Wye is quitting.")));
            }
            return;
        }
        self.send(write, done);
    }

    /// [`Self::edit`] also during a quit, for a change accepted before it and
    /// still counted by its `Changing`.
    pub(super) fn send(&self, write: Write, done: Option<Done>) {
        let imp = self.imp();
        let (id, step) = imp.edits.borrow_mut().edit(write);
        if let Some(done) = done {
            imp.waiting.borrow_mut().insert(id, done);
        }
        self.follow(step);
    }

    /// Run `call` on the service. Nothing is read once edits are frozen and
    /// answered: the service may be gone by then, and a call would start it
    /// again (KEY-50).
    pub(super) fn run(&self, call: Option<Call>) {
        let imp = self.imp();
        let Some(call) = call else { return };
        if imp.quitting.get() && imp.edits.borrow().is_idle() {
            return;
        }
        let id = call.id;
        let store = self.downgrade();
        service::request(
            move |proxy| async move { call.run(&proxy).await },
            move |answer| {
                if let Some(store) = store.upgrade() {
                    let step = store.imp().edits.borrow_mut().answered(id, answer);
                    store.follow(step);
                }
            },
        );
    }

    /// Do what `step` says. The change shows before its caller hears how it
    /// ended, so a sheet that stays open sees the list as it is now (RUL-20).
    fn follow(&self, step: Step) {
        if step.changed {
            self.publish(matches!(step.read, Some(Ok(()))));
        }
        let mut reason = ErrorText::default();
        if let Some(error) = &step.refused {
            self.write_failed(error);
            reason = error_text::describe(error);
        }
        for (id, saved) in step.ended {
            let done = self.imp().waiting.borrow_mut().remove(&id);
            if let Some(done) = done {
                done(if saved { Ok(()) } else { Err(reason.clone()) });
            }
        }
        match step.read {
            Some(Ok(())) => self.set_connection_error(ErrorText::default()),
            Some(Err(error)) => {
                tracing::debug!(%error, "cannot read the service");
                self.set_connection_error(error_text::describe(&error));
            }
            None => {}
        }
        self.run(step.call);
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
