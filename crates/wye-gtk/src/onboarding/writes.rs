//! The choices on their way to the service (ONB-05, ONB-06): [`FirstRun`]
//! orders them and says what to do next; this module runs its calls and does
//! what each step says.
//!
//! [`FirstRun`]: wye_ui_model::onboarding::first_run::FirstRun

use adw::prelude::*;
use serde_json::Value;
use wye_api::Error;
use wye_ui_model::edits::{Call, Step, Write};
use wye_ui_model::onboarding::choices;
use wye_ui_model::onboarding::first_run::End;
use wye_ui_model::onboarding::view::View;
use wye_ui_model::service::Change;

use super::{Controller, browsers};
use crate::app::report_write_failure;
use crate::error_text::{self, ErrorText};
use crate::service;
use crate::settings::icon::ICONS;

/// The service properties whose change the dialog shows: the default
/// browser (ONB-02), the configuration and the installed browsers (ONB-03).
const WATCHED: &[&str] = &["Status", "ConfigRevision", "InventoryRevision"];

impl Controller {
    /// Store the choice `write`. A message bar left from a failed read goes.
    pub(super) fn choose(&self, write: Write) {
        let settled = {
            let first_run = self.first_run.borrow();
            first_run.is_idle() && !first_run.is_refused()
        };
        if settled {
            self.banner.set_revealed(false);
        }
        let step = self.first_run.borrow_mut().choose(write);
        self.take(step);
    }

    /// Store the choice a patch builder returned, or show why it failed.
    pub(super) fn choose_built(&self, built: Result<Value, serde_json::Error>) {
        match built {
            Ok(patch) => self.choose(Write::Config(patch)),
            Err(error) => self.show_error(&ErrorText::plain(error.to_string())),
        }
    }

    /// Move the checked browser at `from` to `to` (ONB-03).
    pub(super) fn reorder(&self, from: usize, to: usize) {
        let next = {
            let first_run = self.first_run.borrow();
            let checked: Vec<Value> = View::build(
                self.flow.get(),
                first_run.shown(),
                self.desktop.get(),
                ICONS,
            )
            .checklist
            .into_iter()
            .filter(|row| row.checked)
            .map(|row| row.target)
            .collect();
            let shown = choices::effective_shown(first_run.shown());
            browsers::moved(&shown, &checked, from, to)
        };
        self.choose(Write::Config(choices::shown_patch(&next)));
    }

    /// Run `call` on the service. Nothing is read once a quit froze the choices
    /// and they are answered: a call could start the service again (KEY-50).
    pub(super) fn run(&self, call: Option<Call>) {
        let Some(call) = call else { return };
        if self.quitting.get() && self.first_run.borrow().is_idle() {
            return;
        }
        let id = call.id;
        let me = self.me.clone();
        service::request(
            move |proxy| async move { call.run(&proxy).await },
            move |answer| {
                if let Some(controller) = me.upgrade() {
                    let step = controller.first_run.borrow_mut().answered(id, answer);
                    controller.take(step);
                    controller.close_when_done();
                }
            },
        );
    }

    /// Do what `step` says.
    pub(super) fn take(&self, step: Step) {
        if step.changed {
            self.publish();
        }
        if let Some(error) = &step.refused {
            self.choice_failed(error);
        }
        if let Some(Err(error)) = &step.read {
            tracing::warn!(%error, "first-run read failed");
            self.show_error(&error_text::describe(error));
        }
        self.set_editable(self.end() == End::Editing && !self.quitting.get());
        self.run(step.call);
    }

    /// Close the dialog once Done is saved (ONB-05).
    pub(super) fn close_when_done(&self) {
        if self.end() == End::Closed && self.dialog.root().is_some() {
            self.dialog.force_close();
        }
    }

    /// Show the `error` of a refused choice where the user can acknowledge it,
    /// also after the dialog closed (ONB-06).
    fn choice_failed(&self, error: &Error) {
        tracing::warn!(%error, "first-run request failed");
        let failure = error_text::describe(error);
        if self.quitting.get() {
            self.quit_failure.replace(failure.clone());
        }
        self.choice_error.replace(failure.clone());
        if self.end() == End::Closed {
            self.show_closed_failure(&failure);
        } else {
            self.show_error(&failure);
        }
    }

    /// Show `failure` in a separate alert when first run is already closed.
    pub(super) fn show_closed_failure(&self, failure: &ErrorText) {
        if !self.quitting.get() {
            report_write_failure(
                "A first-run change failed",
                &failure.sentence(),
                "OK",
                || {},
            );
        }
    }

    /// Follow the service while the dialog is open: the default browser can
    /// change meanwhile (ONB-02). No polling.
    pub(super) fn follow_service(&self) {
        if self.subscription.borrow().is_some() {
            return;
        }
        let me = self.me.clone();
        let subscription = service::watch(WATCHED, move |change| {
            let Some(controller) = me.upgrade() else {
                return;
            };
            let read = match change {
                Change::Moved => controller.first_run.borrow_mut().poll(),
                Change::Restarted => controller.first_run.borrow_mut().refresh(),
            };
            controller.run(read);
        });
        self.subscription.replace(Some(subscription));
    }
}
