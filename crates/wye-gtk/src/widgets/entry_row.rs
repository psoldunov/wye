//! BLK-07 Text entry row: a plain `AdwEntryRow`, the row whose title moves
//! above the text while it is edited ("Name").
//!
//! API:
//! - [`focus_when_shown`]`(dialog, row, position)`: give an `AdwEntryRow`
//!   in a dialog the focus once the dialog is on screen, the caret at
//!   `position` (-1: the end) and nothing selected.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

/// Focus `row` once `dialog` is on screen, the caret at `position` (-1 for
/// the end), without selecting its text, as KDE places the caret. Focusing
/// an entry selects all of it, and the dialog grabs its focus again as it
/// maps and as its window becomes active (on Wayland, after the compositor
/// configured it), so every focus the row gets is placed that way until the
/// user first presses a key or clicks in it; from then on the row behaves
/// as any entry does.
pub fn focus_when_shown(dialog: &adw::Dialog, row: &adw::EntryRow, position: i32) {
    let Some(text) = row.delegate().and_downcast::<gtk::Text>() else {
        dialog.set_focus(Some(row));
        return;
    };
    let placing = Rc::new(std::cell::Cell::new(true));
    let place = glib::clone!(
        #[weak]
        text,
        move || {
            text.select_region(position, position);
            text.set_position(position);
        }
    );
    let place = Rc::new(place);
    text.connect_has_focus_notify(glib::clone!(
        #[strong]
        placing,
        #[strong]
        place,
        move |text| {
            if placing.get() && text.has_focus() {
                // After the grab's own select-all.
                let place = Rc::clone(&place);
                glib::idle_add_local_once(move || place());
            }
        }
    ));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[strong]
        placing,
        move |_, _, _, _| {
            placing.set(false);
            glib::Propagation::Proceed
        }
    ));
    text.add_controller(keys);
    let click = gtk::GestureClick::new();
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    click.connect_pressed(move |_, _, _, _| placing.set(false));
    text.add_controller(click);
    dialog.set_focus(Some(&text));
    place();
}
