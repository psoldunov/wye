//! What the About dialog says aboutWye itself (DLG-ABT-01).
//! What both hosts say is in `wye_ui_model::about`.

pub use wye_ui_model::about::{COPYRIGHT, DESCRIPTION, HOMEPAGE, ISSUE_TRACKER, UI_VERSION};

/// The desktop entry's ID, which is also the application's icon name (the
/// `GResource` carries it too, `data/resources.gresource.xml`).
pub const APP_ICON: &str = "dev.soldunov.wye";
/// Who wrote it.
pub const AUTHOR: &str = "Philipp Soldunov";
/// The author's page.
pub const AUTHOR_URL: &str = "https://github.com/psoldunov";
/// The toolkits this host is built with, as `AdwAboutDialog` credits
/// (`Name URL`).
pub const CREDITS: [&str; 2] = [
    "GTK https://www.gtk.org/",
    "libadwaita https://gnome.pages.gitlab.gnome.org/libadwaita/",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_the_desktop_entry() {
        let resources = include_str!("../../data/resources.gresource.xml");
        assert!(resources.contains(&format!("{APP_ICON}.svg")));
    }
}
