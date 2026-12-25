//! The picker's model (PICK-03 to PICK-14, PICK-21 to PICK-33, KEY-10 to
//! KEY-13, KEY-22): what to draw and what each key does, from the
//! configuration and the discovered targets. The interface only renders it
//! and forwards input.

use serde::Serialize;

use crate::config::{Config, IconSize};
use crate::target::Target;
use crate::target_menu::{
    Badge, ShownTarget, TargetCatalog, TargetInfo, TargetMenu, shown_targets,
};

mod hotkeys;
mod keymap;
mod modes;

pub use hotkeys::{Hotkey, MAX_NUMBERED, assign as assign_hotkeys};
pub use keymap::{BindingProblem, KeyOutcome, PickerAction, PickerKeymap, select};
pub use modes::{Choice, HeldActions, OpenMode, TileMenuEntry, choosable, choose, tile_menu};

/// Tiles per row before the row wraps (PICK-13).
pub const TILES_PER_ROW: usize = 8;

/// Pixel sizes for an icon size (the metrics table of 02-picker.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TileMetrics {
    pub icon: u16,
    pub pitch: u16,
    pub badge: u16,
}

impl TileMetrics {
    /// PICK-11.
    #[must_use]
    pub const fn for_size(size: IconSize) -> Self {
        match size {
            IconSize::Small => Self {
                icon: 24,
                pitch: 36,
                badge: 14,
            },
            IconSize::Medium => Self {
                icon: 32,
                pitch: 48,
                badge: 18,
            },
            IconSize::Large => Self {
                icon: 40,
                pitch: 60,
                badge: 24,
            },
        }
    }
}

/// One tile (PICK-04): hotkey, icon, name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub info: TargetInfo,
    /// The name under the icon (PICK-05).
    pub name: String,
    pub hotkey: Option<Hotkey>,
    /// The profile badge, only when PKS-04 is on.
    pub badge: Option<Badge>,
}

/// The source app shown in the URL line (PICK-09).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLabel {
    pub name: String,
    pub icon: Option<String>,
}

/// The tiles and overflow menu the picker offers.
#[derive(Debug, Clone)]
pub struct PickerModel {
    pub tiles: Vec<Tile>,
    /// **Open In** › of the "⋯" menu: every known target that is not a tile
    /// (PICK-08, PICK-28), grouped like the target menu.
    pub overflow: TargetMenu,
}

impl PickerModel {
    /// Builds the tiles and overflow menu from `config` and `catalog` (PICK-03 to PICK-13).
    #[must_use]
    pub fn new(config: &Config, catalog: &TargetCatalog) -> Self {
        let settings = &config.picker;
        let shown = shown_targets(config, catalog);
        let keymap = PickerKeymap::new(&settings.keys);
        let hotkeys = assign_hotkeys(settings.hotkeys, &shown, &keymap);
        let tiles: Vec<Tile> = shown
            .into_iter()
            .zip(hotkeys)
            .map(|(target, hotkey)| tile(target, hotkey, settings.show_profile_badge))
            .collect();
        let on_tiles: Vec<Target> = tiles.iter().map(|t| t.info.target.clone()).collect();
        Self {
            overflow: TargetMenu::build(catalog, &on_tiles),
            tiles,
        }
    }
}

fn tile(shown: ShownTarget, hotkey: Option<Hotkey>, show_badge: bool) -> Tile {
    Tile {
        name: shown.info.long_name.clone(),
        badge: shown.info.badge.clone().filter(|_| show_badge),
        info: shown.info,
        hotkey,
    }
}

#[cfg(test)]
mod tests;
