//! The Settings window (03-settings-window.md).
//!
//! What the pages show and what a control changes is `wye_ui_model::settings`.
//!
//! - [`icon`]: target icons as names or paths.
//! - [`request`]: what a `ShowWindow` asks of this window.
//! - [`store`]: [`store::SettingsStore`], the window's data and the one way
//!   to change it; every page shares it.
//! - [`window`]: the window frame, switcher, banners and shortcuts.
//! - [`pages`]: the seven pages.
//! - [`sheets`]: sheets more than one page opens (the app chooser).

pub mod icon;
pub mod pages;
pub mod request;
pub mod sheets;
pub mod store;
pub mod window;

use std::cell::OnceCell;
use std::rc::Rc;

use gtk::glib;

use crate::app::{Presenter, report_write_failure};
use window::SettingsWindow;

/// The Settings surface: one window, created on first use (SET-04).
#[derive(Debug)]
pub struct Settings {
    app: adw::Application,
    window: OnceCell<Rc<SettingsWindow>>,
}

impl Settings {
    /// The surface for `app`; nothing is built until it is shown.
    #[must_use]
    pub fn new(app: &adw::Application) -> Self {
        Self {
            app: app.clone(),
            window: OnceCell::new(),
        }
    }
}

impl Presenter for Settings {
    /// Show Settings for the window `key` and `argument` supplied by the host.
    fn present(&self, key: &str, argument: &str) {
        self.window
            .get_or_init(|| SettingsWindow::new(&self.app))
            .handle(key, argument);
    }

    /// Freeze Settings controls and store edits before the quit drains begin.
    fn freeze_edits_for_quit(&self) {
        if let Some(window) = self.window.get() {
            window.freeze_edits_for_quit();
        }
    }

    /// Call `quit` once Settings writes settle and any refusal is acknowledged.
    fn before_quit(&self, quit: Box<dyn FnOnce()>) {
        let Some(window) = self.window.get() else {
            quit();
            return;
        };
        let store = window.store().clone();
        glib::spawn_future_local(async move {
            if let Some(error) = store.drain_for_quit().await {
                report_write_failure("Settings changes", &error.sentence(), "Quit", quit);
            } else {
                quit();
            }
        });
    }
}
