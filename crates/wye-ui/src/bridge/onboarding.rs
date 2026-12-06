//! `OnboardingBackend`: the Rust side of the first-run window
//! (18-onboarding.md, ONB-01 to ONB-06). It keeps the step the user is on
//! and what the service said, hands QML one JSON view of both, and turns
//! each choice into a service call; the logic is in `crate::onboarding`.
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
        #[qproperty(i32, pending)]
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

use crate::about::link;
use crate::error_text::{self, ErrorText};
use crate::onboarding::choices::{self, Seed};
use crate::onboarding::desktop::Desktop;
use crate::onboarding::flow::{Effect, Flow};
use crate::onboarding::shell::{self, ShellState};
use crate::onboarding::sync::{self, Action};
use crate::onboarding::view::View;
use crate::onboarding::walk::Walk;
use crate::service;
use crate::settings::checked::checked_revision;
use crate::settings::fixture::Fixture;
use crate::settings::save::{Change, ConfigApi};
use crate::settings::snapshot::Snapshot;

/// The properties' values and the window's state.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one field per boolean Q_PROPERTY QML binds to, whether GNOME Shell is being changed and whether the service is followed"
)]
pub struct OnboardingBackendRust {
    view_json: QString,
    error: QString,
    error_kind: QString,
    loaded: bool,
    offline: bool,
    step: i32,
    pending: i32,
    finishing: bool,
    refused: bool,
    /// How many choices were refused since the window opened.
    refusals: i32,
    /// [`ShellState::name`]; empty before GNOME Shell was asked.
    shell_state: QString,
    flow: Flow,
    snapshot: Snapshot,
    desktop: Desktop,
    /// **Enable** is on its way to GNOME Shell (ONB-04).
    enabling: bool,
    /// The service's change signals are followed (`service::watch`).
    watching: bool,
    /// The choices still to be answered, each with the state it was made
    /// on, which read answers still count and how the walk-through ends.
    walk: Walk<(Action, Snapshot)>,
    /// The browsers seed, while one is owed (ONB-03).
    seed: Seed,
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
            pending: 0,
            finishing: false,
            refused: false,
            refusals: 0,
            shell_state: QString::default(),
            flow: Flow::new(),
            snapshot: Snapshot::default(),
            desktop: Desktop::detect(),
            enabling: false,
            watching: false,
            walk: Walk::default(),
            seed: Seed::default(),
        }
    }
}

/// The service properties whose change the window shows (ONB-02, ONB-03).
const WATCHED: &[&str] = &["Status", "ConfigRevision", "InventoryRevision"];

fn q(text: &str) -> QString {
    QString::from(text)
}

/// `before`, the state `action` was made on, with the revision to write on:
/// a patch that replaces a list goes out only while that list is unchanged
/// (SET-06, [`checked_revision`]).
///
/// # Errors
///
/// `Conflict` when the list changed, or what reading it returns.
async fn checked<A: ConfigApi>(
    api: &A,
    action: &Action,
    before: Snapshot,
) -> Result<Snapshot, Error> {
    let Action::Patch(patch) = action else {
        return Ok(before);
    };
    let change = Change {
        patch: patch.clone(),
        base_revision: before.revision,
        base_config: before.config.clone(),
    };
    let revision = checked_revision(api, &change).await?;
    Ok(Snapshot { revision, ..before })
}

impl qobject::OnboardingBackend {
    /// Show `text` in the message bar; empty clears it.
    fn show_error(mut self: Pin<&mut Self>, text: &ErrorText) {
        self.as_mut().set_error_kind(QString::from(text.kind));
        self.set_error(QString::from(text.detail.as_str()));
    }

    /// Publish the step and the data for `snapshot`.
    fn show(mut self: Pin<&mut Self>, snapshot: Snapshot) {
        self.as_mut().rust_mut().get_mut().snapshot = snapshot;
        self.publish();
    }

    fn publish(mut self: Pin<&mut Self>) {
        let rust = self.rust();
        let view = View::build(rust.flow, &rust.snapshot, rust.desktop);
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
        if self.rust().walk.is_closed() {
            self.closed_failure(q(text.kind), q(&text.detail));
        }
    }

    /// Show why a choice was refused with `error`, and hold Done until the
    /// user has seen it (ONB-03, ONB-05).
    fn refuse(mut self: Pin<&mut Self>, error: &Error) {
        self.as_mut().rust_mut().get_mut().walk.refuse();
        self.as_mut().count_refusal();
        self.as_mut().sync_end();
        self.fail(error);
    }

    /// One more choice or step was refused: what `refusals` tells Quit about.
    fn count_refusal(self: Pin<&mut Self>) {
        let refusals = self.refusals().saturating_add(1);
        self.set_refusals(refusals);
    }

    /// Bring `finishing` and `refused` in line with the walk-through.
    fn sync_end(mut self: Pin<&mut Self>) {
        let finishing = self.rust().walk.is_finishing();
        let refused = self.rust().walk.is_refused();
        self.as_mut().set_finishing(finishing);
        self.set_refused(refused);
    }

    /// Write Finish once Done has nothing left to wait for: the choices, the
    /// Shell, and the read that brings the browsers to seed (ONB-03, ONB-05).
    fn advance(mut self: Pin<&mut Self>) {
        let rust = self.as_mut().rust_mut().get_mut();
        let busy = rust.enabling || rust.seed.holds_done(rust.walk.is_reading());
        let due = rust.walk.finish_due(busy);
        self.as_mut().sync_end();
        if due {
            self.apply(Action::Finish);
        }
    }

    fn add_pending(mut self: Pin<&mut Self>, delta: i32) {
        let next = (*self.pending() + delta).max(0);
        self.as_mut().set_pending(next);
    }

    /// Read everything from the service. `settles` says whether a good
    /// answer clears the message bar: the read after a refused choice must
    /// leave the reason on screen (ONB-03).
    fn reload(mut self: Pin<&mut Self>, settles: bool) {
        if *self.offline() {
            return;
        }
        self.as_mut().add_pending(1);
        let ticket = self.as_mut().rust_mut().get_mut().walk.read();
        service::request(
            self.qt_thread(),
            |proxy| async move { sync::load(&proxy).await },
            move |mut backend, result| {
                backend.as_mut().add_pending(-1);
                backend.as_mut().rust_mut().get_mut().walk.read_returned();
                backend.as_mut().received(ticket, result, settles);
                backend.advance();
            },
        );
    }

    /// The `result` of the read with `ticket`, `settles` as given to
    /// [`Self::reload`]. Dropped when a newer read or a choice has overtaken
    /// it, or while a choice is on its way: it would undo the choice shown. A
    /// failed read is shown, unless a refused choice is still to be seen, and
    /// not repeated, or a service that cannot answer would be asked forever:
    /// the next change it announces, or reopening the window, reads again.
    fn received(
        mut self: Pin<&mut Self>,
        ticket: u64,
        result: Result<Snapshot, Error>,
        settles: bool,
    ) {
        if *self.offline() || !self.rust().walk.takes(ticket) {
            return;
        }
        let refused = self.rust().walk.is_refused();
        match result {
            Ok(snapshot) => {
                if settles && !refused {
                    self.as_mut().show_error(&ErrorText::default());
                }
                self.as_mut().show(snapshot);
                if self.rust().walk.accepts_seed() {
                    self.seed();
                }
            }
            Err(error) if refused => {
                tracing::warn!(%error, "first-run read failed");
            }
            Err(error) => self.fail(&error),
        }
    }

    /// Carry out `action` after the choices made before it, showing its
    /// effect at once (SET-06). A status the service has not confirmed is only
    /// shown when there is no service to ask. A choice made while none is on
    /// its way clears the message bar, unless a refusal is still to be seen.
    /// Once Done was pressed or the window closed, only Finish goes through.
    fn apply(self: Pin<&mut Self>, action: Action) {
        self.send(action, false);
    }

    /// [`Self::apply`], for the browsers seed when `owed`: it may go out while
    /// Done waits for it, which a choice of the user may not.
    fn send(mut self: Pin<&mut Self>, action: Action, owed: bool) {
        let finishing = matches!(action, Action::Finish);
        let open = if owed {
            self.rust().walk.accepts_seed()
        } else {
            self.rust().walk.accepts_choices()
        };
        if !finishing && !open {
            return;
        }
        let offline = *self.offline();
        let before = self.rust().snapshot.clone();
        if offline || matches!(action, Action::Patch(_)) {
            self.as_mut().show(sync::preview(&before, &action));
        }
        if offline {
            if finishing {
                self.finish_offline();
            }
            return;
        }
        if self.rust().walk.is_idle() && !self.rust().walk.is_refused() {
            self.as_mut().show_error(&ErrorText::default());
        }
        self.as_mut().add_pending(1);
        let due = self
            .as_mut()
            .rust_mut()
            .get_mut()
            .walk
            .write((action, before));
        if let Some(choice) = due {
            self.dispatch(choice);
        }
    }

    /// Send `choice`, the one on its way: an action and the state it was made
    /// on. [`Self::written`] gets the answer.
    fn dispatch(self: Pin<&mut Self>, (action, before): (Action, Snapshot)) {
        let finishing = matches!(action, Action::Finish);
        service::request(
            self.qt_thread(),
            move |proxy| async move {
                let before = checked(&proxy, &action, before).await?;
                sync::run(&proxy, action, &before).await
            },
            move |backend, result| backend.written(finishing, result),
        );
    }

    /// The `result` of the choice on its way, `finishing` when it was Finish:
    /// the state the service holds, or why it refused. Sends the next choice.
    /// After the last one, shows its answer and reads everything again, which
    /// also undoes a refused choice on screen (ONB-03); nothing is read once
    /// the walk-through ended (ONB-06).
    fn written(mut self: Pin<&mut Self>, finishing: bool, result: Result<Snapshot, Error>) {
        self.as_mut().add_pending(-1);
        let answered = self
            .as_mut()
            .rust_mut()
            .get_mut()
            .walk
            .answered(finishing, result.is_err());
        if *self.offline() {
            return;
        }
        self.as_mut().sync_end();
        match result {
            Ok(snapshot) if answered.next.is_none() => self.as_mut().show(snapshot),
            Ok(_) => {}
            Err(error) => {
                self.as_mut().count_refusal();
                self.as_mut().fail(&error);
            }
        }
        match answered.next {
            Some(choice) => self.as_mut().dispatch(choice),
            None if !self.rust().walk.is_closed() => self.as_mut().reload(false),
            None => {}
        }
        if answered.close {
            self.finished();
        } else {
            self.advance();
        }
    }

    /// Finish without a service, as a fixture's window does.
    fn finish_offline(mut self: Pin<&mut Self>) {
        let answered = self
            .as_mut()
            .rust_mut()
            .get_mut()
            .walk
            .answered(true, false);
        self.as_mut().sync_end();
        if answered.close {
            self.finished();
        }
    }

    fn patch(self: Pin<&mut Self>, patch: Value) {
        self.apply(Action::Patch(patch));
    }

    /// What arriving at a step asks for.
    fn arrive(mut self: Pin<&mut Self>, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::SeedShownBrowsers => {
                self.as_mut().rust_mut().get_mut().seed.arm();
                self.seed();
            }
            Effect::Finish => self.finish(),
        }
    }

    /// Send the browsers seed when one is owed and the snapshot has browsers
    /// to store (ONB-03, [`Seed`]).
    fn seed(mut self: Pin<&mut Self>) {
        let rust = self.as_mut().rust_mut().get_mut();
        let foreign = choices::foreign_app_ids(&rust.snapshot.services.services);
        let patch = rust
            .seed
            .take(&rust.snapshot.config, &rust.snapshot.targets, &foreign);
        if let Some(patch) = patch {
            self.send(Action::Patch(patch), true);
        }
    }

    fn move_to(mut self: Pin<&mut Self>, flow: Flow, effect: Effect) {
        self.as_mut().rust_mut().get_mut().flow = flow;
        self.as_mut().publish();
        self.arrive(effect);
    }

    /// See the bridge declaration.
    pub fn restart(mut self: Pin<&mut Self>) {
        {
            let rust = self.as_mut().rust_mut().get_mut();
            rust.flow = Flow::new();
            rust.walk.restart();
            rust.seed = Seed::default();
        }
        self.as_mut().sync_end();
        self.as_mut().publish();
        self.as_mut().watch_service();
        self.as_mut().query_shell();
        self.reload(true);
    }

    /// Ask GNOME Shell about Wye's extension, on GNOME only (ONB-04).
    fn query_shell(self: Pin<&mut Self>) {
        if !*self.offline() && self.rust().desktop == Desktop::Gnome {
            self.shell_call(false);
        }
    }

    /// See the bridge declaration.
    pub fn enable_shell(mut self: Pin<&mut Self>) {
        if !self.rust().walk.accepts_choices() || self.rust().enabling {
            return;
        }
        if *self.offline() {
            self.set_shell_state(q(ShellState::Enabled.name()));
            return;
        }
        self.as_mut().rust_mut().get_mut().enabling = true;
        self.shell_call(true);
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
                if enable {
                    backend.as_mut().rust_mut().get_mut().enabling = false;
                }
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
                    backend.advance();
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
        service::watch(self.qt_thread(), WATCHED, |backend, _change| {
            if !backend.rust().walk.is_closed() {
                backend.reload(false);
            }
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
        self.apply(Action::MakeDefault);
    }

    /// See the bridge declaration.
    pub fn skip_default(mut self: Pin<&mut Self>) {
        // Only a default that is someone else's needs keeping.
        if !self.rust().snapshot.status.default_browser.is_default {
            self.as_mut().apply(Action::KeepCurrentDefault);
        }
        self.next();
    }

    /// See the bridge declaration.
    pub fn set_primary(mut self: Pin<&mut Self>, target_json: &QString) {
        let patch = serde_json::from_str::<Value>(&target_json.to_string())
            .and_then(|target| choices::primary_patch(&target));
        match patch {
            Ok(patch) => self.patch(patch),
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
        let snapshot = self.rust().snapshot.clone();
        let foreign = choices::foreign_app_ids(&snapshot.services.services);
        let shown = choices::effective_shown(&snapshot.config, &snapshot.targets, &foreign);
        let next = choices::toggled(&shown, &target, checked);
        self.patch(choices::shown_patch(&next));
    }

    /// See the bridge declaration.
    pub fn set_launch_at_login(self: Pin<&mut Self>, on: bool) {
        // GEN-01: the Nix configuration owns login start; the key would
        // change nothing, so it is never written.
        if self.rust().snapshot.status.login_managed {
            return;
        }
        self.patch(choices::launch_patch(on));
    }

}

impl qobject::OnboardingBackend {
    /// See the bridge declaration.
    pub fn finish(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().get_mut().walk.done();
        self.advance();
    }

    /// See the bridge declaration.
    pub fn close_early(mut self: Pin<&mut Self>) {
        if self.rust().walk.is_closed() {
            return;
        }
        let unseen = self.rust().walk.is_refused();
        let owed = self.as_mut().rust_mut().get_mut().walk.close();
        self.as_mut().sync_end();
        if unseen {
            let kind = self.error_kind().clone();
            let detail = self.error().clone();
            self.as_mut().closed_failure(kind, detail);
        }
        if owed {
            self.apply(Action::Finish);
        }
    }

    /// See the bridge declaration.
    pub fn writes_idle(&self) -> bool {
        self.rust().walk.is_idle() && !self.rust().enabling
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
        self.as_mut().rust_mut().get_mut().walk.acknowledge();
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
        let next = fixture.apply(&self.rust().snapshot);
        self.show(next);
        true
    }
}
