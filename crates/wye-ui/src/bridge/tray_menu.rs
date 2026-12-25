//! `TrayMenuBackend`: the Rust side of the tray-menu popup (TRAY-08,
//! 01-tray-menu.md). It reads what `PickerHost1.ShowMenu` sent
//! ([`wye_ui_model::tray_menu::MenuView`]), exposes the rows and the pointer to QML,
//! and sends the chosen item to the service with the modifiers its click or
//! key press carried (`ActivateTrayItemHeld`, TRAY-20).
//!
//! Used from `qml/traymenu/`.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(QString, rows)]
        #[qproperty(bool, placed)]
        #[qproperty(QString, placement_output, cxx_name = "placementOutput")]
        #[qproperty(i32, placement_x, cxx_name = "placementX")]
        #[qproperty(i32, placement_y, cxx_name = "placementY")]
        type TrayMenuBackend = super::TrayMenuBackendRust;

        /// Show the `ShowMenu` payload `json`; false when it cannot be read.
        #[qinvokable]
        fn load(self: Pin<&mut Self>, json: &QString) -> bool;

        /// The ID of the top-level item chosen by a key that types `text`
        /// with no Ctrl, Alt or Super held (KEY-51); empty when none.
        #[qinvokable]
        fn accelerator(self: &Self, text: &QString) -> QString;

        /// Whether the `Qt::KeyboardModifiers` bits `modifiers` make a
        /// choice of a radio item open it (TRAY-20, TRAY-21).
        #[qinvokable]
        fn opens(self: &Self, modifiers: i32) -> bool;

        /// Send the chosen item to the service with the
        /// `Qt::KeyboardModifiers` bits `modifiers` of the click or key press
        /// that chose it (TRAY-20); false when `id` cannot be chosen.
        #[qinvokable]
        fn activate(self: Pin<&mut Self>, id: &QString, modifiers: i32) -> bool;
    }

    impl cxx_qt::Threading for TrayMenuBackend {}
}

use core::pin::Pin;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use wye_api::Error;
use wye_api::proxy::Wye1Proxy;
use wye_core::keys::{Modifier, Modifiers};
use wye_ui_model::picker::keys;
use wye_ui_model::tray_menu::MenuView;
use zbus::DBusError as _;

use crate::json_text::json_text;
use crate::service;

/// What a service answers for a member it does not have.
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";

/// The properties' values and the menu shown.
#[derive(Default)]
pub struct TrayMenuBackendRust {
    rows: QString,
    placed: bool,
    placement_output: QString,
    placement_x: i32,
    placement_y: i32,
    view: Option<MenuView>,
}

impl qobject::TrayMenuBackend {
    /// See the bridge declaration.
    pub fn load(mut self: Pin<&mut Self>, json: &QString) -> bool {
        let view = match MenuView::parse(&json.to_string()) {
            Ok(view) => view,
            Err(error) => {
                tracing::warn!(%error, "cannot show the tray menu");
                return false;
            }
        };
        let (output, x, y) = view
            .placement
            .clone()
            .map_or((String::new(), 0, 0), |at| (at.output, at.x, at.y));
        self.as_mut().set_placed(view.placement.is_some());
        self.as_mut()
            .set_placement_output(QString::from(output.as_str()));
        self.as_mut().set_placement_x(x);
        self.as_mut().set_placement_y(y);
        self.as_mut()
            .set_rows(QString::from(json_text(&view.rows).as_str()));
        self.rust_mut().get_mut().view = Some(view);
        true
    }

    /// See the bridge declaration.
    pub fn accelerator(&self, text: &QString) -> QString {
        let text = text.to_string();
        let id = self
            .rust()
            .view
            .as_ref()
            .and_then(|view| view.accelerator(&text, Modifiers::NONE))
            .unwrap_or_default();
        QString::from(id)
    }

    /// See the bridge declaration.
    pub fn opens(&self, modifiers: i32) -> bool {
        let held = held_from_bits(modifiers);
        self.rust()
            .view
            .as_ref()
            .is_some_and(|view| view.opens(held))
    }

    /// See the bridge declaration.
    pub fn activate(self: Pin<&mut Self>, id: &QString, modifiers: i32) -> bool {
        let id = id.to_string();
        let selectable = self
            .rust()
            .view
            .as_ref()
            .is_some_and(|view| view.is_selectable(&id));
        if !selectable {
            return false;
        }
        let held = held_from_bits(modifiers);
        service::request(
            self.qt_thread(),
            move |proxy| async move { activate_item(&proxy, &id, held).await },
            |_backend, result| {
                if let Err(error) = result {
                    tracing::warn!(%error, "the service did not run the menu item");
                }
            },
        );
        true
    }
}

/// The modifiers the `Qt::KeyboardModifiers` bits `modifiers` hold.
fn held_from_bits(modifiers: i32) -> Modifiers {
    keys::modifiers(u32::try_from(modifiers).unwrap_or_default())
}

/// Run the tray item `id` on `proxy` with the modifiers `held` on the click
/// or key press that chose it (TRAY-20). `ActivateTrayItemHeld` takes an
/// empty set as "none held", so the service never probes for a key released
/// since; a service too old to have it gets `ActivateTrayItem`.
///
/// # Errors
///
/// The service's error for the call that was made.
async fn activate_item(proxy: &Wye1Proxy<'_>, id: &str, held: Modifiers) -> Result<(), Error> {
    let names: Vec<&str> = held.iter().map(Modifier::name).collect();
    match proxy.activate_tray_item_held(id, &names).await {
        Err(error) if error.name().as_str() == UNKNOWN_METHOD => proxy.activate_tray_item(id).await,
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use wye_api::names::{BUS_NAME, OBJECT_PATH};
    use wye_ui_model::test_support::bus::PrivateBus;

    use super::*;

    /// The calls a fake service received, in order.
    type Calls = Arc<Mutex<Vec<String>>>;

    /// A service with both tray calls.
    struct Current(Calls);

    #[zbus::interface(name = "dev.soldunov.wye1")]
    impl Current {
        /// Records the plain call for `id`.
        fn activate_tray_item(&self, id: &str) {
            self.0.lock().expect("lock").push(format!("plain {id}"));
        }

        /// Records the call for `id` with the modifier names `held`.
        #[allow(
            clippy::needless_pass_by_value,
            reason = "zbus hands an array argument over by value"
        )]
        fn activate_tray_item_held(&self, id: &str, held: Vec<String>) {
            let call = format!("held {id} [{}]", held.join(","));
            self.0.lock().expect("lock").push(call);
        }
    }

    /// A service from before `ActivateTrayItemHeld`.
    struct Older(Calls);

    #[zbus::interface(name = "dev.soldunov.wye1")]
    impl Older {
        /// Records the plain call for `id`.
        fn activate_tray_item(&self, id: &str) {
            self.0.lock().expect("lock").push(format!("plain {id}"));
        }
    }

    /// Serve `service` on `bus` and choose `id` with `held` through it;
    /// `None` when the bus cannot be set up.
    async fn choose<I>(bus: &PrivateBus, service: I, id: &str, held: Modifiers) -> Option<()>
    where
        I: zbus::object_server::Interface,
    {
        let _service = bus
            .builder()
            .name(BUS_NAME)
            .ok()?
            .serve_at(OBJECT_PATH, service)
            .ok()?
            .build()
            .await
            .ok()?;
        let client = bus.builder().build().await.ok()?;
        let proxy = Wye1Proxy::new(&client).await.ok()?;
        activate_item(&proxy, id, held).await.expect("activated");
        Some(())
    }

    #[tokio::test]
    async fn tray_20_a_chosen_item_carries_the_modifiers_of_its_click() {
        let ctrl = Modifiers::from_slice(&[Modifier::Ctrl]);
        for (held, expected) in [
            (ctrl, "held primary:picker [Ctrl]"),
            (Modifiers::NONE, "held primary:picker []"),
        ] {
            let bus = PrivateBus::start();
            let calls = Calls::default();
            choose(&bus, Current(Arc::clone(&calls)), "primary:picker", held)
                .await
                .expect("bus");
            assert_eq!(*calls.lock().expect("lock"), [expected]);
        }
    }

    #[tokio::test]
    async fn tray_20_an_older_service_gets_the_plain_call() {
        let bus = PrivateBus::start();
        let calls = Calls::default();
        let held = Modifiers::from_slice(&[Modifier::Shift]);
        choose(&bus, Older(Arc::clone(&calls)), "settings", held)
            .await
            .expect("bus");
        assert_eq!(*calls.lock().expect("lock"), ["plain settings"]);
    }
}
