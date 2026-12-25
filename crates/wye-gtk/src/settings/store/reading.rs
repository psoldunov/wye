//! What the pages read beyond plain values: help texts (BLK-08),
//! dismissed callouts (BLK-09), the target menus (TGT-01, TGT-02).

use serde_json::Value;
use wye_ui_model::settings::help;
use wye_ui_model::settings::menu::{self, Row, Surface};

use super::SettingsStore;
use crate::settings::icon::ICONS;

impl SettingsStore {
    /// The help popover text for `id` (BLK-08, 19-help-texts.md); empty for
    /// an unknown ID.
    #[must_use]
    pub fn help_text(&self, id: &str) -> String {
        self.with_snapshot(|snapshot| help::text(snapshot, id))
    }

    /// Whether the user dismissed callout `id` (BLK-09).
    #[must_use]
    pub fn callout_dismissed(&self, id: &str) -> bool {
        self.with_snapshot(|snapshot| snapshot.callout_dismissed(id))
    }

    /// The target menu's rows for `surface`, with `current` checked (TGT-02);
    /// `service` is the mapped web service on the Apps page, else empty.
    #[must_use]
    pub fn target_menu(&self, surface: Surface, current: &Value, service: &str) -> Vec<Row> {
        self.with_snapshot(|s| menu::rows(s, surface, current, service, ICONS))
    }

    /// The row the closed target popup shows for `current` (TGT-01).
    #[must_use]
    pub fn target_label(&self, surface: Surface, current: &Value, service: &str) -> Row {
        self.with_snapshot(|s| menu::label(s, surface, current, service, ICONS))
    }
}
