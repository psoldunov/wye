//! First run's calls on the service (SET-06, ONB-03, ONB-04). Choices go out
//! one at a time in the order made, and a read's answer counts only while
//! nothing was asked since and no choice is on its way, both by the shared
//! [`Order`], as `OnboardingBackend` does on KDE
//! (crates/wye-ui/src/bridge/onboarding.rs). The service is read again once
//! the last choice is answered.

use wye_api::Error;

use super::Controller;
use super::sync::{self, Action};
use crate::error_text;
use crate::service;
use crate::settings::snapshot::Snapshot;
use crate::settings::store::order::Order;

/// The choices still to be answered, each with the state it was made on, and
/// which read answers still count.
pub(super) type Calls = Order<(Action, Snapshot)>;

/// Whether the answer of the read with `ticket` may replace what `calls`'
/// window shows: nothing was asked since, and no choice is on its way, which
/// it would undo.
fn counts(calls: &Calls, ticket: u64) -> bool {
    calls.is_current(ticket) && calls.is_idle()
}

impl Controller {
    /// Carry out `action` after the choices made before it, showing its
    /// effect at once. A status the service has not confirmed is only shown
    /// when there is no service to ask. A choice made while none is on its
    /// way clears the message bar.
    pub(super) fn apply(&self, action: Action) {
        let offline = self.offline.get();
        let before = self.snapshot.borrow().clone();
        let preview = (offline || matches!(action, Action::Patch(_) | Action::Finish))
            .then(|| sync::preview(&before, &action));
        let due = if offline {
            None
        } else {
            if self.calls.borrow().is_idle() {
                self.banner.set_revealed(false);
            }
            self.calls.borrow_mut().write((action, before))
        };
        if let Some(snapshot) = preview {
            self.adopt(snapshot);
        }
        if let Some(choice) = due {
            self.dispatch(choice);
        }
    }

    /// Show `snapshot` from now on.
    fn adopt(&self, snapshot: Snapshot) {
        self.snapshot.replace(snapshot);
        self.publish();
    }

    /// Log `error` and show it in the message bar.
    fn fail(&self, error: &Error) {
        tracing::warn!(%error, "first-run request failed");
        self.show_error(&error_text::describe(error));
    }

    /// Send `choice`, the one on its way: an action and the state it was made
    /// on. [`Self::written`] gets the answer.
    fn dispatch(&self, (action, before): (Action, Snapshot)) {
        let me = self.me.clone();
        service::request(
            move |proxy| async move { sync::run(&proxy, action, &before).await },
            move |result| {
                if let Some(controller) = me.upgrade() {
                    controller.written(result);
                }
            },
        );
    }

    /// The `result` of the choice on its way: the state the service holds, or
    /// why it refused. Sends the next choice. After the last one, shows its
    /// answer and reads everything again, which also undoes a refused choice
    /// on screen (ONB-03); nothing is read once the walk-through ended
    /// (ONB-06).
    fn written(&self, result: Result<Snapshot, Error>) {
        let next = self.calls.borrow_mut().written();
        if self.offline.get() {
            return;
        }
        match result {
            Ok(snapshot) if next.is_none() => self.adopt(snapshot),
            Ok(_) => {}
            Err(error) => self.fail(&error),
        }
        match next {
            Some(choice) => self.dispatch(choice),
            None if !self.finished.get() => self.reload(),
            None => {}
        }
    }

    /// Read everything from the service; [`Self::received`] gets the answer.
    pub(super) fn reload(&self) {
        let ticket = self.calls.borrow_mut().read();
        let me = self.me.clone();
        service::request(
            |proxy| async move { sync::load(&proxy).await },
            move |result| {
                if let Some(controller) = me.upgrade() {
                    controller.received(ticket, result);
                }
            },
        );
    }

    /// The `result` of the read with `ticket`, dropped when it no longer
    /// [`counts`]. A failed read is shown and not repeated: the next change
    /// the service announces, or reopening the dialog, reads again.
    fn received(&self, ticket: u64, result: Result<Snapshot, Error>) {
        if self.offline.get() || !counts(&self.calls.borrow(), ticket) {
            return;
        }
        match result {
            Ok(snapshot) => self.adopt(snapshot),
            Err(error) => self.fail(&error),
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unused_async_trait_impl,
    reason = "the fake service answers at once; the trait's methods are async"
)]
mod tests {
    use std::sync::Mutex;

    use serde_json::{Value, json};
    use wye_core::merge_patch;

    use super::*;
    use crate::onboarding::choices;
    use crate::settings::save::ConfigApi;

    /// A configuration and its revision in memory, refusing a stale one.
    struct Fake {
        held: Mutex<(Value, u64)>,
    }

    impl ConfigApi for Fake {
        /// Apply `patch` on revision `base`; returns the new revision, or
        /// `Conflict` when `base` is stale.
        async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
            let mut held = self.held.lock().expect("lock");
            if base != held.1 {
                return Err(Error::Conflict("stale".into()));
            }
            let patch: Value = serde_json::from_str(patch).expect("a patch");
            *held = (merge_patch::apply(&held.0, &patch), held.1 + 1);
            Ok(held.1)
        }

        /// The configuration and revision held.
        async fn get_config(&self) -> Result<(String, u64), Error> {
            let held = self.held.lock().expect("lock");
            Ok((held.0.to_string(), held.1))
        }
    }

    /// A patch choice asks only for the configuration: the rest fails.
    impl sync::Api for Fake {
        /// Not asked.
        async fn status(&self) -> Result<String, Error> {
            Err(Error::failed("not asked"))
        }

        /// Not asked.
        async fn get_targets(&self) -> Result<String, Error> {
            Err(Error::failed("not asked"))
        }

        /// Not asked.
        async fn get_services(&self) -> Result<String, Error> {
            Err(Error::failed("not asked"))
        }

        /// Not asked.
        async fn make_default(&self) -> Result<(), Error> {
            Err(Error::failed("not asked"))
        }

        /// Not asked.
        async fn keep_current_default(&self) -> Result<(), Error> {
            Err(Error::failed("not asked"))
        }

        /// Not asked.
        async fn update_ui_state(&self, _patch: &str) -> Result<(), Error> {
            Err(Error::failed("not asked"))
        }
    }

    #[tokio::test]
    async fn set_06_onb_03_a_choice_made_while_the_seed_is_saving_is_kept() {
        let empty = json!({"browsers": {"shown": []}});
        let loaded = Snapshot::default()
            .with_config(&empty.to_string(), 1)
            .expect("a configuration");
        let api = Fake {
            held: Mutex::new((empty, 1)),
        };
        let (a, b) = (
            json!({"target": {"app": "a.desktop"}}),
            json!({"target": {"app": "b.desktop"}}),
        );
        let mut calls = Calls::default();
        let early = calls.read();
        let seed = Action::Patch(choices::shown_patch(&[a, b.clone()]));
        let seeded = sync::preview(&loaded, &seed);
        let (action, before) = calls.write((seed, loaded)).expect("sent at once");
        let toggle = Action::Patch(choices::shown_patch(std::slice::from_ref(&b)));
        assert!(
            calls.write((toggle, seeded)).is_none(),
            "waits for the seed"
        );
        sync::run(&api, action, &before).await.expect("seeded");
        let (action, before) = calls.written().expect("then the choice");
        let held = sync::run(&api, action, &before).await.expect("saved");
        assert!(calls.written().is_none());
        assert_eq!(held.config["browsers"]["shown"], json!([b]));
        assert!(!counts(&calls, early), "a read from before would undo it");
    }
}
