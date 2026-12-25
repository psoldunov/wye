//! First run (18-onboarding.md, ONB-01 to ONB-06): a small dialog that
//! walks through what Wye needs before it is useful: welcome, make Wye the
//! default browser, choose browsers, launch at login and GNOME Shell
//! integration, and the optional browser extension. It opens on first start
//! and later from the tray's **Set Up Wye…**, at the welcome step each time.
//!
//! ONB-06 on GNOME: an `AdwNavigationView` in an `AdwDialog`. The tray opens
//! it with no window to belong to, so it is presented without a parent, as
//! About is, and libadwaita gives it a window of its own. **Back** is on
//! every step after the first (Alt+Left and Escape go back too, the
//! navigation view's own keys), progress dots are at the bottom, and closing
//! the dialog early counts as done. Every choice is stored as it is made.
//!
//! What each step shows and saves is `wye_ui_model::onboarding`.
//!
//! Here: [`pages`], [`browsers`], [`integration`] (the steps), [`footer`].
//! The choices and Done go through [`FirstRun`]; the controller runs its calls
//! and does what each step says.
//!
//! The self-test's argument is a JSON object: `fixture` (what the service
//! would return, `settings::fixture::Fixture`), `scheme`, `step`, `desktop`
//! (`kde`, `gnome`, `other`) and `shell` (`missing`, `disabled`, `enabled`).
//!
//! KDE counterpart: crates/wye-ui/qml/onboarding/, crates/wye-ui/src/bridge/onboarding.rs.

mod browsers;
#[cfg(test)]
pub(crate) use browsers::gtk_checks as browsers_checks;
mod footer;
mod integration;
mod pages;
#[cfg(test)]
pub(crate) use pages::gtk_checks as pages_checks;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use serde::Deserialize;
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

use crate::app::{Presenter, drain_writes, report_write_failure};
use crate::error_text::{self, ErrorText};
use crate::service::{self, Subscription};
use crate::settings::icon::ICONS;
use footer::Footer;
use pages::{Context, Intent, Steps};

/// The service properties whose change the dialog shows: the default
/// browser (ONB-02), the configuration and the installed browsers (ONB-03).
const WATCHED: &[&str] = &["Status", "ConfigRevision", "InventoryRevision"];

/// ONB-06: the dialog's size; the browsers step's list scrolls inside.
const SIZE: (i32, i32) = (560, 600);

/// How long GNOME Shell may take to enable Wye's extension, which Done waits
/// for.
const SHELL_LIMIT: Duration = Duration::from_secs(5);

/// What a `ShowWindow("first-run", …)` argument may hold (the self-test's).
#[derive(Debug, Default, Deserialize)]
struct Request {
    fixture: Option<Value>,
    step: Option<usize>,
    desktop: Option<String>,
    shell: Option<String>,
}

impl Request {
    /// Whether the call carries nothing but "show first run": no self-test
    /// data, step, desktop or shell state.
    fn is_plain(&self) -> bool {
        self.fixture.is_none()
            && self.step.is_none()
            && self.desktop.is_none()
            && self.shell.is_none()
    }

    /// ONB-01, SET-04: whether showing a dialog that is `open` and not
    /// `finished` only raises it, keeping the walk-through where it is.
    fn only_raises(&self, open: bool, finished: bool) -> bool {
        open && !finished && self.is_plain()
    }

    /// Read a `ShowWindow("first-run", argument)`: a JSON object is a
    /// self-test case, anything else is a plain opening.
    fn parse(argument: &str) -> Self {
        if !argument.trim_start().starts_with('{') {
            return Self::default();
        }
        serde_json::from_str(argument)
            .inspect_err(|error| tracing::warn!(%error, "first run: the argument is not a request"))
            .unwrap_or_default()
    }
}

/// The first-run surface.
#[derive(Debug, Default)]
pub struct Onboarding {
    controller: OnceCell<Rc<Controller>>,
}

impl Onboarding {
    /// The surface; the dialog is built when first shown.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Presenter for Onboarding {
    /// Show first run for `argument`; the window name `_key` is implicit.
    fn present(&self, _key: &str, argument: &str) {
        self.controller
            .get_or_init(Controller::new)
            .show(&Request::parse(argument));
    }

    /// Freeze first-run edits and closure before the quit drains begin.
    fn freeze_edits_for_quit(&self) {
        if let Some(controller) = self.controller.get() {
            controller.quitting.set(true);
            controller.set_editable(false);
            controller.subscription.take();
        }
    }

    /// Call `quit` after the accepted first-run writes settle.
    fn before_quit(&self, quit: Box<dyn FnOnce()>) {
        let Some(controller) = self.controller.get().cloned() else {
            quit();
            return;
        };
        glib::spawn_future_local(async move {
            let settled = drain_writes(|| controller.first_run.borrow().is_idle()).await;
            let failure = controller.quit_failure.borrow().sentence();
            let body = if settled {
                failure
            } else {
                format!("Wye could not confirm all first-run changes before quitting. {failure}")
                    .trim_end()
                    .to_owned()
            };
            if body.is_empty() {
                quit();
            } else {
                report_write_failure("First-run changes", &body, "Quit", quit);
            }
        });
    }
}

/// The dialog and the walk-through's state.
struct Controller {
    dialog: adw::Dialog,
    navigation: adw::NavigationView,
    banner: adw::Banner,
    steps: Steps,
    footer: Footer,
    me: Weak<Self>,
    flow: Cell<Flow>,
    /// What the steps show, the choices on their way and how it ends.
    first_run: RefCell<FirstRun>,
    desktop: Cell<Desktop>,
    shell: Cell<ShellState>,
    /// A fixture stands in for the service (self-test).
    offline: Cell<bool>,
    /// Why the last choice was refused, for a dialog closed before the user
    /// acknowledged it.
    choice_error: RefCell<ErrorText>,
    /// The latest choice refused since a quit froze edits; empty for none.
    quit_failure: RefCell<ErrorText>,
    quitting: Cell<bool>,
    /// The service's change signals, followed while the dialog is open.
    subscription: RefCell<Option<Subscription>>,
    /// Set while code moves the navigation view, so its signals are not
    /// taken as the user's.
    navigating: Cell<bool>,
}

impl std::fmt::Debug for Controller {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Controller")
            .field("flow", &self.flow.get())
            .field("offline", &self.offline.get())
            .finish_non_exhaustive()
    }
}

impl Controller {
    /// The dialog and its controller, signals connected.
    fn new() -> Rc<Self> {
        let controller = Rc::new_cyclic(|me: &Weak<Self>| {
            let weak = me.clone();
            let send: pages::Send = Rc::new(move |intent| {
                if let Some(controller) = weak.upgrade() {
                    controller.on_intent(intent);
                }
            });
            let steps = Steps::new(&send);
            let navigation = adw::NavigationView::new();
            let footer = Footer::new();
            let banner = adw::Banner::builder()
                .button_label("Dismiss")
                .use_markup(false)
                .build();
            let dialog = frame(&navigation, &banner, &footer);
            Self {
                dialog,
                navigation,
                banner,
                steps,
                footer,
                me: me.clone(),
                flow: Cell::new(Flow::new()),
                first_run: RefCell::default(),
                desktop: Cell::new(Desktop::detect()),
                shell: Cell::new(ShellState::Unknown),
                offline: Cell::new(false),
                choice_error: RefCell::default(),
                quit_failure: RefCell::default(),
                quitting: Cell::new(false),
                subscription: RefCell::default(),
                navigating: Cell::new(false),
            }
        });
        controller.connect();
        controller
    }

    /// Run `then` with the controller, if it still exists.
    fn with(&self, then: impl Fn(&Self) + 'static) -> impl Fn() + 'static {
        let me = self.me.clone();
        move || {
            if let Some(controller) = me.upgrade() {
                then(&controller);
            }
        }
    }

    /// Wire navigation, error acknowledgement and ONB-06 early close.
    fn connect(&self) {
        let back = self.with(Self::back);
        self.footer.back.connect_clicked(move |_| back());
        let next = self.with(Self::next);
        self.footer.next.connect_clicked(move |_| next());
        let skip = self.with(Self::skip_default);
        self.footer.skip.connect_clicked(move |_| skip());
        let close = self.with(Self::closed);
        self.dialog.connect_closed(move |_| close());
        let dismiss = self.with(Self::dismiss_error);
        self.banner.connect_button_clicked(move |_| dismiss());
        let popped = self.with(Self::follow_navigation);
        self.navigation.connect_popped(move |_, _| popped());
    }

    /// ONB-01: every opening starts at the welcome step; a dialog still open
    /// is only raised (SET-04). `request` is the `ShowWindow` argument.
    fn show(&self, request: &Request) {
        if request.only_raises(self.dialog.root().is_some(), self.end() == End::Closed) {
            self.dialog.present(None::<&gtk::Widget>);
            return;
        }
        if let Some(fixture) = &request.fixture {
            self.load_fixture(fixture);
        }
        if let Some(desktop) = &request.desktop {
            self.desktop.set(Desktop::of(desktop));
        }
        if let Some(shell) = request.shell.as_deref().and_then(ShellState::parse) {
            self.shell.set(shell);
        }
        self.flow.set(Flow::new());
        let read = self.first_run.borrow_mut().restart();
        self.dismiss_error();
        self.set_editable(true);
        if let Some(step) = request.step {
            self.flow.set(self.flow.get().at(step).0);
        }
        self.publish();
        self.reset_navigation();
        if !self.offline.get() {
            self.follow_service();
            self.run(read);
            self.query_shell();
        }
        self.dialog.present(None::<&gtk::Widget>);
    }

    fn load_fixture(&self, fixture: &Value) {
        match Fixture::parse(&fixture.to_string()) {
            Ok(fixture) => {
                self.offline.set(true);
                self.banner.set_revealed(false);
                self.first_run.borrow_mut().load_fixture(&fixture);
            }
            Err(error) => {
                glib::g_critical!(
                    "wye-gtk",
                    "first run: the fixture is not service data: {error}"
                );
            }
        }
    }

    /// Show the step and the data on every page.
    fn publish(&self) {
        let first_run = self.first_run.borrow();
        let snapshot = first_run.shown();
        let view = View::build(self.flow.get(), snapshot, self.desktop.get(), ICONS);
        let current_icon = snapshot
            .status
            .default_browser
            .current
            .as_ref()
            .and_then(|app| app.icon.as_deref());
        self.steps.show(&Context {
            view: &view,
            targets: &snapshot.targets,
            current_icon,
            desktop: self.desktop.get(),
            shell: self.shell.get(),
        });
        self.footer.show(&view);
    }

    /// The navigation view holds the pages up to the current step.
    fn reset_navigation(&self) {
        let step = self.flow.get().step();
        self.navigating.set(true);
        self.navigation.replace(&self.steps.through(step));
        self.navigating.set(false);
    }

    /// The user went back with the navigation view's own keys.
    fn follow_navigation(&self) {
        if self.navigating.get() {
            return;
        }
        let shown = self.navigation.visible_page();
        let step = shown.and_then(|page| self.steps.step_of(&page));
        if let Some(step) = step {
            self.flow.set(self.flow.get().at(step.index()).0);
            self.publish();
        }
    }

    fn move_to(&self, flow: Flow, effect: Effect) {
        let from = self.flow.replace(flow).step();
        let to = flow.step();
        self.publish();
        self.navigating.set(true);
        if to.index() == from.index() + 1 {
            self.navigation.push(self.steps.page(to));
        } else if to.index() + 1 == from.index() {
            self.navigation.pop();
        } else if to != from {
            self.navigation.replace(&self.steps.through(to));
        }
        self.navigating.set(false);
        self.arrive(effect);
    }

    fn next(&self) {
        let (flow, effect) = self.flow.get().next();
        self.move_to(flow, effect);
    }

    fn back(&self) {
        self.move_to(self.flow.get().back(), Effect::None);
    }

    /// ONB-02, ONB-11: **Skip** keeps another app as the default and stops
    /// asking.
    fn skip_default(&self) {
        let is_default = {
            let first_run = self.first_run.borrow();
            first_run.shown().status.default_browser.is_default
        };
        if !is_default {
            self.choose(Write::KeepDefault);
        }
        self.next();
    }

    /// Handle the `effect` of arriving at the next step or pressing Done.
    fn arrive(&self, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::SeedShownBrowsers => {
                let step = self.first_run.borrow_mut().seed();
                self.take(step);
            }
            Effect::Finish => self.finish(),
        }
    }

    /// Where the end of the walk-through stands.
    fn end(&self) -> End {
        self.first_run.borrow().end()
    }

    /// ONB-05: Done keeps the dialog as it is until the choices are answered.
    fn finish(&self) {
        if !self.quitting.get() {
            let step = self.first_run.borrow_mut().done();
            self.take(step);
            self.close_when_done();
        }
    }

    /// ONB-06: the dialog closed. Closing it early counts as done.
    fn closed(&self) {
        if self.quitting.get() {
            return;
        }
        self.subscription.take();
        if self.end() != End::Closed && self.first_run.borrow().is_refused() {
            self.show_closed_failure(&self.choice_error.borrow());
        }
        let step = self.first_run.borrow_mut().close();
        self.take(step);
    }

    /// Store the choice `write`. A message bar left from a failed read goes.
    fn choose(&self, write: Write) {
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

    /// Run `call` on the service. Nothing is read once a quit froze the choices
    /// and they are answered: a call could start the service again (KEY-50).
    fn run(&self, call: Option<Call>) {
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

    /// Do what `step` says. A failed read does not cover the reason of a
    /// refusal the user has not seen.
    fn take(&self, step: Step) {
        if step.changed {
            self.publish();
        }
        if let Some(error) = &step.refused {
            self.choice_failed(error);
        }
        if let Some(Err(error)) = &step.read {
            tracing::warn!(%error, "first-run read failed");
            if !self.first_run.borrow().is_refused() {
                self.show_error(&error_text::describe(error));
            }
        }
        self.set_editable(self.end() == End::Editing && !self.quitting.get());
        self.run(step.call);
    }

    /// Close the dialog once Done is saved (ONB-05).
    fn close_when_done(&self) {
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

    /// Allow or block further edits via `editable`. Closing early stays possible
    /// until a quit began (ONB-06).
    fn set_editable(&self, editable: bool) {
        self.dialog.set_can_close(!self.quitting.get());
        self.navigation.set_sensitive(editable);
        self.footer.bar.set_sensitive(editable);
    }

    /// Acknowledge the banner so Done can proceed after a refused choice.
    fn dismiss_error(&self) {
        if !self.quitting.get() {
            self.first_run.borrow_mut().acknowledge();
            self.banner.set_revealed(false);
        }
    }

    /// Show `failure` in a separate alert when first run is already closed.
    fn show_closed_failure(&self, failure: &ErrorText) {
        if !self.quitting.get() {
            report_write_failure(
                "A first-run change failed",
                &failure.sentence(),
                "OK",
                || {},
            );
        }
    }

    /// Apply the user's `intent` while the dialog is editable. Under GEN-01,
    /// a Nix-managed login setting is owned outside first run.
    fn on_intent(&self, intent: Intent) {
        if self.quitting.get() || self.end() != End::Editing {
            return;
        }
        match intent {
            Intent::MakeDefault => self.choose(Write::MakeDefault),
            Intent::SetPrimary(target) => match choices::primary_patch(&target) {
                Ok(patch) => self.choose(Write::Config(patch)),
                Err(error) => {
                    self.show_error(&ErrorText::plain(error.to_string()));
                }
            },
            Intent::Toggle(key, checked) => self.toggle(&key, checked),
            Intent::Move(from, to) => self.reorder(from, to),
            Intent::LaunchAtLogin(on) => {
                let managed = self.first_run.borrow().shown().status.login_managed;
                if !managed {
                    self.choose(Write::Config(choices::launch_patch(on)));
                }
            }
            Intent::EnableShell => self.enable_shell(),
            Intent::OpenLink(url) => self.open_link(url),
        }
    }

    /// The shown list as the checklist shows it.
    fn shown(&self) -> Vec<Value> {
        choices::effective_shown(self.first_run.borrow().shown())
    }

    fn toggle(&self, key: &str, checked: bool) {
        match serde_json::from_str::<Value>(key) {
            Ok(target) => {
                let next = choices::toggled(&self.shown(), &target, checked);
                self.choose(Write::Config(choices::shown_patch(&next)));
            }
            Err(error) => self.show_error(&ErrorText::plain(error.to_string())),
        }
    }

    fn reorder(&self, from: usize, to: usize) {
        let checked: Vec<Value> = {
            let first_run = self.first_run.borrow();
            View::build(
                self.flow.get(),
                first_run.shown(),
                self.desktop.get(),
                ICONS,
            )
            .checklist
            .into_iter()
            .filter(|row| row.checked)
            .map(|row| row.target)
            .collect()
        };
        let next = browsers::moved(&self.shown(), &checked, from, to);
        self.choose(Write::Config(choices::shown_patch(&next)));
    }

    /// Follow the service while the dialog is open: the default browser can
    /// change meanwhile (ONB-02). No polling.
    fn follow_service(&self) {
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

    fn show_error(&self, text: &ErrorText) {
        self.banner.set_title(&text.sentence());
        self.banner.set_revealed(!text.is_empty());
    }

    /// ONB-04: ask GNOME Shell about Wye's extension.
    fn query_shell(&self) {
        if self.desktop.get() != Desktop::Gnome {
            return;
        }
        self.shell_call(false);
    }

    /// ONB-04: enable the GNOME extension once per pending user request.
    fn enable_shell(&self) {
        if self.offline.get() {
            self.shell.set(ShellState::Enabled);
            self.publish();
            return;
        }
        let ask = self.first_run.borrow_mut().shell_started();
        if ask {
            self.shell_call(true);
        }
    }

    /// Query the extension, or enable it when `enable` is set.
    fn shell_call(&self, enable: bool) {
        let me = self.me.clone();
        service::request(
            move |proxy| async move {
                let connection = proxy.inner().connection().clone();
                if enable {
                    tokio::time::timeout(SHELL_LIMIT, shell::enable(connection))
                        .await
                        .map_err(|_| {
                            Error::failed(
                                "Wye could not confirm that GNOME integration was enabled.",
                            )
                        })?
                } else {
                    shell::query(connection).await
                }
            },
            move |result: Result<ShellState, Error>| {
                let Some(controller) = me.upgrade() else {
                    return;
                };
                let enabled = result.is_ok();
                match result {
                    Ok(state) => controller.shell.set(state),
                    Err(error) if enable => controller.choice_failed(&error),
                    Err(error) => {
                        tracing::info!(%error, "GNOME Shell did not describe Wye's extension");
                        controller.shell.set(ShellState::Unknown);
                    }
                }
                controller.publish();
                if enable {
                    let step = controller.first_run.borrow_mut().shell_answered(enabled);
                    controller.take(step);
                }
            },
        );
    }

    /// ONB-05: the install page opens through Wye (BLK-17).
    fn open_link(&self, url: &str) {
        if self.offline.get() {
            tracing::info!(%url, "a link was activated in the self-test");
            return;
        }
        let me = self.me.clone();
        crate::links::open(url, move |error| {
            if let Some(controller) = me.upgrade() {
                controller.show_error(&error_text::describe(&error));
            }
        });
    }
}

/// The dialog: a header bar without a title (each step has its own
/// heading), the error banner, the steps and the footer. Ctrl+W closes it
/// (SET-07); Escape goes back, then closes.
fn frame(navigation: &adw::NavigationView, banner: &adw::Banner, footer: &Footer) -> adw::Dialog {
    let view = adw::ToolbarView::builder().content(navigation).build();
    view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    view.add_top_bar(banner);
    view.add_bottom_bar(&footer.bar);
    let dialog = adw::Dialog::builder()
        .title("Welcome to Wye")
        .content_width(SIZE.0)
        .content_height(SIZE.1)
        .child(&view)
        .build();
    dialog.add_css_class("wye-onboarding");
    let close = gtk::CallbackAction::new(|widget, _| {
        if let Some(dialog) = widget.downcast_ref::<adw::Dialog>() {
            dialog.close();
        }
        glib::Propagation::Stop
    });
    let controller = gtk::ShortcutController::new();
    controller.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>w"),
        Some(close),
    ));
    dialog.add_controller(controller);
    dialog
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onb_01_set_04_a_second_show_keeps_the_walk_through() {
        let plain = Request::parse("");
        assert!(plain.only_raises(true, false));
        assert!(!plain.only_raises(false, false), "not on screen yet");
        assert!(!plain.only_raises(true, true), "a finished walk restarts");
        assert!(!Request::parse(r#"{"step":2}"#).only_raises(true, false));
    }
}

/// Checks that need a display; `widgets::gtk_tests` runs them.
#[cfg(test)]
pub(crate) mod gtk_checks {
    use std::time::{Duration, Instant};

    use adw::prelude::*;
    use gtk::glib;

    use super::{Controller, Effect, End};

    /// ONB-06: the dialog can close early while Done waits for a read that is
    /// never answered.
    pub(crate) fn onb_06_a_waiting_done_can_be_closed_early() {
        let controller = Controller::new();
        let stalled = controller.first_run.borrow_mut().restart();
        assert!(stalled.is_some());
        controller.arrive(Effect::SeedShownBrowsers);
        controller.finish();
        assert_eq!(controller.end(), End::Waiting);
        assert!(!controller.navigation.is_sensitive());
        assert!(controller.dialog.can_close());
        controller.closed();
        assert_eq!(controller.end(), End::Closed);
    }

    /// ONB-05: a Finish the service refuses (here: there is none to reach)
    /// returns Done to editing.
    pub(crate) fn onb_05_a_refused_finish_returns_to_editing() {
        let controller = Controller::new();
        controller.finish();
        assert_eq!(controller.end(), End::Saving);
        assert!(!controller.navigation.is_sensitive(), "frozen while saving");
        let end = Instant::now() + Duration::from_secs(5);
        while controller.end() == End::Saving {
            assert!(Instant::now() < end, "the refusal never arrived");
            glib::MainContext::default().iteration(false);
        }
        assert_eq!(controller.end(), End::Editing);
        assert!(controller.navigation.is_sensitive());
    }
}
