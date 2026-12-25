//! The picker's state and what each input does (PICK-20 to PICK-33,
//! KEY-13, KEY-22). Pure: every transition returns a new state and an
//! [`Effect`] the host carries out.

use wye_api::picker::{PickerChoice, PickerMenuEntry};
use wye_core::Modifiers;
use wye_core::keybinding::KeyEvent;
use wye_core::picker::{KeyOutcome, OpenMode, PickerAction, select};

use super::view::{Entry, PickerView};

/// The chosen target, ready for `PickerChose` (PIPE-13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceOut {
    /// The target in configuration JSON; a private window is already the
    /// private target (KEY-13).
    pub target: String,
    pub background: bool,
    pub new_window: bool,
    /// The app to ask an activation token for (PICK-29), without
    /// `.desktop`; empty when unknown.
    pub app_id: String,
}

/// What the host does after an input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// The input changed only the state (or nothing) but was handled.
    None,
    /// The input is not the picker's; let it through.
    Ignored,
    /// Open the link in a target (PICK-20, PICK-21, PICK-32, PICK-33).
    Choose(ChoiceOut),
    /// Close without opening the link (PICK-23).
    Cancel,
    /// Copy the link and close (KEY-22).
    CopyLink,
    /// Close and open the rule editor pre-filled (PICK-31).
    CreateRule,
    /// Open the "⋯" menu (KEY-22 "Show more targets").
    ShowMore,
    /// Make a target the primary browser (PICK-30); the picker stays open.
    MakePrimary(String),
}

/// The picker showing one request.
#[derive(Debug, Clone)]
pub struct PickerState {
    pub view: PickerView,
    /// The selected tile (PICK-07); the first when the picker opens
    /// (PICK-24).
    pub selected: usize,
    /// Modifiers held now (KEY-13).
    pub held: Modifiers,
}

impl PickerState {
    #[must_use]
    pub fn new(view: PickerView) -> Self {
        Self {
            held: view.held,
            selected: 0,
            view,
        }
    }

    /// The way of opening the held modifiers select (KEY-13).
    #[must_use]
    pub const fn mode(&self) -> Option<OpenMode> {
        self.view.keymap.mode_for(self.held)
    }

    /// The hint line while a held-modifier action is active (PICK-14).
    pub fn hint(&self) -> &str {
        self.mode()
            .and_then(|mode| self.view.mode_hints.get(mode.name()))
            .map_or("", String::as_str)
    }

    /// For each tile, whether it cannot open the held way (PICK-14).
    #[must_use]
    pub fn dimmed(&self) -> Vec<bool> {
        let mode = self.mode();
        self.view
            .tiles
            .iter()
            .map(|tile| mode.is_some_and(|mode| !tile.modes.contains_key(mode.name())))
            .collect()
    }

    /// The modifiers held changed.
    #[must_use]
    pub fn with_held(self, held: Modifiers) -> Self {
        Self { held, ..self }
    }

    /// The pointer is over tile `index` (PICK-22).
    #[must_use]
    pub fn hover(self, index: usize) -> Self {
        if index < self.view.tiles.len() {
            Self {
                selected: index,
                ..self
            }
        } else {
            self
        }
    }

    /// A key press (PICK-21, PICK-22, KEY-13, KEY-22).
    ///
    /// Every key event says what is held now, so it replaces the modifiers
    /// the request reported: a modifier released before the picker had the
    /// keyboard sends no release event of its own (KEY-13).
    #[must_use]
    pub fn key(self, press: &KeyEvent) -> (Self, Effect) {
        let state = self.with_held(press.modifiers);
        let outcome = state.view.keymap.dispatch(press, &state.view.hotkeys());
        match outcome {
            KeyOutcome::Ignored => (state, Effect::Ignored),
            KeyOutcome::Hotkey { index, mode } => {
                let effect = state.choose(index, mode);
                (state, effect)
            }
            KeyOutcome::Action { action, mode } => state.action(action, mode),
        }
    }

    /// Applies a keymap `action` and any opening `mode` to this state.
    fn action(self, action: PickerAction, mode: Option<OpenMode>) -> (Self, Effect) {
        let effect = match action {
            PickerAction::Open => self.choose(self.selected, mode.or_else(|| self.mode())),
            PickerAction::Cancel => Effect::Cancel,
            PickerAction::CopyLink => Effect::CopyLink,
            PickerAction::More => Effect::ShowMore,
            PickerAction::CreateRule => Effect::CreateRule,
            PickerAction::Next
            | PickerAction::Previous
            | PickerAction::First
            | PickerAction::Last => {
                let selected = select(action, self.selected, self.view.tiles.len());
                return (Self { selected, ..self }, Effect::None);
            }
        };
        (self, effect)
    }

    /// A click on tile `index`: the middle button opens in the background
    /// (PICK-32), otherwise the held modifiers decide (PICK-20, PICK-33).
    #[must_use]
    pub fn activate(&self, index: usize, middle: bool) -> Effect {
        let mode = if middle {
            Some(OpenMode::Background)
        } else {
            self.mode()
        };
        self.choose(index, mode)
    }

    /// Open In entry `item` of group `group` (PICK-28).
    #[must_use]
    pub fn open_in(&self, group: usize, item: usize) -> Effect {
        self.view
            .overflow_entry(group, item)
            .map_or(Effect::Ignored, |entry| choice(entry, self.mode()))
    }

    /// Choose tile `index` the `mode` way.
    #[must_use]
    pub fn choose(&self, index: usize, mode: Option<OpenMode>) -> Effect {
        self.view
            .tiles
            .get(index)
            .map_or(Effect::Ignored, |entry| choice(entry, mode))
    }

    /// Tile `index`'s context menu (PICK-30).
    #[must_use]
    pub fn tile_menu(&self, index: usize) -> &[PickerMenuEntry] {
        self.view.tiles.get(index).map_or(&[], |tile| &tile.menu)
    }

    /// Executes the entry identified by `action` on tile `index` (PICK-30).
    #[must_use]
    pub fn tile_action(&self, index: usize, action: &str) -> Effect {
        let Some(chosen) = self
            .tile_menu(index)
            .iter()
            .find(|entry| entry.action == action)
            .and_then(|entry| entry.choice.as_ref())
        else {
            return Effect::Ignored;
        };
        if action == "make-primary" {
            Effect::MakePrimary(chosen.target.to_string())
        } else {
            wire_choice(chosen)
        }
    }
}

/// Opens `entry` with its supplied result for `mode`, or plainly.
fn choice(entry: &Entry, mode: Option<OpenMode>) -> Effect {
    wire_choice(
        mode.and_then(|mode| entry.modes.get(mode.name()))
            .unwrap_or(&entry.plain),
    )
}

/// Turns the supplied `chosen` into an open effect, including the app ID.
fn wire_choice(chosen: &PickerChoice) -> Effect {
    let target: wye_core::Target = match serde_json::from_value(chosen.target.clone()) {
        Ok(target) => target,
        Err(error) => {
            tracing::warn!(%error, "invalid picker choice target");
            return Effect::Ignored;
        }
    };
    Effect::Choose(ChoiceOut {
        app_id: target
            .desktop_id()
            .map(|id| id.as_str().trim_end_matches(".desktop").to_owned())
            .unwrap_or_default(),
        target: chosen.target.to_string(),
        background: chosen.options.get("background") == Some(&true),
        new_window: chosen.options.get("new-window") == Some(&true),
    })
}

#[cfg(test)]
mod tests;
