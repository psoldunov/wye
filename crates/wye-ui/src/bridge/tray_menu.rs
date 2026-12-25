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
use wye_core::keys::Modifiers;
use wye_ui_model::tray_menu::{MenuView, activate};

use crate::json_text::json_text;
use crate::picker::keys;
use crate::service;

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
            move |proxy| async move { activate(&proxy, &id, held).await },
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
