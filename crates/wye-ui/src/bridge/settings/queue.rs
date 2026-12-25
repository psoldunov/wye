//! The settings bridge's write queue: a save is shown at once, queued behind
//! the saves not yet answered, sent one at a time, and its outcome tells the
//! sheet that waits on it (SET-06, RUL-20).

use core::pin::Pin;

use cxx_qt::{CxxQtType as _, Threading as _};
use serde_json::Value;
use wye_api::Error;
use wye_ui_model::settings::checked;
use wye_ui_model::settings::read_back::{Saved, rebased_unread, save_read_back};
use wye_ui_model::settings::save::Change;
use wye_ui_model::settings::snapshot::Snapshot;
use wye_ui_model::settings::sync::Known;

use super::qobject;
use crate::service;

impl qobject::SettingsBackend {
    /// Show `patch` now and save it after the saves made before it (SET-06).
    /// The change is built on the configuration shown, which is the one QML
    /// built `patch` from, saves still waiting included. `ticket` is what
    /// `saveFinished` reports it as; 0 reports nothing.
    pub(super) fn save_as(mut self: Pin<&mut Self>, patch: &Value, ticket: i32) {
        let before = self.snapshot().clone();
        let next = before.with_patch(patch, before.revision);
        self.as_mut().show(next);
        if !*self.offline() {
            self.enqueue(patch, before, ticket);
        }
    }

    /// [`Self::save_as`] for a change nobody waits for.
    pub(crate) fn save(self: Pin<&mut Self>, patch: &Value) {
        self.save_as(patch, 0);
    }

    /// A number for the next save somebody waits for; never 0.
    pub(super) fn next_ticket(self: Pin<&mut Self>) -> i32 {
        let ticket = self.rust().ticket % i32::MAX + 1;
        self.rust_mut().get_mut().ticket = ticket;
        ticket
    }

    /// Queue `patch`, built from `before`, behind the saves not yet answered.
    /// `ticket` is what `saveFinished` reports it as; 0 reports nothing.
    pub(super) fn enqueue(mut self: Pin<&mut Self>, patch: &Value, before: Snapshot, ticket: i32) {
        self.as_mut().add_pending(1);
        let change = Change {
            patch: patch.clone(),
            base_revision: before.revision,
            base_config: before.config,
        };
        let due = self
            .as_mut()
            .rust_mut()
            .get_mut()
            .order
            .write((change, ticket));
        if let Some(due) = due {
            self.dispatch(due);
        }
    }

    /// Send `change`, the one save on its way, once the lists it replaces
    /// are seen to be unchanged ([`checked::checked_revision`]).
    /// [`Self::saved`] gets the answer and `ticket`.
    pub(super) fn dispatch(self: Pin<&mut Self>, (change, ticket): (Change, i32)) {
        service::request(
            self.qt_thread(),
            move |proxy| async move {
                let base_revision = checked::checked_revision(&proxy, &change).await?;
                let change = Change {
                    base_revision,
                    ..change
                };
                save_read_back(&proxy, &change).await
            },
            move |mut backend, result| backend.as_mut().saved(ticket, result),
        );
    }

    /// The `result` of the save on its way: the configuration and revision the
    /// service holds, or why it refused. A saved one sends the next, on the new
    /// revision when no list it replaces changed ([`Change::rebased`]), or, after
    /// a write whose read was given up, when it replaces none
    /// ([`rebased_unread`]); while
    /// one waits, the window keeps showing it. A refused one takes the ones
    /// built on it along ([`checked::abandoned`]). After the last, reads what
    /// moved meanwhile, or everything after a refusal (SET-06). The sheets
    /// waiting on `ticket`, or on a dropped save, then hear the outcome
    /// (RUL-20).
    pub(super) fn saved(mut self: Pin<&mut Self>, ticket: i32, result: Result<Saved, Error>) {
        self.as_mut().add_pending(-1);
        let ok = result.is_ok();
        let mut dropped = Vec::new();
        match result {
            Ok(Saved {
                config,
                revision,
                unread,
            }) => {
                let next = self.as_mut().rust_mut().get_mut().order.written();
                if let Some((change, next)) = next {
                    let change = match unread {
                        Some(written) => rebased_unread(change, written),
                        None => change.rebased(&config, revision),
                    };
                    self.as_mut().dispatch((change, next));
                } else {
                    let current = self.snapshot().clone();
                    let shown = current.with_config(&config, revision).unwrap_or(current);
                    self.as_mut().rust_mut().get_mut().known.config = revision;
                    self.as_mut().show(shown);
                }
            }
            Err(error) => {
                let rust = self.as_mut().rust_mut().get_mut();
                dropped = checked::abandoned(&mut rust.order);
                rust.known = Known::default();
                rust.failures = rust.failures.saturating_add(1);
                let count = i32::try_from(dropped.len()).unwrap_or(i32::MAX);
                self.as_mut().add_pending(-count);
                self.as_mut().fail(&error);
            }
        }
        if self.rust().order.is_idle() {
            self.as_mut().poll();
        }
        if ticket != 0 {
            self.as_mut().save_finished(ticket, ok);
        }
        for (_, ticket) in dropped {
            if ticket != 0 {
                self.as_mut().save_finished(ticket, false);
            }
        }
        self.settle_quit();
    }

    /// See the bridge declaration.
    pub fn writes_idle(&self) -> bool {
        self.rust().order.is_idle()
            && self.rust().ui_order.is_idle()
            && self.rust().shortcut_writes == 0
    }

    /// See the bridge declaration.
    pub fn failed_writes(&self) -> i32 {
        self.rust().failures
    }
}
