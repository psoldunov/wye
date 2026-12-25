//! `OnboardingBackend`: the Rust side of the first-run window
//! (18-onboarding.md, ONB-01 to ONB-06). It keeps the step the user is on
//! and what the service said, hands QML one JSON view of both, and turns
//! each choice into a service call; the logic is in
//! `wye_ui_model::onboarding`.
//!
//! Used from `qml/onboarding/`.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[qproperty(QString, view_json, cxx_name = "viewJson")]
        #[qproperty(QString, error)]
        #[qproperty(QString, error_kind, cxx_name = "errorKind")]
        #[qproperty(bool, loaded)]
        #[qproperty(bool, offline)]
        #[qproperty(i32, step)]
        #[qproperty(bool, finishing)]
        #[qproperty(bool, refused)]
        #[qproperty(i32, refusals)]
        #[qproperty(QString, shell_state, cxx_name = "shellState")]
        type OnboardingBackend = super::OnboardingBackendRust;

        /// Start over at the welcome step and read the service (ONB-01).
        #[qinvokable]
        fn restart(self: Pin<&mut Self>);

        /// The button after the current step (ONB-01 to ONB-05).
        #[qinvokable]
        fn next(self: Pin<&mut Self>);

        /// The Back button (ONB-06).
        #[qinvokable]
        fn back(self: Pin<&mut Self>);

        /// Move to step `index`, as a progress dot or the page row did.
        #[qinvokable]
        fn go(self: Pin<&mut Self>, index: i32);

        /// **Make Default** (ONB-02).
        #[qinvokable]
        #[cxx_name = "makeDefault"]
        fn make_default(self: Pin<&mut Self>);

        /// **Skip** on the default-browser step (ONB-02).
        #[qinvokable]
        #[cxx_name = "skipDefault"]
        fn skip_default(self: Pin<&mut Self>);

        /// The primary browser popup's choice, a target as JSON (ONB-03).
        #[qinvokable]
        #[cxx_name = "setPrimary"]
        fn set_primary(self: Pin<&mut Self>, target_json: &QString);

        /// A checkbox of the browsers list (ONB-03); `target_json` is the
        /// row's key.
        #[qinvokable]
        #[cxx_name = "toggleBrowser"]
        fn toggle_browser(self: Pin<&mut Self>, target_json: &QString, checked: bool);

        /// The **Launch at login** switch (ONB-04).
        #[qinvokable]
        #[cxx_name = "setLaunchAtLogin"]
        fn set_launch_at_login(self: Pin<&mut Self>, on: bool);

        /// **Enable** Wye's GNOME Shell extension (ONB-04).
        #[qinvokable]
        #[cxx_name = "enableShell"]
        fn enable_shell(self: Pin<&mut Self>);

        /// **Done**: once the choices on their way are saved,
        /// `onboardingDone` becomes true and `finished` closes the window
        /// (ONB-05). A refused choice keeps the walk-through open.
        #[qinvokable]
        fn finish(self: Pin<&mut Self>);

        /// The window was closed early, which counts as done (ONB-06). Does
        /// nothing after Done.
        #[qinvokable]
        #[cxx_name = "closeEarly"]
        fn close_early(self: Pin<&mut Self>);

        /// Whether every write is answered: quitting waits for it (SET-06).
        #[qinvokable]
        #[cxx_name = "writesIdle"]
        fn writes_idle(self: &Self) -> bool;

        /// Open a link through Wye's own pipeline (BLK-17, ONB-05).
        #[qinvokable]
        #[cxx_name = "openLink"]
        fn open_link(self: Pin<&mut Self>, url: &QString);

        /// Forget the last error.
        #[qinvokable]
        #[cxx_name = "clearError"]
        fn clear_error(self: Pin<&mut Self>);

        /// Show what a fixture says instead of asking the service, as the
        /// desktop `desktop` names (empty: this session's). False when the
        /// fixture is not valid.
        #[qinvokable]
        #[cxx_name = "loadFixture"]
        fn load_fixture(self: Pin<&mut Self>, fixture_json: &QString, desktop: &QString) -> bool;

        /// Done was saved: the window can close (ONB-05).
        #[qsignal]
        fn finished(self: Pin<&mut Self>);

        /// A write was refused after the window closed, so its message bar
        /// cannot show it (ONB-06); `kind` and `detail` word it.
        #[qsignal]
        #[cxx_name = "closedFailure"]
        fn closed_failure(self: Pin<&mut Self>, kind: QString, detail: QString);
    }

    impl cxx_qt::Threading for OnboardingBackend {}
}

use core::pin::Pin;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use serde_json::Value;
use wye_api::Error;
use wye_ui_model::edits::{Call, Step, Write};
use wye_ui_model::onboarding::choices;
use wye_ui_model::onboarding::desktop::Desktop;
use wye_ui_model::onboarding::first_run::{End, FirstRun};
use wye_ui_model::onboarding::flow::{Effect, Flow};
use wye_ui_model::onboarding::shell::{self, ShellState};
use wye_ui_model::onboarding::view::View;
use wye_ui_model::service::Change;
use wye_ui_model::settings::fixture::Fixture;

use crate::about::link;
use crate::error_text::{self, ErrorText};
use crate::service;
use crate::settings::icon::ICONS;

/// The properties' values and the window's state.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one field per boolean Q_PROPERTY QML binds to, and whether the service is followed"
)]
pub struct OnboardingBackendRust {
    view_json: QString,
    error: QString,
    error_kind: QString,
    loaded: bool,
    offline: bool,
    step: i32,
    finishing: bool,
    refused: bool,
    /// How many choices were refused since the window opened.
    refusals: i32,
    /// [`ShellState::name`]; empty before GNOME Shell was asked.
    shell_state: QString,
    flow: Flow,
    desktop: Desktop,
    /// The service's change signals are followed (`service::watch`).
    watching: bool,
    /// What the steps show, the choices on their way and how it ends.
    first_run: FirstRun,
}

impl Default for OnboardingBackendRust {
    /// The state before the window is first shown: the welcome step of this
    /// session's desktop, nothing read yet.
    fn default() -> Self {
        Self {
            view_json: QString::default(),
            error: QString::default(),
            error_kind: QString::default(),
            loaded: false,
            offline: false,
            step: 0,
            finishing: false,
            refused: false,
            refusals: 0,
            shell_state: QString::default(),
            flow: Flow::new(),
            desktop: Desktop::detect(),
            watching: false,
            first_run: FirstRun::default(),
        }
    }
}

/// The service properties whose change the window shows (ONB-02, ONB-03).
const WATCHED: &[&str] = &["Status", "ConfigRevision", "InventoryRevision"];

fn q(text: &str) -> QString {
    QString::from(text)
}

impl qobject::OnboardingBackend {
    /// Show `text` in the message bar; empty clears it.
    fn show_error(mut self: Pin<&mut Self>, text: &ErrorText) {
        self.as_mut().set_error_kind(QString::from(text.kind));
        self.set_error(QString::from(text.detail.as_str()));
    }

    /// Publish the step and the data it shows.
    fn publish(mut self: Pin<&mut Self>) {
        let rust = self.rust();
        let view = View::build(rust.flow, rust.first_run.shown(), rust.desktop, ICONS);
        let index = i32::try_from(view.step_index).unwrap_or_default();
        let text = serde_json::to_string(&view).unwrap_or_else(|_| "{}".to_owned());
        self.as_mut().set_view_json(q(&text));
        self.as_mut().set_step(index);
        self.set_loaded(true);
    }

    /// Show why a request failed with `error`: in the message bar, or, once
    /// the window is closed, through `closedFailure` (ONB-06).
    fn fail(mut self: Pin<&mut Self>, error: &Error) {
        tracing::warn!(%error, "first-run request failed");
        let text = error_text::describe(error);
        self.as_mut().show_error(&text);
        if self.rust().first_run.end() == End::Closed {
            self.closed_failure(q(text.kind), q(&text.detail));
        }
    }

    /// Show why a choice or step was refused with `error`, and count it for a
    /// quit (`refusals`).
    fn refuse(mut self: Pin<&mut Self>, error: &Error) {
        let refusals = self.refusals().saturating_add(1);
        self.as_mut().set_refusals(refusals);
        self.fail(error);
    }

    /// Bring `finishing` and `refused` in line with the walk-through.
    fn sync_end(mut self: Pin<&mut Self>) {
        let first_run = &self.rust().first_run;
        let finishing = matches!(first_run.end(), End::Waiting | End::Saving);
        let refused = first_run.is_refused();
        self.as_mut().set_finishing(finishing);
        self.set_refused(refused);
    }

    /// Run `call` on the service.
    fn run(self: Pin<&mut Self>, call: Option<Call>) {
        let Some(call) = call else { return };
        let id = call.id;
        service::request(
            self.qt_thread(),
            move |proxy| async move { call.run(&proxy).await },
            move |mut backend, answer| {
                let first_run = &mut backend.as_mut().rust_mut().get_mut().first_run;
                let step = first_run.answered(id, answer);
                backend.as_mut().take(step);
                backend.close_when_done();
            },
        );
    }

    /// Do what `step` says. A failed read does not cover the reason of a
    /// refusal the user has not seen.
    fn take(mut self: Pin<&mut Self>, step: Step) {
        self.as_mut().sync_end();
        if step.changed {
            self.as_mut().publish();
        }
        if let Some(error) = &step.refused {
            self.as_mut().refuse(error);
        }
        match &step.read {
            Some(Err(error)) if self.rust().first_run.is_refused() => {
                tracing::warn!(%error, "first-run read failed");
            }
            Some(Err(error)) => self.as_mut().fail(error),
            Some(Ok(())) | None => {}
        }
        self.run(step.call);
    }

    /// Let the window close once Done is saved (ONB-05).
    fn close_when_done(self: Pin<&mut Self>) {
        if self.rust().first_run.end() == End::Closed {
            self.finished();
        }
    }

    /// Store the choice `write` (SET-06). One made while none is on its way
    /// clears the message bar, unless a refusal is still to be seen.
    fn choose(mut self: Pin<&mut Self>, write: Write) {
        let first_run = &mut self.as_mut().rust_mut().get_mut().first_run;
        let settled = first_run.is_idle() && !first_run.is_refused();
        let step = first_run.choose(write);
        if settled {
            self.as_mut().show_error(&ErrorText::default());
        }
        self.take(step);
    }

    /// What arriving at a step asks for.
    fn arrive(mut self: Pin<&mut Self>, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::SeedShownBrowsers => {
                let step = self.as_mut().rust_mut().get_mut().first_run.seed();
                self.take(step);
            }
            Effect::Finish => self.finish(),
        }
    }

    fn move_to(mut self: Pin<&mut Self>, flow: Flow, effect: Effect) {
        self.as_mut().rust_mut().get_mut().flow = flow;
        self.as_mut().publish();
        self.arrive(effect);
    }

    /// See the bridge declaration.
    pub fn restart(mut self: Pin<&mut Self>) {
        let rust = self.as_mut().rust_mut().get_mut();
        rust.flow = Flow::new();
        let read = rust.first_run.restart();
        self.as_mut().show_error(&ErrorText::default());
        self.as_mut().sync_end();
        self.as_mut().publish();
        self.as_mut().watch_service();
        self.as_mut().query_shell();
        self.run(read);
    }

    /// Ask GNOME Shell about Wye's extension, on GNOME only (ONB-04).
    fn query_shell(self: Pin<&mut Self>) {
        if !*self.offline() && self.rust().desktop == Desktop::Gnome {
            self.shell_call(false);
        }
    }

    /// See the bridge declaration.
    pub fn enable_shell(mut self: Pin<&mut Self>) {
        if *self.offline() {
            self.set_shell_state(q(ShellState::Enabled.name()));
            return;
        }
        let first_run = &mut self.as_mut().rust_mut().get_mut().first_run;
        if first_run.shell_started() {
            self.shell_call(true);
        }
    }

    /// Read the extension's state from GNOME Shell, enabling it first when
    /// `enable`. A refused **Enable** is shown in the message bar; a Shell
    /// that does not describe the extension leaves the step without its row
    /// (ONB-04).
    fn shell_call(self: Pin<&mut Self>, enable: bool) {
        service::request(
            self.qt_thread(),
            move |proxy| async move {
                let connection = proxy.inner().connection().clone();
                if enable {
                    shell::enable(connection).await
                } else {
                    shell::query(connection).await
                }
            },
            move |mut backend, result| {
                let enabled = result.is_ok();
                match result {
                    Ok(state) => backend.as_mut().set_shell_state(q(state.name())),
                    Err(error) if enable => backend.as_mut().refuse(&error),
                    Err(error) => {
                        tracing::info!(%error, "GNOME Shell did not describe Wye's extension");
                        backend
                            .as_mut()
                            .set_shell_state(q(ShellState::Unknown.name()));
                    }
                }
                if enable {
                    let first_run = &mut backend.as_mut().rust_mut().get_mut().first_run;
                    let step = first_run.shell_answered(enabled);
                    backend.take(step);
                }
            },
        );
    }

    /// Follow what the window shows, once: the default browser can change
    /// while it is open (ONB-02), and so can the configuration and the
    /// installed browsers (ONB-03). No polling; nothing is read once the
    /// walk-through is over.
    fn watch_service(mut self: Pin<&mut Self>) {
        if *self.offline() || self.rust().watching {
            return;
        }
        self.as_mut().rust_mut().get_mut().watching = true;
        service::watch(self.qt_thread(), WATCHED, |mut backend, change| {
            let first_run = &mut backend.as_mut().rust_mut().get_mut().first_run;
            let read = match change {
                Change::Moved => first_run.poll(),
                Change::Restarted => first_run.refresh(),
            };
            backend.run(read);
        });
    }

    /// See the bridge declaration.
    pub fn next(self: Pin<&mut Self>) {
        let (flow, effect) = self.rust().flow.next();
        self.move_to(flow, effect);
    }

    /// See the bridge declaration.
    pub fn back(self: Pin<&mut Self>) {
        let flow = self.rust().flow.back();
        self.move_to(flow, Effect::None);
    }

    /// See the bridge declaration.
    pub fn go(self: Pin<&mut Self>, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let (flow, effect) = self.rust().flow.at(index);
        self.move_to(flow, effect);
    }

    /// See the bridge declaration.
    pub fn make_default(self: Pin<&mut Self>) {
        self.choose(Write::MakeDefault);
    }

    /// See the bridge declaration.
    pub fn skip_default(mut self: Pin<&mut Self>) {
        // Only a default that is someone else's needs keeping.
        let status = &self.rust().first_run.shown().status;
        if !status.default_browser.is_default {
            self.as_mut().choose(Write::KeepDefault);
        }
        self.next();
    }

    /// See the bridge declaration.
    pub fn set_primary(mut self: Pin<&mut Self>, target_json: &QString) {
        let patch = serde_json::from_str::<Value>(&target_json.to_string())
            .and_then(|target| choices::primary_patch(&target));
        match patch {
            Ok(patch) => self.choose(Write::Config(patch)),
            Err(error) => self
                .as_mut()
                .show_error(&ErrorText::plain(error.to_string())),
        }
    }

    /// See the bridge declaration.
    pub fn toggle_browser(mut self: Pin<&mut Self>, target_json: &QString, checked: bool) {
        let target = match serde_json::from_str::<Value>(&target_json.to_string()) {
            Ok(target) => target,
            Err(error) => {
                self.as_mut()
                    .show_error(&ErrorText::plain(error.to_string()));
                return;
            }
        };
        let shown = choices::effective_shown(self.rust().first_run.shown());
        let next = choices::toggled(&shown, &target, checked);
        self.choose(Write::Config(choices::shown_patch(&next)));
    }

    /// See the bridge declaration.
    pub fn set_launch_at_login(self: Pin<&mut Self>, on: bool) {
        // GEN-01: the Nix configuration owns login start; the key would
        // change nothing, so it is never written.
        if self.rust().first_run.shown().status.login_managed {
            return;
        }
        self.choose(Write::Config(choices::launch_patch(on)));
    }
}

impl qobject::OnboardingBackend {
    /// See the bridge declaration.
    pub fn finish(mut self: Pin<&mut Self>) {
        let step = self.as_mut().rust_mut().get_mut().first_run.done();
        self.as_mut().take(step);
        self.close_when_done();
    }

    /// See the bridge declaration.
    pub fn close_early(mut self: Pin<&mut Self>) {
        let first_run = &mut self.as_mut().rust_mut().get_mut().first_run;
        let unseen = first_run.end() != End::Closed && first_run.is_refused();
        let step = first_run.close();
        if unseen {
            let kind = self.error_kind().clone();
            let detail = self.error().clone();
            self.as_mut().closed_failure(kind, detail);
        }
        self.take(step);
    }

    /// See the bridge declaration.
    pub fn writes_idle(&self) -> bool {
        self.rust().first_run.is_idle()
    }

    /// See the bridge declaration.
    pub fn open_link(self: Pin<&mut Self>, url: &QString) {
        if *self.offline() {
            return;
        }
        link::open(self.qt_thread(), url.to_string(), Self::fail);
    }

    /// See the bridge declaration.
    pub fn clear_error(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().get_mut().first_run.acknowledge();
        self.as_mut().sync_end();
        self.show_error(&ErrorText::default());
    }

    /// See the bridge declaration.
    pub fn load_fixture(
        mut self: Pin<&mut Self>,
        fixture_json: &QString,
        desktop: &QString,
    ) -> bool {
        let fixture = match Fixture::parse(&fixture_json.to_string()) {
            Ok(fixture) => fixture,
            Err(error) => {
                tracing::warn!(%error, "cannot read the first-run fixture");
                return false;
            }
        };
        let desktop = desktop.to_string();
        self.as_mut().set_offline(true);
        self.as_mut().show_error(&ErrorText::default());
        if !desktop.is_empty() {
            self.as_mut().rust_mut().get_mut().desktop = Desktop::of(&desktop);
        }
        let first_run = &mut self.as_mut().rust_mut().get_mut().first_run;
        first_run.load_fixture(&fixture);
        self.publish();
        true
    }
}
