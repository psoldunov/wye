//! The menu a list row opens at the pointer (RUL-04, DLG-HIS-03).

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// Pop `menu` up at (`x`, `y`) of `row`, in the row's coordinates. The
/// popover is a child of the row only while open: one left on a row would
/// outlive the list's rebuilds.
///
/// # Remarks
///
/// GTK runs the item's action as the menu closes, and an action that changes
/// the list rebuilds it and drops this row. The row is kept until the popover
/// has left it: a row finalized with its popover still attached leaves the
/// popover a dangling parent, and unparenting it then crashes GTK.
pub fn popup_at(row: &impl IsA<gtk::Widget>, menu: &impl IsA<gio::MenuModel>, x: f64, y: f64) {
    let popover = gtk::PopoverMenu::from_model(Some(menu));
    popover.set_parent(row);
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a pointer position inside a row, far inside i32"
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
