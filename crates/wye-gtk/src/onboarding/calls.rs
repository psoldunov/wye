//! First run's calls on the service (SET-06, ONB-03, ONB-04). Choices go out
//! one at a time in the order made, and a read's answer counts only while
//! nothing was asked since and no choice is on its way, both by the shared
//! [`Order`], as `OnboardingBackend` does on KDE
//! (crates/wye-ui/src/bridge/onboarding.rs). The service is read again once
//! the last choice is answered.

use std::future::Future;
use std::time::Duration;

use adw::prelude::*;
use wye_api::Error;

use super::Controller;
use super::sync::{self, Action};
use crate::error_text;
use crate::service;
use crate::settings::order::Order;
use crate::settings::read_back::{ReadBack, after_write};
use crate::settings::save::{Change, ConfigApi};
use crate::settings::snapshot::Snapshot;

/// The choices still to be answered, each with the state it was made on, and
/// which read answers still count.
pub(super) type Calls = Order<(Action, Snapshot)>;

/// How long a choice's write, with its retry after a conflict, can keep Done
/// waiting for an answer.
pub(super) const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// The service for one choice. Its write has until `by` as one unit, not as
/// long for each call in turn, and the read after it less still
/// ([`ReadBack`]), so a read-back that never answers ends in its caller's
/// fallback instead of taking the acknowledged write down with it (ONB-05,
/// SET-06).
struct Bounded<A> {
    api: A,
    by: tokio::time::Instant,
    read: ReadBack,
}

impl<A: Sync> Bounded<A> {
    /// `api` for a choice made now whose write may take `limit`.
    fn new(api: A, limit: Duration) -> Self {
        Self {
            api,
            by: tokio::time::Instant::now() + limit,
            read: ReadBack::default(),
        }
    }

    /// What `call` answers.
    ///
    /// # Errors
    ///
    /// Its own, or `Failed` when it does not answer before the choice's time
    /// is up.
    async fn within<T>(
        &self,
        call: impl Future<Output = Result<T, Error>> + Send,
    ) -> Result<T, Error> {
        tokio::time::timeout_at(self.by, call)
            .await
            .map_err(|_| Error::failed("Wye could not confirm a first-run change."))?
    }
}

impl<A: sync::Api> ConfigApi for Bounded<A> {
    /// `UpdateConfig`, bounded.
    async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
        self.read
            .write(self.within(self.api.update_config(patch, base)))
            .await
    }

    /// `GetConfig`, bounded.
    async fn get_config(&self) -> Result<(String, u64), Error> {
        self.read.config(self.within(self.api.get_config())).await
    }
}

impl<A: sync::Api> sync::Api for Bounded<A> {
    /// `Status`, which a choice asks only to read back a change the service
    /// accepted.
    async fn status(&self) -> Result<String, Error> {
        after_write(self.within(self.api.status())).await
    }

    /// `GetTargets`, bounded.
    async fn get_targets(&self) -> Result<String, Error> {
        self.within(self.api.get_targets()).await
    }

    /// `GetServices`, bounded.
    async fn get_services(&self) -> Result<String, Error> {
        self.within(self.api.get_services()).await
    }

    /// `MakeDefault`, bounded.
    async fn make_default(&self) -> Result<(), Error> {
        self.within(self.api.make_default()).await
    }

    /// `KeepCurrentDefault`, bounded.
    async fn keep_current_default(&self) -> Result<(), Error> {
        self.within(self.api.keep_current_default()).await
    }

    /// `UpdateUiState` with `patch`, bounded.
    async fn update_ui_state(&self, patch: &str) -> Result<(), Error> {
        self.within(self.api.update_ui_state(patch)).await
    }
}

/// Whether Done is waiting for choices, saving completion, or has closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Completion {
    Editing,
    Waiting,
    Saving,
    Closed,
}

impl Completion {
    /// Once the queues are `idle`, let Done save completion if no choice
    /// has `failed`. Otherwise return to editing so the refusal can be addressed.
    fn after_writes(self, idle: bool, failed: bool) -> Self {
        match self {
            Self::Waiting if idle && failed => Self::Editing,
            Self::Waiting if idle => Self::Saving,
            _ => self,
        }
    }
}

/// Whether the answer of the read with `ticket` may replace what `calls`'
/// window shows: nothing was asked since, and no choice is on its way, which
/// it would undo.
fn counts(calls: &Calls, ticket: u64) -> bool {
    calls.is_current(ticket) && calls.is_idle()
}

impl Controller {
    /// Carry out `action` after the choices made before it, showing its
    /// effect at once. A status the service has not confirmed is only shown
    /// when there is no service to ask. Keep a refused choice visible until
    /// it is acknowledged.
    pub(super) fn apply(&self, action: Action) {
        let finishing = matches!(action, Action::Finish);
        if !finishing && (self.quitting.get() || self.completion.get() != Completion::Editing) {
            return;
        }
        let offline = self.offline.get();
        let before = self.snapshot.borrow().clone();
        let preview = (offline || matches!(action, Action::Patch(_)))
            .then(|| sync::preview(&before, &action));
        let due = if offline {
            None
        } else {
            if self.calls.borrow().is_idle() && self.choice_error.borrow().is_empty() {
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
        if offline && finishing {
            self.finish_saved();
        }
    }

    /// Whether all queued choices and the GNOME integration call have settled.
    pub(super) fn writes_idle(&self) -> bool {
        self.calls.borrow().is_idle() && !self.shell_writing.get()
    }

    /// Move explicit Done from waiting to saving or back to editing.
    pub(super) fn advance_finish(&self) {
        let current = self.completion.get();
        let next = current.after_writes(self.writes_idle(), !self.choice_error.borrow().is_empty());
        if current == next {
            return;
        }
        self.completion.set(next);
        match next {
            Completion::Saving => self.apply(Action::Finish),
            Completion::Editing => self.set_editable(!self.quitting.get()),
            Completion::Waiting | Completion::Closed => {}
        }
    }

    /// Close explicit Done after the service has stored the completion flag.
    fn finish_saved(&self) {
        if self.completion.get() == Completion::Saving {
            self.completion.set(Completion::Closed);
            self.subscription.take();
            self.dialog.force_close();
        }
    }

    /// Show `snapshot` from now on.
    fn adopt(&self, snapshot: Snapshot) {
        self.snapshot.replace(snapshot);
        self.publish();
    }

    /// Remember a refused choice or Finish `error` and show it where the user
    /// can acknowledge it, including after an ONB-06 early close.
    pub(super) fn choice_failed(&self, error: &Error) {
        tracing::warn!(%error, "first-run request failed");
        let failure = error_text::describe(error);
        if self.quitting.get() {
            self.quit_failure.replace(failure.clone());
        }
        self.choice_error.replace(failure.clone());
        if self.completion.get() == Completion::Closed {
            self.show_closed_failure(&failure);
        } else {
            self.show_error(&failure);
        }
    }

    /// Send `choice`, the one on its way: an action and the state it was made
    /// on. [`Self::written`] gets the answer.
    fn dispatch(&self, (action, before): (Action, Snapshot)) {
        let finishing = matches!(action, Action::Finish);
        let me = self.me.clone();
        service::request(
            move |proxy| async move {
                let api = Bounded::new(proxy, WRITE_TIMEOUT);
                let result = sync::run(&api, action, &before).await;
                Ok((result, api.read.unread()))
            },
            move |answer| {
                if let Some(controller) = me.upgrade() {
                    let (result, unread) = answer.unwrap_or_else(|error| (Err(error), None));
                    controller.written(finishing, result, unread);
                }
            },
        );
    }

    /// Handle the `result` for the choice or the `finishing` write, `unread`
    /// being the write's revision when it was not read back, then send the
    /// next choice or reload the reconciled state (ONB-03, ONB-06).
    fn written(&self, finishing: bool, result: Result<Snapshot, Error>, unread: Option<u64>) {
        let next = self.calls.borrow_mut().written();
        if self.offline.get() {
            return;
        }
        let next = match (&result, unread) {
            (Ok(held), Some(revision)) => next.map(|choice| follow(choice, held, revision)),
            _ => next,
        };
        match result {
            Ok(_) if finishing => self.finish_saved(),
            Ok(snapshot) if next.is_none() => self.adopt(snapshot),
            Ok(_) => {}
            Err(error) => {
                if finishing && self.completion.get() == Completion::Saving {
                    self.completion.set(Completion::Editing);
                    self.set_editable(!self.quitting.get());
                }
                self.choice_failed(&error);
            }
        }
        match next {
            Some(choice) => self.dispatch(choice),
            None if self.completion.get() != Completion::Closed && !self.quitting.get() => {
                self.reload();
            }
            None => {}
        }
        self.advance_finish();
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
            Err(error) => {
                tracing::warn!(%error, "first-run read failed");
                if self.choice_error.borrow().is_empty() {
                    self.show_error(&error_text::describe(&error));
                }
            }
        }
    }
}

/// The choice queued behind one whose write was accepted at `revision` and
/// not read back, moved to that revision when no list it replaces differs in
/// `held`, the state that write leaves: it then needs no read to be saved
/// (SET-06).
fn follow(
    (action, before): (Action, Snapshot),
    held: &Snapshot,
    revision: u64,
) -> (Action, Snapshot) {
    let Action::Patch(patch) = &action else {
        return (action, before);
    };
    let change = Change {
        patch: patch.clone(),
        base_revision: before.revision,
        base_config: before.config.clone(),
    };
    let revision = change
        .rebased(&held.config.to_string(), revision)
        .base_revision;
    (action, Snapshot { revision, ..before })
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

    /// A service that takes every write and answers no read.
    struct Silent;

    impl ConfigApi for Silent {
        /// Taken; returns the next revision.
        async fn update_config(&self, _patch: &str, base: u64) -> Result<u64, Error> {
            Ok(base + 1)
        }

        /// Never answered.
        async fn get_config(&self) -> Result<(String, u64), Error> {
            std::future::pending().await
        }
    }

    impl sync::Api for Silent {
        /// Never answered.
        async fn status(&self) -> Result<String, Error> {
            std::future::pending().await
        }

        /// Not asked.
        async fn get_targets(&self) -> Result<String, Error> {
            Err(Error::failed("not asked"))
        }

        /// Not asked.
        async fn get_services(&self) -> Result<String, Error> {
            Err(Error::failed("not asked"))
        }

        /// Taken.
        async fn make_default(&self) -> Result<(), Error> {
            Ok(())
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
    async fn onb_05_a_write_whose_read_back_never_answers_still_counts() {
        let before = Snapshot::default();
        let api = Bounded::new(Silent, Duration::from_millis(20));
        let saved = sync::run(&api, Action::Patch(choices::launch_patch(false)), &before)
            .await
            .expect("saved");
        assert_eq!(saved.config["general"]["launch-at-login"], json!(false));
        let api = Bounded::new(Silent, Duration::from_millis(20));
        let registered = sync::run(&api, Action::MakeDefault, &before)
            .await
            .expect("made the default");
        assert!(registered.status.default_browser.is_default);
    }

    /// A service that answers every call after a delay, and refuses the
    /// first write as stale.
    struct Slow {
        refused: Mutex<bool>,
    }

    /// How long [`Slow`] takes over each call.
    const DELAY: Duration = Duration::from_millis(60);

    impl ConfigApi for Slow {
        /// `Conflict` the first time, then taken.
        async fn update_config(&self, _patch: &str, base: u64) -> Result<u64, Error> {
            tokio::time::sleep(DELAY).await;
            if std::mem::replace(&mut *self.refused.lock().expect("lock"), true) {
                Ok(base + 1)
            } else {
                Err(Error::Conflict("stale".into()))
            }
        }

        /// An empty configuration.
        async fn get_config(&self) -> Result<(String, u64), Error> {
            tokio::time::sleep(DELAY).await;
            Ok(("{}".to_owned(), 2))
        }
    }

    /// A patch choice asks only for the configuration: the rest fails.
    impl sync::Api for Slow {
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
    async fn onb_05_the_calls_of_one_write_share_its_time() {
        let slow = Slow {
            refused: Mutex::new(false),
        };
        let api = Bounded::new(slow, Duration::from_millis(100));
        let choice = Action::Patch(choices::launch_patch(false));
        sync::run(&api, choice, &Snapshot::default())
            .await
            .expect_err("a retry does not start the time again");
    }

    /// A service that checks each write's revision and answers no read.
    struct Unreadable {
        revision: Mutex<u64>,
    }

    impl ConfigApi for Unreadable {
        /// Taken on the revision held, `Conflict` on another.
        async fn update_config(&self, _patch: &str, base: u64) -> Result<u64, Error> {
            let mut revision = self.revision.lock().expect("lock");
            if base != *revision {
                return Err(Error::Conflict("stale".into()));
            }
            *revision += 1;
            Ok(*revision)
        }

        /// Never answers.
        async fn get_config(&self) -> Result<(String, u64), Error> {
            std::future::pending().await
        }
    }

    /// A patch choice asks only for the configuration: the rest fails.
    impl sync::Api for &Unreadable {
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

    impl ConfigApi for &Unreadable {
        /// As [`Unreadable`]'s.
        async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
            (**self).update_config(patch, base).await
        }

        /// As [`Unreadable`]'s.
        async fn get_config(&self) -> Result<(String, u64), Error> {
            (**self).get_config().await
        }
    }

    #[tokio::test]
    async fn set_06_a_choice_behind_an_unread_write_is_still_saved() {
        let service = Unreadable {
            revision: Mutex::new(1),
        };
        let loaded = Snapshot::default()
            .with_config("{}", 1)
            .expect("a configuration");
        let first = Action::Patch(choices::launch_patch(false));
        let second = Action::Patch(choices::launch_patch(true));
        let queued = (second, sync::preview(&loaded, &first));
        let api = Bounded::new(&service, WRITE_TIMEOUT);
        let held = sync::run(&api, first, &loaded).await.expect("saved");
        let unread = api.read.unread().expect("not read back");
        let (action, before) = follow(queued, &held, unread);
        let api = Bounded::new(&service, WRITE_TIMEOUT);
        sync::run(&api, action, &before)
            .await
            .expect("saved without a read");
        assert_eq!(*service.revision.lock().expect("lock"), 3);
    }

    #[test]
    /// ONB-05: Done waits for both choices and keeps the dialog open on a refusal.
    fn onb_03_onb_05_done_waits_for_choices_and_stops_on_refusal() {
        let mut calls = Calls::default();
        let first = Action::Patch(choices::launch_patch(false));
        let second = Action::Patch(choices::launch_patch(true));
        assert!(calls.write((first, Snapshot::default())).is_some());
        assert!(calls.write((second, Snapshot::default())).is_none());
        let done = Completion::Waiting;
        assert_eq!(
            done.after_writes(calls.is_idle(), false),
            Completion::Waiting
        );
        assert!(calls.written().is_some());
        assert_eq!(
            done.after_writes(calls.is_idle(), true),
            Completion::Waiting
        );
        assert!(calls.written().is_none());
        assert_eq!(
            done.after_writes(calls.is_idle(), true),
            Completion::Editing
        );
        assert_eq!(
            done.after_writes(calls.is_idle(), false),
            Completion::Saving
        );
    }
}
