//! The tray-menu popup for the toggle-menu shortcut and `wye menu`
//! (TRAY-08, 01-tray-menu.md): the tray's own menu as a GTK popover menu,
//! for sessions without a tray of their own to click (window managers). The
//! service calls `PickerHost1.ShowMenu` here (`crate::host`).
//!
//! The popover sits in a transparent layer surface covering the output, its
//! corner at the pointer when the service reported it, else in the middle
//! (`crate::overlay`); without layer shell it hangs from a tiny undecorated
//! window the window manager places. A second toggle, a click outside,
//! Escape or an item chosen closes it. Choosing an item sends its ID and the
//! modifiers held to the tray's own dispatcher ([`activate`]); the keys an
//! item shows choose it (KEY-51). While a held modifier would make a click
//! open a browser rather than make it primary, the radio marks hide
//! (TRAY-20, TRAY-21).
//!
//! - [`menu`]: the rows as a `GMenu` with one action per row.
//! - [`wye_ui_model::tray_menu::activate`]: a chosen row, sent to the service.

mod menu;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Instant;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use wye_core::tray::ids;
use wye_ui_model::route::{Action, Route};
use wye_ui_model::tray_menu::MenuView;

use crate::app::Presenter;
use crate::delivery::{Refused, Reply, Shown};
use crate::overlay;
use crate::picker::gdk_keys::{self, HeldKeys};
use crate::service;
use crate::surface::Surface;
use crate::widgets::menu_icons;

/// The layer-shell namespace: compositor rules can match it (README).
pub const NAMESPACE: &str = "wye-menu";

/// The popover's class while a click would open rather than select:
/// style.css hides the radio marks (TRAY-21).
const OPENING: &str = "wye-opening";

/// The popup surface: one window and one popover, reused.
pub struct TrayMenu {
    inner: Rc<Inner>,
}

impl std::fmt::Debug for TrayMenu {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("TrayMenu").finish_non_exhaustive()
    }
}

struct Inner {
    me: Weak<Inner>,
    window: gtk::Window,
    surface: gtk::Box,
    popover: gtk::PopoverMenu,
    view: RefCell<Option<MenuView>>,
    /// Action name to row ID, for the menu shown.
    ids: RefCell<HashMap<String, String>>,
    /// The compositor has focused the window since the menu opened.
    had_focus: Cell<bool>,
    /// The modifier keys seen down (TRAY-21).
    held_keys: RefCell<HeldKeys>,
    /// The modifiers of the latest input event over the popover: those of
    /// the click or key that chooses a row (TRAY-20).
    input: Cell<gdk::ModifierType>,
    /// Counts the times the menu opened. A `when_mapped` callback from an
    /// opening closed before its window mapped still fires on the next
    /// map; it runs only while its opening is the latest (TRAY-08).
    opened: Cell<u64>,
    /// Answers the call of the latest opening once its popover maps; taken
    /// by whichever settles that opening first.
    awaited: RefCell<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl TrayMenu {
    pub fn new(app: &adw::Application) -> Self {
        Self {
            inner: Rc::new_cyclic(|weak: &Weak<Inner>| Inner::new(app, weak)),
        }
    }
}

impl Presenter for TrayMenu {
    /// Show the menu `argument`, or close the popup when it is shown,
    /// logging what cannot be shown.
    fn present(&self, key: &str, argument: &str) {
        if let Err(error) = self.act(Action::Toggle, key, argument) {
            tracing::warn!(%error, "cannot show the tray menu");
        }
    }

    /// Toggle the popup for the local route with menu `argument` (TRAY-08).
    /// The action and key are unused.
    ///
    /// # Errors
    ///
    /// When the menu cannot be read (PICK-23).
    fn act(&self, _action: Action, _key: &str, argument: &str) -> Shown {
        self.inner.toggle(argument, &mut Reply::default())
    }

    /// Toggle the menu from `route` and finish `reply` after the popup
    /// maps, the menu hides, or the request fails.
    fn deliver(&self, route: &Route<Surface>, mut reply: Reply) {
        if reply.popup_expired() {
            reply.finish(Err(Refused::Late));
            return;
        }
        let result = self.inner.toggle(&route.argument, &mut reply);
        reply.finish(result);
    }
}

/// Escape, a click outside or a chosen item close the popover; the window
/// goes with it. KEY-51: a top-level item's keys choose it before the menu's
/// own keys and the application's accelerators (the window's controllers
/// added here run first); the window listens too, since a keyboard that
/// appears after the menu opened focuses the layer surface, not the popover.
fn connect(window: &gtk::Window, popover: &gtk::PopoverMenu, inner: &Weak<Inner>) {
    let weak = inner.clone();
    popover.connect_closed(move |_| {
        if let Some(inner) = weak.upgrade() {
            inner.set_opening(gdk::ModifierType::empty());
            inner.window.set_visible(false);
        }
    });
    popover.add_controller(keys(inner));
    window.add_controller(keys(inner));
    popover.add_controller(motion(inner));
    popover.add_controller(inputs(inner));
    let weak = inner.clone();
    window.connect_close_request(move |_| {
        if let Some(inner) = weak.upgrade() {
            inner.popover.popdown();
        }
        glib::Propagation::Proceed
    });
    // A popover without autohide does not close on a click outside: another
    // window taking the focus closes it instead. Not `is-active`, which
    // also drops while a submenu of the menu has the keyboard: the
    // compositor keeps the window activated then.
    let weak = inner.clone();
    window.connect_realize(move |window| {
        let Some(toplevel) = window
            .surface()
            .and_then(|surface| surface.downcast::<gdk::Toplevel>().ok())
        else {
            return;
        };
        let weak = weak.clone();
        toplevel.connect_state_notify(move |toplevel| {
            let Some(inner) = weak.upgrade() else { return };
            if toplevel.state().contains(gdk::ToplevelState::FOCUSED) {
                inner.had_focus.set(true);
            } else if inner.had_focus.get() && !inner.popover.is_autohide() {
                inner.popover.popdown();
            }
        });
    });
}

/// The keys of the menu `inner`, for its popover and its window: Escape
/// closes it, a row's keys choose it (KEY-51), and the radio marks follow the
/// held modifiers (TRAY-21).
fn keys(inner: &Weak<Inner>) -> gtk::EventControllerKey {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = inner.clone();
    keys.connect_key_pressed(move |_, keyval, keycode, modifiers| {
        let Some(inner) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        if gdk_keys::modifier_mask(keyval).is_some() {
            inner.modifier_key(keyval, keycode, modifiers, true);
            return glib::Propagation::Proceed;
        }
        if keyval == gdk::Key::Escape {
            inner.popover.popdown();
            return glib::Propagation::Stop;
        }
        if inner.accelerator(keyval, modifiers) {
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    let weak = inner.clone();
    keys.connect_key_released(move |_, keyval, keycode, modifiers| {
        if let Some(inner) = weak.upgrade() {
            inner.modifier_key(keyval, keycode, modifiers, false);
        }
    });
    let weak = inner.clone();
    keys.connect_modifiers(move |_, modifiers| {
        if let Some(inner) = weak.upgrade() {
            inner.set_opening(modifiers);
        }
        glib::Propagation::Proceed
    });
    keys
}

/// TRAY-21: a key held since before the menu opened shows on the pointer's
/// first move over it.
fn motion(inner: &Weak<Inner>) -> gtk::EventControllerMotion {
    let motion = gtk::EventControllerMotion::new();
    motion.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = inner.clone();
    motion.connect_motion(move |controller, _, _| {
        if let Some(inner) = weak.upgrade() {
            inner.set_opening(controller.current_event_state());
        }
    });
    motion
}

/// TRAY-20: remember what every input event over the popover holds, in the
/// capture phase, so the pointer release or key press that chooses a row has
/// been seen when its action runs. Not a gesture: the row's own would cancel
/// it.
fn inputs(inner: &Weak<Inner>) -> gtk::EventControllerLegacy {
    let inputs = gtk::EventControllerLegacy::new();
    inputs.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = inner.clone();
    inputs.connect_event(move |controller, _| {
        if let Some(inner) = weak.upgrade() {
            inner.input.set(controller.current_event_state());
        }
        glib::Propagation::Proceed
    });
    inputs
}

impl Inner {
    /// The hidden window and popover of the tray menu for `app`; `weak` is
    /// this menu.
    ///
    /// Mutter dismisses a grabbing popup at once unless it comes with the
    /// serial of a fresh click or key in this client, and `wye menu` or the
    /// toggle-menu shortcut gives it none: the menu would never show
    /// (TRAY-08). So on plain Wayland the popover takes no grab; the window
    /// keeps the keyboard and passes its keys to the menu, and losing the
    /// focus closes it ([`connect`]).
    fn new(app: &adw::Application, weak: &Weak<Self>) -> Self {
        let window = overlay::window(app, NAMESPACE, "Wye");
        window.set_hide_on_close(true);
        let surface = gtk::Box::builder().hexpand(true).vexpand(true).build();
        surface.add_css_class("wye-menu-surface");
        window.set_child(Some(&surface));
        let popover =
            gtk::PopoverMenu::from_model_full(&gio::Menu::new(), gtk::PopoverMenuFlags::NESTED);
        popover.set_has_arrow(false);
        popover.add_css_class("wye-tray-menu");
        popover.set_parent(&surface);
        if overlay::is_plain_wayland(&window) {
            popover.set_autohide(false);
        }
        connect(&window, &popover, weak);
        Self {
            me: weak.clone(),
            window,
            surface,
            popover,
            view: RefCell::default(),
            ids: RefCell::default(),
            had_focus: Cell::new(false),
            held_keys: RefCell::default(),
            input: Cell::new(gdk::ModifierType::empty()),
            opened: Cell::new(0),
            awaited: RefCell::default(),
        }
    }

    /// Show the payload `json`, or hide the popup when it is shown. Take
    /// `reply` for an opening so it can be answered once the popover maps. A
    /// close that overtakes that map answers the opening as done: it did what
    /// it was asked, and a failure would have the service open the menu on
    /// another host (TRAY-08).
    ///
    /// Where the menu covers its window, the window takes the menu's size, so
    /// the compositor keeps all of it on screen wherever it puts the window
    /// ([`Self::pop_up`]); on X11 the window is put at the pointer, and the
    /// menu hangs from it. The popover opens only once the window is mapped:
    /// its parent has to be on screen, or a popup asked for before then is
    /// never shown (TRAY-08).
    ///
    /// # Errors
    ///
    /// When `json` is not a menu.
    fn toggle(&self, json: &str, reply: &mut Reply) -> Shown {
        if self.window.is_visible() {
            self.answer_opening();
            self.hide();
            return Ok(());
        }
        let view = MenuView::parse(json).map_err(|error| Refused::Surface(error.to_string()))?;
        let built = menu::build(&view.rows);
        let group = gio::SimpleActionGroup::new();
        for action in &built.actions {
            let weak = self.me.clone();
            action.connect_activate(move |action, _| {
                if let Some(inner) = weak.upgrade() {
                    inner.activate_action(&action.name());
                }
            });
            group.add_action(action);
        }
        self.window.insert_action_group(menu::GROUP, Some(&group));
        self.popover.set_menu_model(Some(&built.menu));
        menu_icons::add(&self.popover, &built.icons);
        if let Some((width, height)) = self.menu_size().filter(|_| self.covers_window()) {
            self.window.set_default_size(width.max(1), height.max(1));
        }
        *self.ids.borrow_mut() = built.ids;
        let placement = view.placement.clone();
        *self.view.borrow_mut() = Some(view);
        let monitor = placement
            .as_ref()
            .and_then(|at| overlay::monitor_named(&at.output));
        overlay::set_monitor(&self.window, monitor.as_ref());
        self.had_focus.set(false);
        self.input.set(gdk::ModifierType::empty());
        self.set_opening(self.held());
        self.window.present();
        if let Some((at, monitor)) = placement.as_ref().zip(monitor.as_ref()) {
            overlay::place_window(&self.window, (at.x, at.y), monitor, false);
        }
        self.open_when_mapped(
            placement.as_ref().map(|at| (at.x, at.y)),
            monitor,
            std::mem::take(reply),
        );
        Ok(())
    }

    /// Open at `pointer` on `monitor` once the parent window maps, and
    /// finish `reply` once the popover maps. Close only this opening on timeout.
    fn open_when_mapped(
        &self,
        pointer: Option<(i32, i32)>,
        monitor: Option<gdk::Monitor>,
        reply: Reply,
    ) {
        let opening = self.opened.get().wrapping_add(1);
        self.opened.set(opening);
        let (mapped, ready) = tokio::sync::oneshot::channel();
        self.awaited.replace(Some(mapped));
        let deadline = reply.popup_deadline();
        let weak = self.me.clone();
        overlay::when_mapped(&self.window, move || {
            let Some(inner) = weak.upgrade().filter(|inner| inner.is_opening(opening)) else {
                return;
            };
            let given_up = || {
                let awaited = inner.awaited.borrow();
                awaited
                    .as_ref()
                    .is_none_or(tokio::sync::oneshot::Sender::is_closed)
            };
            if deadline.is_some_and(|end| Instant::now() >= end || given_up()) {
                return;
            }
            inner.pop_up(pointer, monitor.as_ref());
            if let Some(surface) = inner.popover.surface() {
                overlay::on_map(&surface, move |_| {
                    if let Some(inner) = weak.upgrade().filter(|inner| inner.is_opening(opening)) {
                        inner.answer_opening();
                    }
                });
            }
        });
        let weak = self.me.clone();
        reply.wait(ready, move || {
            if let Some(inner) = weak.upgrade().filter(|inner| inner.is_opening(opening)) {
                inner.hide();
            }
        });
    }

    /// Tell the call waiting for the latest opening, if one still does, that
    /// it is done.
    fn answer_opening(&self) {
        if let Some(mapped) = self.awaited.take() {
            let _ = mapped.send(());
        }
    }

    /// Whether `opening` is still the current visible tray-menu window.
    fn is_opening(&self, opening: u64) -> bool {
        self.opened.get() == opening && self.window.is_visible()
    }

    /// Hide the tray menu and its parent. Repeating this leaves both hidden.
    fn hide(&self) {
        self.popover.popdown();
        self.window.set_visible(false);
    }

    /// Open the popover with its corner at `pointer` (the output's logical
    /// coordinates, from the request, so kept on the output), or in the
    /// middle of the output `monitor`.
    ///
    /// A centred menu is lifted by half its height, which it has once shown
    /// (a hidden widget measures nothing), before it is first laid out. Where
    /// the window's corner is at the pointer (X11), or the window is the
    /// menu's size (Wayland without layer shell), the popover hangs from it.
    /// Without autohide it takes the focus itself, so the arrows and Enter
    /// work at once, as GTK arranges otherwise (TRAY-08).
    fn pop_up(&self, pointer: Option<(i32, i32)>, monitor: Option<&gdk::Monitor>) {
        if !self.window.is_visible() {
            return;
        }
        if overlay::is_layer(&self.window) {
            let (width, height) = overlay::output_size(monitor)
                .unwrap_or((self.surface.width(), self.surface.height()));
            let rect = if let Some((x, y)) = pointer.filter(|_| monitor.is_some()) {
                self.popover.set_halign(gtk::Align::Start);
                gdk::Rectangle::new(
                    x.clamp(0, (width - 1).max(0)),
                    y.clamp(0, (height - 1).max(0)),
                    1,
                    1,
                )
            } else {
                self.popover.set_halign(gtk::Align::Center);
                gdk::Rectangle::new(width / 2, height / 2, 1, 1)
            };
            self.popover.set_pointing_to(Some(&rect));
            self.popover.set_position(gtk::PositionType::Bottom);
            self.popover.popup();
            if pointer.is_none() || monitor.is_none() {
                let menu_height = self.popover.measure(gtk::Orientation::Vertical, -1).1;
                let top = ((height - menu_height) / 2).max(0);
                self.popover
                    .set_pointing_to(Some(&gdk::Rectangle::new(width / 2, top, 1, 1)));
            }
            return;
        }
        if self.covers_window() || (pointer.is_some() && monitor.is_some()) {
            self.popover.set_halign(gtk::Align::Start);
            self.popover
                .set_pointing_to(Some(&gdk::Rectangle::new(0, 0, 1, 1)));
        }
        self.popover.set_position(gtk::PositionType::Bottom);
        self.popover.popup();
        if !self.popover.is_autohide() && self.popover.focus_child().is_none() {
            self.popover.child_focus(gtk::DirectionType::TabForward);
        }
    }

    /// Whether the menu covers its window, sized to it: Wayland without
    /// layer shell, where the compositor places the window and nothing
    /// tells where (GNOME with the Shell extension off).
    fn covers_window(&self) -> bool {
        overlay::is_plain_wayland(&self.window)
    }

    /// The menu's natural size, measured while the popover is hidden (its
    /// contents are visible widgets of their own).
    fn menu_size(&self) -> Option<(i32, i32)> {
        let contents = self.popover.child()?.parent()?;
        let width = contents.measure(gtk::Orientation::Horizontal, -1).1;
        let height = contents.measure(gtk::Orientation::Vertical, width).1;
        Some((width, height))
    }

    /// A modifier key was pressed (`pressed`) or released: `keyval` at
    /// hardware `keycode`, with the `modifiers` GDK reports with the event
    /// (TRAY-21).
    fn modifier_key(
        &self,
        keyval: gdk::Key,
        keycode: u32,
        modifiers: gdk::ModifierType,
        pressed: bool,
    ) {
        let held = self
            .held_keys
            .borrow_mut()
            .after(keyval, keycode, modifiers, pressed);
        self.set_opening(held);
    }

    /// TRAY-21: hide the radio marks while `held` make a click on one open
    /// the browser. Only a class: the menu is not rebuilt, so a submenu stays
    /// open.
    fn set_opening(&self, held: gdk::ModifierType) {
        let held = gdk_keys::held(held);
        if self
            .view
            .borrow()
            .as_ref()
            .is_some_and(|view| view.opens(held))
        {
            self.popover.add_css_class(OPENING);
        } else {
            self.popover.remove_css_class(OPENING);
        }
    }

    /// The modifiers the keyboard holds as far as GDK knows; none when it
    /// cannot tell (no keyboard, or on Wayland before the client had focus).
    fn held(&self) -> gdk::ModifierType {
        WidgetExt::display(&self.window)
            .default_seat()
            .and_then(|seat| seat.keyboard())
            .map_or(gdk::ModifierType::empty(), |keyboard| {
                keyboard.modifier_state()
            })
    }

    /// Choose the row that `keyval` with `modifiers` held is the key of, and
    /// return whether it was activated (KEY-51). A key never opens a browser
    /// (TRAY-20), so the row is chosen with nothing held.
    fn accelerator(&self, keyval: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        let Some(text) = keyval.to_unicode().map(String::from) else {
            return false;
        };
        let held = gdk_keys::held(modifiers);
        let id = self
            .view
            .borrow()
            .as_ref()
            .and_then(|view| view.accelerator(&text, held).map(str::to_owned));
        id.is_some_and(|id| self.activate(&id, gdk::ModifierType::empty()))
    }

    /// A row's action `name` ran: choose the row with what the input that
    /// ran it held.
    fn activate_action(&self, name: &str) {
        let id = self.ids.borrow().get(name).cloned();
        if let Some(id) = id {
            self.activate(&id, self.input.get());
        }
    }

    /// Send row `id`, chosen with `modifiers` held, to the service and close;
    /// false when it cannot be chosen. Quit is the host's own `app.quit`, which
    /// waits for the writes of every window first (KEY-50).
    fn activate(&self, id: &str, modifiers: gdk::ModifierType) -> bool {
        let selectable = self
            .view
            .borrow()
            .as_ref()
            .is_some_and(|view| view.is_selectable(id));
        if !selectable {
            return false;
        }
        self.popover.popdown();
        if id == ids::QUIT {
            if let Err(error) = self.window.activate_action("app.quit", None) {
                tracing::warn!(%error, "cannot quit from the tray menu");
            }
            return true;
        }
        let id = id.to_owned();
        let held = gdk_keys::held(modifiers);
        service::request(
            move |proxy| async move { wye_ui_model::tray_menu::activate(&proxy, &id, held).await },
            |result| {
                if let Err(error) = result {
                    tracing::warn!(%error, "the service did not run the menu item");
                }
            },
        );
        true
    }
}

/// Checks that need a display; `widgets::gtk_tests` runs them.
#[cfg(test)]
pub(crate) mod gtk_checks {
    use std::time::Duration;

    use wye_api::json;
    use wye_api::tray::TrayMenu as Menu;
    use wye_ui_model::route::{Delivery, UiCommand};

    use super::*;
    use crate::delivery::{self, SHOW_DEADLINE};
    use crate::surface::Surface;

    /// TRAY-08: a second toggle that closes the popup before it mapped leaves
    /// both calls of `app`'s popup answered as done, so the service opens no
    /// menu elsewhere.
    pub(crate) fn tray_08_a_close_before_the_map_answers_the_opening(app: &adw::Application) {
        let runtime = crate::service::new_runtime().expect("a runtime");
        let (outbox, mut inbox) = delivery::channel();
        let tray = TrayMenu::new(app);
        let menu_json = json::encode(&Menu::default()).expect("a menu");
        let mut toggle = || {
            let outbox = outbox.clone();
            let command = UiCommand::ShowMenu {
                menu_json: menu_json.clone(),
            };
            let call = runtime.spawn(async move { outbox.show(command, SHOW_DEADLINE).await });
            inbox
                .blocking_recv()
                .expect("queued")
                .open(|delivery, reply| match delivery {
                    Delivery::Route(route) => tray.deliver(route, reply),
                    Delivery::Quit => panic!("not asked to quit"),
                });
            call
        };
        let calls = [toggle(), toggle()];
        let end = Instant::now() + SHOW_DEADLINE + Duration::from_secs(2);
        while calls.iter().any(|call| !call.is_finished()) {
            assert!(Instant::now() < end, "a toggle was never answered");
            while gtk::glib::MainContext::default().iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
        for call in calls {
            assert_eq!(runtime.block_on(call).expect("the call"), Ok(()));
        }
        assert!(!tray.inner.window.is_visible(), "closed");
    }

    /// TRAY-08: the popup of `app` that a toggle closed stays closed when the
    /// answer to that toggle is lost.
    pub(crate) fn tray_08_a_close_whose_reply_is_lost_stays_closed(app: &adw::Application) {
        let tray = TrayMenu::new(app);
        let route = Route {
            surface: Surface::TrayMenu,
            action: Action::Toggle,
            key: String::new(),
            argument: json::encode(&Menu::default()).expect("a menu"),
        };
        tray.deliver(&route, Reply::default());
        assert!(tray.inner.window.is_visible(), "opened");
        tray.deliver(&route, Reply::unheard());
        while gtk::glib::MainContext::default().iteration(false) {}
        assert!(!tray.inner.window.is_visible(), "closed, once");
    }

    /// KEY-50: Quit in the popup of `app` runs the host's own quit, which waits
    /// for the writes of every window, and closes the popup.
    pub(crate) fn key_50_quit_takes_the_hosts_own_quit(app: &adw::Application) {
        let asked = Rc::new(Cell::new(false));
        let quit = gio::SimpleAction::new("quit", None);
        let seen = Rc::clone(&asked);
        quit.connect_activate(move |_, _| seen.set(true));
        app.add_action(&quit);
        let tray = TrayMenu::new(app);
        let menu = r#"{"items": [{"id": "quit", "kind": "action", "label": "Quit Wye"}]}"#;
        tray.act(Action::Toggle, "", menu).expect("a menu");
        assert!(tray.inner.activate("quit", gdk::ModifierType::empty()));
        assert!(asked.get());
        app.remove_action("quit");
    }
}
