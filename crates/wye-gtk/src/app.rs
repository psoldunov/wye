//! The GTK application: `adw::Application` with Wye's application ID, the
//! `GResource`, and the registry of surfaces.
//!
//! - The application ID is `dev.soldunov.wye`, so the Wayland `app_id`
//!   matches `data/applications/dev.soldunov.wye.desktop` and the Shell shows
//!   Wye's name and icon. The application is `NON_UNIQUE`: the service owns
//!   the bus name `dev.soldunov.wye`, and this host's uniqueness comes from
//!   `dev.soldunov.wye.Gtk` (`crate::host`).
//! - The resident host holds itself: closing windows never quits it;
//!   `Windows1.Quit` does.
//! - [`Host`] keeps one [`Presenter`] per surface, created on first use, and
//!   hands each [`Route`] to it (SET-04: one instance per window).
//!
//! To add a surface: a variant in `crate::surface`, a type implementing
//! [`Presenter`] in its own module, its line in [`Host::create`], and
//! `fixtures/<surface>.json`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use adw::prelude::*;
use anyhow::Context as _;
use gtk::{gio, glib};
use serde_json::Value;
use wye_api::actions::Window;
use wye_ui_model::route::{Action, Delivery, Route};

use crate::cli::Scheme;
use crate::delivery::{Inbox, Parcel, Refused, Reply, Shown};
use crate::error_text::ErrorText;
use crate::surface::Surface;
use crate::{
    about, history, onboarding, picker, script_editor, selftest, service, settings, tray_menu,
};

/// The application ID: the desktop entry's, for the Wayland `app_id`.
pub const APP_ID: &str = "dev.soldunov.wye";

/// Where the `GResource` lives (`data/resources.gresource.xml`); also the
/// application's resource base path, so `style.css` and `icons/` load
/// automatically.
pub const RESOURCE_BASE: &str = "/dev/soldunov/wye";

/// One window or dialog the host shows.
pub trait Presenter {
    /// Show, raise and focus the surface for `ShowWindow(key, argument)`
    /// (SET-04), creating it on first use.
    fn present(&self, key: &str, argument: &str);

    /// Act on a route: windows are only ever shown; the picker is also
    /// closed (`ClosePicker`) and the tray menu toggled (`wye_ui_model::route`).
    /// `key` and `argument` are the route's.
    ///
    /// # Errors
    ///
    /// When the surface cannot be shown, so the call that asked fails
    /// (PICK-23).
    fn act(&self, action: Action, key: &str, argument: &str) -> Shown {
        let _ = action;
        self.present(key, argument);
        Ok(())
    }

    /// Run the D-Bus `route` and finish its `reply` when the action is complete.
    fn deliver(&self, route: &Route<Surface>, reply: Reply) {
        reply.finish(self.act(route.action, &route.key, &route.argument));
    }

    /// Stop accepting edits once a quit reaches the write drains.
    fn freeze_edits_for_quit(&self) {}

    /// `Windows1.Quit` is coming: settle what must not be lost (a pending
    /// picker's answer, PIPE-13; unsaved edits, SCR-10), then call `quit`.
    /// Not calling it keeps the host running.
    fn before_quit(&self, quit: Box<dyn FnOnce()>) {
        quit();
    }

    /// A service manager's stop (`SIGTERM`) is under way: settle as for
    /// [`Self::before_quit`], then call `quit`. The host ends either way, so a
    /// question asked here offers no way back (SCR-10).
    fn before_stop(&self, quit: Box<dyn FnOnce()>) {
        self.before_quit(quit);
    }
}

/// How the process runs.
#[derive(Debug)]
pub enum Launch {
    /// The D-Bus-activated host: wait for the calls in `inbox`, after showing
    /// the window the command line named, if any.
    Resident {
        window: Option<(Window, String)>,
        inbox: Inbox,
    },
    /// `--self-test-child`: feed one surface its fixtures, then quit.
    SelfTest {
        surface: Surface,
        snapshots: Option<PathBuf>,
        scheme: Option<Scheme>,
    },
}

/// The surfaces, created on first use.
pub struct Host {
    app: adw::Application,
    surfaces: RefCell<HashMap<Surface, Rc<dyn Presenter>>>,
    /// The quit continuation owns the token until it runs or is dropped.
    quitting: RefCell<Weak<()>>,
    /// The process is on its way out: a service manager asked it to stop, or
    /// a quit ran through.
    ending: Rc<Cell<bool>>,
    /// `--self-test-child`: cases may force a colour scheme or open menus;
    /// the resident host takes its requests as they are.
    self_test: bool,
}

impl Host {
    /// Make a host for `app`, letting fixtures control it in `self_test`.
    fn new(app: &adw::Application, self_test: bool) -> Rc<Self> {
        Rc::new(Self {
            app: app.clone(),
            surfaces: RefCell::default(),
            quitting: RefCell::default(),
            ending: Rc::default(),
            self_test,
        })
    }

    /// Carry out `parcel` from the D-Bus thread and answer its caller.
    pub fn deliver(&self, parcel: Parcel) {
        if parcel.is_stop() {
            self.stop();
            return;
        }
        parcel.open(|delivery, reply| match delivery {
            Delivery::Route(route) if self.blocks_show(route) => {
                reply.finish(Err(Refused::Closed));
            }
            Delivery::Route(route) => self.presenter(route.surface).deliver(route, reply),
            Delivery::Quit => {
                self.quit(ApplicationExt::quit);
                reply.finish(Ok(()));
            }
        });
    }

    /// Hand `route` to its surface. Its argument is taken whole: the D-Bus
    /// objects and the command line have already dropped what only the
    /// self-test may send (`wye_ui_model::live_argument`).
    ///
    /// # Errors
    ///
    /// When the surface cannot be shown.
    pub fn route(&self, route: &Route<Surface>) -> Shown {
        if self.blocks_show(route) {
            return Err(Refused::Closed);
        }
        if self.self_test {
            apply_scheme(&route.argument);
        }
        let presenter = self.presenter(route.surface);
        presenter.act(route.action, &route.key, &route.argument)
    }

    /// Show `window` with `argument` for the application itself (the command
    /// line, `app.settings`), where no caller waits for an answer.
    fn open(&self, window: Window, argument: String) {
        let shown = self.route(&Route {
            surface: Surface::for_window(window),
            action: Action::Show,
            key: window.as_str().to_owned(),
            argument,
        });
        if let Err(error) = shown {
            tracing::warn!(%error, "cannot show the window");
        }
    }

    fn presenter(&self, surface: Surface) -> Rc<dyn Presenter> {
        let mut surfaces = self.surfaces.borrow_mut();
        Rc::clone(
            surfaces
                .entry(surface)
                .or_insert_with(|| self.create(surface)),
        )
    }

    /// `Windows1.Quit` and `app.quit`: each surface settles first (see
    /// [`Presenter::before_quit`]), one after the other, then `leave` ends the
    /// application. The script editor can cancel, so it goes first;
    /// once it agreed, edits freeze and the others drain. Ignore repeated
    /// requests while a quit is pending.
    fn quit(&self, leave: impl FnOnce(&adw::Application) + 'static) {
        if self.leaving() {
            return;
        }
        let token = Rc::new(());
        self.quitting.replace(Rc::downgrade(&token));
        let mut order = self.shown_surfaces();
        order.sort_by_key(|(surface, _)| *surface != Surface::Picker);
        let editor = order
            .iter()
            .position(|(surface, _)| *surface == Surface::ScriptEditor)
            .map(|index| order.remove(index).1);
        let (app, ending) = (self.app.clone(), Rc::clone(&self.ending));
        let finish: Box<dyn FnOnce()> = Box::new(move || {
            for (_, surface) in &order {
                surface.freeze_edits_for_quit();
            }
            quit_after(
                order.into_iter().map(|(_, surface)| surface).collect(),
                Box::new(move || {
                    ending.set(true);
                    leave(&app);
                    drop(token);
                }),
            );
        });
        if let Some(editor) = editor {
            let agreed = Rc::clone(&editor);
            editor.before_quit(Box::new(move || {
                agreed.freeze_edits_for_quit();
                finish();
            }));
        } else {
            finish();
        }
    }

    /// A service manager's stop (`SIGTERM`): the process is ended whatever is
    /// answered, so nothing here can call it off. Every surface settles at
    /// once rather than in turn, so accepted writes drain beside the script
    /// editor's question, which offers no Cancel (SET-06, SCR-10). The
    /// application quits once all have settled. A quit still asking or
    /// draining is overtaken; once the process is ending, nothing happens.
    fn stop(&self) {
        if self.ending.replace(true) {
            return;
        }
        let surfaces = self.shown_surfaces();
        if surfaces.is_empty() {
            self.app.quit();
        }
        let left = Rc::new(Cell::new(surfaces.len()));
        for (surface, presenter) in surfaces {
            if surface != Surface::ScriptEditor {
                presenter.freeze_edits_for_quit();
            }
            let (left, app, settled) = (Rc::clone(&left), self.app.clone(), Rc::clone(&presenter));
            presenter.before_stop(Box::new(move || {
                settled.freeze_edits_for_quit();
                left.set(left.get() - 1);
                if left.get() == 0 {
                    app.quit();
                }
            }));
        }
    }

    /// The surfaces created so far, with their presenters.
    fn shown_surfaces(&self) -> Vec<(Surface, Rc<dyn Presenter>)> {
        self.surfaces
            .borrow()
            .iter()
            .map(|(surface, presenter)| (*surface, Rc::clone(presenter)))
            .collect()
    }

    /// Whether a quit is pending or the process is on its way out.
    fn leaving(&self) -> bool {
        self.ending.get() || self.quitting.borrow().strong_count() != 0
    }

    /// Whether `route` is refused because the host is [`Self::leaving`]: a
    /// window that would take edits it could lose (SET-06, SCR-10), or a new
    /// picker request, which nothing would answer once the host is gone, so the
    /// service opens its link through the stand-in (PIPE-13). `ClosePicker`
    /// still goes through.
    fn blocks_show(&self, route: &Route<Surface>) -> bool {
        let refused = match route.surface {
            Surface::Settings | Surface::Onboarding | Surface::ScriptEditor | Surface::History => {
                true
            }
            Surface::Picker => route.action != Action::Close,
            _ => false,
        };
        refused && self.leaving()
    }

    fn create(&self, surface: Surface) -> Rc<dyn Presenter> {
        match surface {
            Surface::Settings => Rc::new(settings::Settings::new(&self.app)),
            Surface::About => Rc::new(about::About::new()),
            Surface::History => Rc::new(history::History::new(&self.app)),
            Surface::ScriptEditor => Rc::new(script_editor::ScriptEditor::new(&self.app)),
            Surface::Onboarding => Rc::new(onboarding::Onboarding::new()),
            Surface::Kit => Rc::new(selftest::kit::Kit::new(&self.app)),
            Surface::Picker => Rc::new(picker::Picker::new(&self.app, self.self_test)),
            Surface::TrayMenu => Rc::new(tray_menu::TrayMenu::new(&self.app)),
        }
    }
}

/// Let the last of `surfaces` settle, then the others, then call `quit`.
fn quit_after(mut surfaces: Vec<Rc<dyn Presenter>>, quit: Box<dyn FnOnce()>) {
    match surfaces.pop() {
        Some(surface) => surface.before_quit(Box::new(move || quit_after(surfaces, quit))),
        None => quit(),
    }
}

/// End the running application at once, whatever still waits for an answer.
/// On the GTK main thread.
pub(crate) fn quit_now() {
    if let Some(app) = gio::Application::default() {
        app.quit();
    }
}

/// Wait on the main context for `idle` to report that the writes settled.
/// Returns false after five seconds so an unresponsive service cannot block quit.
pub(crate) async fn drain_writes(idle: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !idle() {
        if Instant::now() >= deadline {
            return false;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    true
}

/// Call `quit` once `idle` reports that the `what` changes ("first-run", say) of
/// `controller` settled, or at once when its window was never shown. First the
/// user acknowledges, under `title`, the refusal that `failure` then holds, or
/// that some were still out after the wait of [`drain_writes`] (SET-06).
pub(crate) fn quit_after_writes<C: 'static>(
    title: &'static str,
    what: &'static str,
    controller: Option<Rc<C>>,
    idle: fn(&C) -> bool,
    failure: fn(&C) -> &RefCell<ErrorText>,
    quit: Box<dyn FnOnce()>,
) {
    let Some(controller) = controller else {
        quit();
        return;
    };
    glib::spawn_future_local(async move {
        let settled = drain_writes(|| idle(&controller)).await;
        let failure = failure(&controller).borrow().sentence();
        let body = if settled {
            failure
        } else {
            format!("Wye could not confirm all {what} changes before quitting. {failure}")
                .trim_end()
                .to_owned()
        };
        if body.is_empty() {
            quit();
        } else {
            report_write_failure(title, &body, "Quit", quit);
        }
    });
}

/// Show the write failure `body` under `title`, even if its window closed.
/// The button `label` and closing the alert both run `acknowledged` once.
pub(crate) fn report_write_failure(
    title: &str,
    body: &str,
    label: &str,
    acknowledged: impl FnOnce() + 'static,
) {
    let alert = adw::AlertDialog::new(Some(title), Some(body));
    alert.add_response("ok", label);
    alert.set_default_response(Some("ok"));
    alert.set_close_response("ok");
    let acknowledged = Cell::new(Some(acknowledged));
    alert.connect_response(None, move |_, _| {
        if let Some(acknowledged) = acknowledged.take() {
            acknowledged();
        }
    });
    alert.present(None::<&gtk::Widget>);
}

/// A self-test case may force a colour scheme: `{"scheme": "dark", …}`.
fn apply_scheme(argument: &str) {
    if !argument.trim_start().starts_with('{') {
        return;
    }
    let scheme = serde_json::from_str::<Value>(argument)
        .ok()
        .and_then(|value| value.get("scheme")?.as_str().and_then(Scheme::parse));
    if let Some(scheme) = scheme {
        set_scheme(scheme);
    }
}

/// Force the light or dark style.
pub fn set_scheme(scheme: Scheme) {
    let forced = match scheme {
        Scheme::Light => adw::ColorScheme::ForceLight,
        Scheme::Dark => adw::ColorScheme::ForceDark,
    };
    adw::StyleManager::default().set_color_scheme(forced);
}

/// Register the `GResource` built by `build.rs`.
fn register_resources() -> anyhow::Result<()> {
    let bytes = glib::Bytes::from_static(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/wye-gtk.gresource"
    )));
    let resource = gio::Resource::from_data(&bytes)?;
    gio::resources_register(&resource);
    Ok(())
}

/// Open the display, under the application ID as the program name.
///
/// # Errors
///
/// When GTK cannot open a display.
pub fn open_display() -> anyhow::Result<()> {
    glib::set_prgname(Some(APP_ID));
    gtk::init().context("cannot open the display")
}

/// Run the application as `launch` says until it quits; the exit code. The
/// resident host holds itself until `Quit()`: closing windows never ends it.
/// The program name is the application ID, so windows without an application
/// (a parentless dialog) get the same `app_id`.
///
/// # Errors
///
/// When GTK cannot start (no display) or the resources cannot be loaded.
pub fn run(launch: Launch) -> anyhow::Result<ExitCode> {
    register_resources()?;
    glib::set_prgname(Some(APP_ID));
    glib::set_application_name("Wye");
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .resource_base_path(RESOURCE_BASE)
        .build();
    let outcome: Rc<RefCell<ExitCode>> = Rc::new(RefCell::new(ExitCode::SUCCESS));
    let resident = matches!(launch, Launch::Resident { .. });
    let pending = Cell::new(Some(launch));
    app.connect_activate(glib::clone!(
        #[strong]
        outcome,
        move |app| {
            if let Some(launch) = pending.take() {
                activate(app, launch, &outcome);
            }
        }
    ));
    let hold = resident.then(|| app.hold());
    let status = app.run_with_args::<&str>(&[]);
    drop(hold);
    if status != glib::ExitCode::SUCCESS {
        return Ok(ExitCode::FAILURE);
    }
    Ok(outcome.replace(ExitCode::SUCCESS))
}

/// The first activation of `app`: build the host and start what `launch`
/// asks for; `outcome` gets a self-test's exit code.
fn activate(app: &adw::Application, launch: Launch, outcome: &Rc<RefCell<ExitCode>>) {
    let host = Host::new(app, matches!(launch, Launch::SelfTest { .. }));
    add_actions(app, &host);
    match launch {
        Launch::Resident { window, inbox } => {
            attach(&host, inbox);
            if let Some((window, argument)) = window {
                host.open(window, argument);
            }
        }
        Launch::SelfTest {
            surface,
            snapshots,
            scheme,
        } => selftest::child::start(app, &host, surface, snapshots, scheme, Rc::clone(outcome)),
    }
}

/// App-wide actions of `app`, served by `host`: `app.settings` (Ctrl+, from
/// any Wye window, SET-04) and `app.quit` (Ctrl+Q in Settings and the tray
/// popup's Quit, KEY-50), which
/// asks the service to quit once every window's writes are answered.
fn add_actions(app: &adw::Application, host: &Rc<Host>) {
    let settings = gio::SimpleAction::new("settings", None);
    settings.connect_activate(glib::clone!(
        #[weak]
        host,
        move |_, _| {
            host.open(Window::Settings, String::new());
        }
    ));
    app.add_action(&settings);
    app.set_accels_for_action("app.settings", &["<Control>comma"]);
    let quit = gio::SimpleAction::new("quit", None);
    quit.connect_activate(glib::clone!(
        #[weak]
        host,
        move |_, _| {
            host.quit(|app| {
                let app = app.clone();
                service::quit_service(move || app.quit());
            });
        }
    ));
    app.add_action(&quit);
}

/// Hand `host` the calls waiting in `inbox`, and every later one.
fn attach(host: &Rc<Host>, mut inbox: Inbox) {
    let host = Rc::clone(host);
    glib::spawn_future_local(async move {
        while let Some(parcel) = inbox.recv().await {
            host.deliver(parcel);
        }
    });
}

/// Checks that need a display; `widgets::gtk_tests` runs them.
#[cfg(test)]
pub(crate) mod gtk_checks {
    use super::*;

    /// A surface that agrees to a quit at once, or holds it forever as a
    /// write nobody answers does.
    struct Surfaced {
        holds: bool,
        frozen: Cell<bool>,
        stopped: Cell<bool>,
        held: RefCell<Option<Box<dyn FnOnce()>>>,
    }

    impl Surfaced {
        /// A surface that holds a quit when `holds`.
        fn new(holds: bool) -> Rc<Self> {
            Rc::new(Self {
                holds,
                frozen: Cell::new(false),
                stopped: Cell::new(false),
                held: RefCell::default(),
            })
        }
    }

    impl Presenter for Surfaced {
        /// Nothing to show.
        fn present(&self, _key: &str, _argument: &str) {}

        /// Note that edits froze.
        fn freeze_edits_for_quit(&self) {
            self.frozen.set(true);
        }

        /// Run `quit`, or keep it when this surface holds.
        fn before_quit(&self, quit: Box<dyn FnOnce()>) {
            if self.holds {
                self.held.replace(Some(quit));
            } else {
                quit();
            }
        }

        /// Note that this was a stop, then settle as for a quit.
        fn before_stop(&self, quit: Box<dyn FnOnce()>) {
            self.stopped.set(true);
            self.before_quit(quit);
        }
    }

    /// A host of `app` showing `surfaces`.
    fn host_with(app: &adw::Application, surfaces: &[(Surface, &Rc<Surfaced>)]) -> Rc<Host> {
        let host = Host::new(app, false);
        for (surface, presenter) in surfaces {
            let presenter: Rc<dyn Presenter> = Rc::<Surfaced>::clone(presenter);
            host.surfaces.borrow_mut().insert(*surface, presenter);
        }
        host
    }

    /// The route of a picker call doing `action`.
    fn picker(action: Action) -> Route<Surface> {
        Route {
            surface: Surface::Picker,
            action,
            key: "1".to_owned(),
            argument: String::new(),
        }
    }

    /// PIPE-13: from the start of a quit of `app`'s host, a question still
    /// open or the quit already through, a new picker request is refused so the
    /// service opens the link elsewhere; closing one still goes through.
    pub(crate) fn pipe_13_a_quit_refuses_new_picker_requests(app: &adw::Application) {
        let editor = Surfaced::new(true);
        let host = host_with(app, &[(Surface::ScriptEditor, &editor)]);
        host.quit(ApplicationExt::quit);
        assert_eq!(host.route(&picker(Action::Show)), Err(Refused::Closed));
        assert!(!host.blocks_show(&picker(Action::Close)));
        let agreed = Surfaced::new(false);
        let host = host_with(app, &[(Surface::Settings, &agreed)]);
        host.quit(ApplicationExt::quit);
        assert!(
            host.blocks_show(&picker(Action::Show)),
            "refused until the process ends"
        );
    }

    /// SET-06, SCR-10: a service manager's stop of `app`'s host freezes and
    /// drains Settings at once, without waiting for the script editor's
    /// question, even when a cancellable quit is already asking it.
    pub(crate) fn set_06_a_stop_drains_beside_the_editor_question(app: &adw::Application) {
        let editor = Surfaced::new(true);
        let settings = Surfaced::new(true);
        let host = host_with(
            app,
            &[
                (Surface::ScriptEditor, &editor),
                (Surface::Settings, &settings),
            ],
        );
        host.quit(ApplicationExt::quit);
        assert!(
            settings.held.borrow().is_none(),
            "the editor is asked first"
        );
        let (outbox, mut inbox) = crate::delivery::channel();
        outbox.stop().expect("queued");
        host.deliver(inbox.try_recv().expect("the stop"));
        assert!(editor.stopped.get(), "asked with no way back");
        assert!(!editor.frozen.get(), "still answering");
        assert!(settings.frozen.get());
        assert!(settings.held.borrow().is_some(), "draining already");
        assert!(host.blocks_show(&picker(Action::Show)));
    }

    /// SCR-10: once the script editor of `app`'s host agreed to a quit that
    /// then waits on Settings, it takes no more typing and no new script.
    pub(crate) fn scr_10_a_draining_quit_freezes_the_script_editor(app: &adw::Application) {
        let editor = Surfaced::new(false);
        let settings = Surfaced::new(true);
        let host = host_with(
            app,
            &[
                (Surface::ScriptEditor, &editor),
                (Surface::Settings, &settings),
            ],
        );
        let show_editor = Route {
            surface: Surface::ScriptEditor,
            action: Action::Show,
            key: String::new(),
            argument: String::new(),
        };
        assert!(!host.blocks_show(&show_editor));
        host.quit(ApplicationExt::quit);
        assert!(settings.held.borrow().is_some(), "the quit is draining");
        assert!(editor.frozen.get());
        assert!(host.blocks_show(&show_editor));
    }
}
