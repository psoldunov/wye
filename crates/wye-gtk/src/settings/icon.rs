//! Icons as [`crate::widgets::icon::image`] draws them (TGT-03, SHOWN-03): a
//! theme name or an absolute path, both as the service reports them.

use wye_ui_model::icons::Icons;

pub const ICONS: Icons = Icons {
    picker: "view-list-bullet-symbolic",
    file: str::to_owned,
};

/// Whether `source` names a file rather than a theme icon.
#[must_use]
pub fn is_file(source: &str) -> bool {
    source.starts_with('/')
}
