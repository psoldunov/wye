//! The tray-menu popup's model (TRAY-08, spec decision #14): what the
//! service's `PickerHost1.ShowMenu` sends, turned into rows.
//!
//! The payload is the `Tray` JSON (`wye_api::tray::TrayMenu`) plus an
//! optional `placement` (the pointer, as for the picker). The popup shows
//! the same items as the tray: headers, radio items, actions, separators and
//! nested submenus (TRAY-15: More, then Recent Links). What keys and held
//! modifiers do comes with the menu (TRAY-13, TRAY-20, KEY-51). Choosing an
//! item sends its ID back to the service's tray dispatcher (`ActivateTrayItem`, or
//! `ActivateTrayItemHeld` from a host that read the click's modifiers).

mod activate;
pub use activate::activate;

use serde::{Deserialize, Serialize};
use wye_api::picker::Placement;
use wye_api::tray::{TrayItem, TrayItemKind, TrayMenu};
use wye_core::keybinding::{KeyBinding, canonical_key};
use wye_core::{Modifier, Modifiers};

/// What `ShowMenu` carries.
#[derive(Debug, Deserialize)]
struct Payload {
    #[serde(flatten)]
    menu: TrayMenu,
    #[serde(default)]
    placement: Option<Placement>,
}

/// The popup's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuView {
    /// The top-level rows, in order.
    pub rows: Vec<Row>,
    /// Where the pointer is; centred when `None`.
    pub placement: Option<Placement>,
    /// Holding one of these while choosing a radio row opens it.
    open_modifiers: Modifiers,
}

/// One row.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags a host draws from, not a state machine"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: String,
    /// `action`, `header`, `radio`, `separator` or `submenu`.
    pub kind: &'static str,
    pub label: String,
    /// Icon theme name or path; empty for none.
    pub icon: String,
    /// Shortcut shown on the right (TRAY-13); empty for none.
    pub shortcut: String,
    /// The keys that choose the row (see [`MenuView::accelerator`]).
    #[serde(skip)]
    pub chord: Option<KeyBinding>,
    pub enabled: bool,
    pub checked: bool,
    /// Whether the row can be chosen: an enabled action or radio item.
    pub selectable: bool,
    /// Whether the row opens a submenu: an enabled submenu with entries.
    pub opens: bool,
    pub children: Vec<Row>,
}

/// Why a payload cannot be shown.
#[derive(Debug, thiserror::Error)]
#[error("the tray menu cannot be read: {0}")]
pub struct MenuError(#[from] serde_json::Error);

impl MenuView {
    /// Read a `ShowMenu` payload.
    ///
    /// # Errors
    ///
    /// [`MenuError`] when it is not a tray menu.
    pub fn parse(json: &str) -> Result<Self, MenuError> {
        let payload: Payload = serde_json::from_str(json)?;
        Ok(Self {
            rows: payload.menu.items.iter().map(row).collect(),
            placement: payload.placement,
            open_modifiers: Modifiers::from_slice(
                &payload
                    .menu
                    .open_modifiers
                    .iter()
                    .filter_map(|name| name.parse().ok())
                    .collect::<Vec<Modifier>>(),
            ),
        })
    }

    /// The top-level row chosen by the key that types `text` while `held`
    /// are held (TRAY-13, KEY-51). Ctrl, Alt and Super must be exactly the
    /// row's chord's; Shift does not count, since a layout may need it to
    /// type the key.
    #[must_use]
    pub fn accelerator(&self, text: &str, held: Modifiers) -> Option<&str> {
        let key = canonical_key(text).ok()?;
        self.rows
            .iter()
            .filter(|row| row.selectable)
            .find(|row| {
                row.chord.as_ref().is_some_and(|chord| {
                    chord.key() == key
                        && [Modifier::Ctrl, Modifier::Alt, Modifier::Super]
                            .into_iter()
                            .all(|m| held.contains(m) == chord.modifiers().contains(m))
                })
            })
            .map(|row| row.id.as_str())
    }

    /// Whether choosing a radio row by click, Enter or Space while `held` are
    /// held opens it rather than selects it (TRAY-20), so the radio marks
    /// hide (TRAY-21).
    #[must_use]
    pub fn opens(&self, held: Modifiers) -> bool {
        held.iter()
            .any(|modifier| self.open_modifiers.contains(modifier))
    }

    /// Whether `id` is a row that can be chosen, at any depth.
    #[must_use]
    pub fn is_selectable(&self, id: &str) -> bool {
        find(&self.rows, id).is_some_and(|row| row.selectable)
    }
}

fn find<'a>(rows: &'a [Row], id: &str) -> Option<&'a Row> {
    rows.iter().find_map(|row| {
        if row.id == id {
            Some(row)
        } else {
            find(&row.children, id)
        }
    })
}

fn row(item: &TrayItem) -> Row {
    let selectable =
        item.enabled && matches!(item.kind, TrayItemKind::Action | TrayItemKind::Radio);
    let children: Vec<Row> = item.children.iter().map(row).collect();
    Row {
        id: item.id.clone(),
        kind: item.kind.as_str(),
        label: item.label.clone(),
        icon: item.icon.clone().unwrap_or_default(),
        shortcut: item.shortcut.clone().unwrap_or_default(),
        chord: item.chord.as_deref().and_then(|chord| chord.parse().ok()),
        enabled: item.enabled,
        checked: item.checked,
        selectable,
        opens: item.enabled && item.kind == TrayItemKind::Submenu && !children.is_empty(),
        children,
    }
}

#[cfg(test)]
mod tests;
