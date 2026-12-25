//! The transform script editor (16-script-editor.md, SCR-01 to SCR-10): one
//! window for the global script and each rule's, with a `GtkSourceView` code
//! area (SCR-02), a Test group that runs the script on a link as the user
//! types (SCR-04), the Reference beside the code (SCR-06), a reload offer
//! when the file changes on disk (SCR-08) and a question before unsaved
//! changes are closed away (SCR-10).
//!
//! One instance (SET-04): showing it again raises it and opens the script the
//! argument names. The argument is a scope (`global`, `rule:<id>`) as the
//! service sends it, or JSON `{"scope", "ruleName", "fixture"}` from the rule
//! editor and the self-test.
//!
//! What the editor opens, saves and shows is `wye_ui_model::script_editor`.
//!
//! Here: [`frame`] (the window), [`code`] (the code area), [`indenter`]
//! (`GtkSourceView`'s auto-indent with the model's rule), [`test_group`] (the
//! Test rows), [`reference`] (the API and examples), [`unsaved`] (the SCR-10
//! question), [`pending`] (which load is awaited and whether a change on
//! disk is unread), [`controller`] (the state and the service calls).
//!
//! The self-test's fixture keys `edit` (type over the loaded source),
//! `reference` (show the Reference) and `confirmClose` (close, to show the
//! SCR-10 question) are read by [`controller`].
//!
//! KDE counterpart: crates/wye-ui/qml/script/, crates/wye-ui/src/bridge/script_editor.rs.

mod calls;
mod code;
mod controller;
#[cfg(test)]
pub(crate) use controller::gtk_checks as stop_checks;
mod frame;
mod indenter;
mod palette;
mod pending;
mod reference;
mod test_group;
mod unsaved;

use std::cell::OnceCell;
use std::rc::Rc;

use crate::app::Presenter;
use controller::Controller;

/// The script editor surface.
#[derive(Debug)]
pub struct ScriptEditor {
    app: adw::Application,
    controller: OnceCell<Rc<Controller>>,
}

impl ScriptEditor {
    /// The surface; the window is built when first shown.
    #[must_use]
    pub fn new(app: &adw::Application) -> Self {
        Self {
            app: app.clone(),
            controller: OnceCell::new(),
        }
    }
}

impl Presenter for ScriptEditor {
    fn present(&self, _key: &str, argument: &str) {
        let controller = self.controller.get_or_init(|| Controller::new(&self.app));
        controller.show(argument);
    }

    /// Take no more typing: a quit this editor agreed to is draining the
    /// other windows (SCR-10).
    fn freeze_edits_for_quit(&self) {
        if let Some(controller) = self.controller.get() {
            controller.freeze();
        }
    }

    /// Call `quit` once there is nothing unsaved to ask about (SCR-10).
    fn before_quit(&self, quit: Box<dyn FnOnce()>) {
        match self.controller.get() {
            Some(controller) => controller.before_quit(quit),
            None => quit(),
        }
    }

    /// As [`Self::before_quit`] for a service manager's stop: the question
    /// offers no way back to the editor (SCR-10).
    fn before_stop(&self, quit: Box<dyn FnOnce()>) {
        match self.controller.get() {
            Some(controller) => controller.before_stop(quit),
            None => quit(),
        }
    }
}
