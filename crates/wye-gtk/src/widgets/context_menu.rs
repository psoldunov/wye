//! The context menu of a list row (DLG-HIS-03, RUL-04): [`popup_at`] opens a
//! row's menu where it was clicked.

use adw::prelude::*;
use gtk::{gdk, gio, glib};

/// Open `model` as a menu at `x`, `y` of `row` (row coordinates).
///
/// The popover is a child of `row` only while it is open: one left on a row
/// would outlive the list's rebuilds. GTK runs an item's action as the menu
/// closes, and that action can rebuild the list and drop `row`. A row finalized
/// with its popover still attached leaves the popover a dangling parent, and
/// unparenting it then crashes GTK, so `row` is kept until the popover has
/// left it.
pub fn popup_at(row: &impl IsA<gtk::Widget>, model: &impl IsA<gio::MenuModel>, x: f64, y: f64) {
    let popover = gtk::PopoverMenu::from_model(Some(model));
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_parent(row);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a position inside a row is far below i32::MAX"
    )]
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.connect_closed(|popover| {
        let (popover, row) = (popover.clone(), popover.parent());
        glib::idle_add_local_once(move || {
            popover.unparent();
            drop(row);
        });
    });
    popover.popup();
}
