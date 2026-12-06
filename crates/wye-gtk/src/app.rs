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

use crate::cli::Scheme;
use crate::delivery::{Inbox, Parcel, Refused, Reply, Shown};
use crate::route::{Action, Delivery, Route};
use crate::surface::Surface;
use crate::{about, history, onboarding, picker, script_editor, selftest, settings, tray_menu};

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
    /// closed (`ClosePicker`) and the tray menu toggled (`crate::route`).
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
    fn deliver(&self, route: &Route, reply: Reply) {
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
    /// `--self-test-child`: cases may force a colour scheme or open menus;
    /// the resident host takes its requests as they are.
    self_test: bool,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Host")
            .field(
                "surfaces",
                &self.surfaces.borrow().keys().collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl Host {
    /// Make a host for `app`, letting fixtures control it in `self_test`.
    fn new(app: &adw::Application, self_test: bool) -> Rc<Self> {
        Rc::new(Self {
            app: app.clone(),
            surfaces: RefCell::default(),
            quitting: RefCell::default(),
            self_test,
        })
    }

    /// Carry out `parcel` from the D-Bus thread and answer its caller.
    pub fn deliver(&self, parcel: Parcel) {
        parcel.open(|delivery, reply| match delivery {
            Delivery::Route(route) if self.blocks_show(route.surface) => {
                reply.finish(Err(Refused::Closed));
            }
            Delivery::Route(route) => self.presenter(route.surface).deliver(route, reply),
            Delivery::Quit => {
                self.quit();
                reply.finish(Ok(()));
            }
        });
    }

    /// Hand `route` to its surface. Its argument is taken whole: the D-Bus
    /// objects and the command line have already dropped what only the
    /// self-test may send (`crate::live_argument`).
    ///
    /// # Errors
    ///
    /// When the surface cannot be shown.
    pub fn route(&self, route: &Route) -> Shown {
        if self.blocks_show(route.surface) {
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

    /// `Windows1.Quit`: each surface settles first (see
    /// [`Presenter::before_quit`]), one after the other, then the
    /// application quits. The script editor can cancel, so it goes first;
    /// once it agreed, edits freeze and the others drain. Ignore repeated
    /// requests while a quit is pending.
    fn quit(&self) {
        if self.quitting.borrow().strong_count() != 0 {
            return;
        }
        let token = Rc::new(());
        self.quitting.replace(Rc::downgrade(&token));
        let mut order: Vec<_> = self
            .surfaces
            .borrow()
            .iter()
            .map(|(surface, presenter)| (*surface, Rc::clone(presenter)))
            .collect();
        order.sort_by_key(|(surface, _)| *surface != Surface::Picker);
        let editor = order
            .iter()
            .position(|(surface, _)| *surface == Surface::ScriptEditor)
            .map(|index| order.remove(index).1);
        let app = self.app.clone();
        let finish: Box<dyn FnOnce()> = Box::new(move || {
            for (_, surface) in &order {
                surface.freeze_edits_for_quit();
            }
            quit_after(
                order.into_iter().map(|(_, surface)| surface).collect(),
                Box::new(move || {
                    app.quit();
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

    /// Whether a pending quit prevents opening or updating the given `surface`.
    fn blocks_show(&self, surface: Surface) -> bool {
        matches!(
            surface,
            Surface::Settings | Surface::Onboarding | Surface::ScriptEditor
        ) && self.quitting.borrow().strong_count() != 0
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
/// any Wye window, SET-04).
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
        held: RefCell<Option<Box<dyn FnOnce()>>>,
    }

    impl Surfaced {
        /// A surface that holds a quit when `holds`.
        fn new(holds: bool) -> Rc<Self> {
            Rc::new(Self {
                holds,
                frozen: Cell::new(false),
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
    }

    /// SCR-10: once the script editor of `app`'s host agreed to a quit that
    /// then waits on Settings, it takes no more typing and no new script.
    pub(crate) fn scr_10_a_draining_quit_freezes_the_script_editor(app: &adw::Application) {
        let host = Host::new(app, false);
        let editor = Surfaced::new(false);
        let settings = Surfaced::new(true);
        host.surfaces
            .borrow_mut()
            .insert(Surface::ScriptEditor, editor.clone());
        host.surfaces
            .borrow_mut()
            .insert(Surface::Settings, settings.clone());
        assert!(!host.blocks_show(Surface::ScriptEditor));
        host.quit();
        assert!(settings.held.borrow().is_some(), "the quit is draining");
        assert!(editor.frozen.get());
        assert!(host.blocks_show(Surface::ScriptEditor));
    }
}
