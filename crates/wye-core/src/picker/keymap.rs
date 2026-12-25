//! Picker keys (KEY-03, KEY-13, KEY-22): turning a key press into an action,
//! a hotkey choice and the held-modifier way of opening.

use super::hotkeys::{self, Hotkey};
use super::modes::{HeldActions, OpenMode};
use crate::config::PickerKeys;
use crate::keybinding::{
    BindingError, KeyBinding, KeyEvent, KeyMatch, LAYOUT_THEN_POSITION, parse_bindings,
};
use crate::keys::Modifiers;

/// An action of the picker keys sheet (KEY-20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PickerAction {
    Open,
    Cancel,
    Next,
    Previous,
    First,
    Last,
    CopyLink,
    More,
    CreateRule,
}

impl PickerAction {
    pub const ALL: [Self; 9] = [
        Self::Open,
        Self::Cancel,
        Self::Next,
        Self::Previous,
        Self::First,
        Self::Last,
        Self::CopyLink,
        Self::More,
        Self::CreateRule,
    ];

    /// The action's name in the sheet and in "Already used by …" (KEY-21).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open selected target",
            Self::Cancel => "Cancel",
            Self::Next => "Select next",
            Self::Previous => "Select previous",
            Self::First => "Select first",
            Self::Last => "Select last",
            Self::CopyLink => "Copy link and close",
            Self::More => "Show more targets",
            Self::CreateRule => "Create rule from link…",
        }
    }

    const fn keys(self, keys: &PickerKeys) -> &Vec<String> {
        match self {
            Self::Open => &keys.open,
            Self::Cancel => &keys.cancel,
            Self::Next => &keys.next,
            Self::Previous => &keys.previous,
            Self::First => &keys.first,
            Self::Last => &keys.last,
            Self::CopyLink => &keys.copy_link,
            Self::More => &keys.more,
            Self::CreateRule => &keys.create_rule,
        }
    }
}

/// A stored binding that could not be read and was left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingProblem {
    pub action: PickerAction,
    pub text: String,
    pub error: BindingError,
}

/// What a key press does in the picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    /// One of the actions. `mode` is the held-modifier way of opening that
    /// the press also carries (KEY-13); it only matters for
    /// [`PickerAction::Open`].
    Action {
        action: PickerAction,
        mode: Option<OpenMode>,
    },
    /// A tile's hotkey: the tile's index.
    Hotkey {
        index: usize,
        mode: Option<OpenMode>,
    },
    Ignored,
}

/// The picker's keys, read from [`PickerKeys`].
#[derive(Debug, Clone)]
pub struct PickerKeymap {
    bindings: Vec<(PickerAction, Vec<KeyBinding>)>,
    held: HeldActions,
    problems: Vec<BindingProblem>,
}

impl PickerKeymap {
    /// Reads the stored keys. A binding that does not parse is dropped and
    /// listed in [`PickerKeymap::problems`]; the rest still work.
    #[must_use]
    pub fn new(keys: &PickerKeys) -> Self {
        let mut problems = Vec::new();
        let bindings = PickerAction::ALL
            .into_iter()
            .map(|action| {
                let (parsed, errors) = parse_bindings(action.keys(keys));
                problems.extend(errors.into_iter().map(|(text, error)| BindingProblem {
                    action,
                    text,
                    error,
                }));
                (action, parsed)
            })
            .collect();
        Self {
            bindings,
            held: HeldActions::from_keys(keys),
            problems,
        }
    }

    #[must_use]
    pub fn problems(&self) -> &[BindingProblem] {
        &self.problems
    }

    /// The bindings of one action, for the sheet and for tooltips.
    #[must_use]
    pub fn bindings(&self, action: PickerAction) -> &[KeyBinding] {
        self.bindings
            .iter()
            .find(|(a, _)| *a == action)
            .map_or(&[], |(_, list)| list.as_slice())
    }

    /// The way of opening for exactly these held modifiers, to show the hint
    /// line while a modifier is down (PICK-14).
    #[must_use]
    pub const fn mode_for(&self, held: Modifiers) -> Option<OpenMode> {
        self.held.mode_for(held)
    }

    /// The canonical names of the keys that some action uses without a
    /// modifier: a target hotkey cannot be one of them (KEY-12).
    #[must_use]
    pub fn plain_keys(&self) -> Vec<String> {
        self.all()
            .filter(|(_, binding)| binding.modifiers().is_empty())
            .map(|(_, binding)| binding.key().to_owned())
            .collect()
    }

    /// The action that already uses this binding (KEY-21).
    #[must_use]
    pub fn action_using(&self, binding: &KeyBinding) -> Option<PickerAction> {
        self.all()
            .find(|(_, existing)| *existing == binding)
            .map(|(action, _)| action)
    }

    /// The action that stops `key` from being a target hotkey (KEY-12).
    #[must_use]
    pub fn action_blocking_hotkey(&self, key: &str) -> Option<PickerAction> {
        let hotkey = Hotkey::new(key)?;
        self.all()
            .find(|(_, binding)| binding.modifiers().is_empty() && binding.key() == hotkey.key)
            .map(|(action, _)| action)
    }

    fn all(&self) -> impl Iterator<Item = (PickerAction, &KeyBinding)> {
        self.bindings
            .iter()
            .flat_map(|(action, list)| list.iter().map(move |binding| (*action, binding)))
    }

    /// The canonical names of the keys that some action binds with exactly the
    /// modifiers of a held-modifier action: a target with such a hotkey could
    /// not be opened that way, since the action wins (KEY-13).
    #[must_use]
    pub fn keys_with_held_modes(&self) -> Vec<String> {
        self.all()
            .filter(|(_, binding)| self.held.mode_for(binding.modifiers()).is_some())
            .map(|(_, binding)| binding.key().to_owned())
            .collect()
    }

    /// The action bound to `event`'s exact modifiers and to a key it presses
    /// according to `matches`, `None` when there is none.
    fn action_for(&self, event: &KeyEvent, matches: KeyMatch) -> Option<PickerAction> {
        self.all()
            .find(|(_, binding)| {
                binding.modifiers() == event.modifiers && matches(event, binding.key())
            })
            .map(|(action, _)| action)
    }

    /// Decides what `event` does (PICK-21, PICK-22, KEY-13) with the tiles'
    /// `hotkeys`. Returns the action, the tile or [`KeyOutcome::Ignored`].
    ///
    /// Everything the layout's character names is tried before anything the
    /// key's position names (KEY-11). In each pass an action bound to the
    /// exact modifiers and key wins, so `Shift+Tab` stays "select previous"
    /// although Shift also means "private window". Then, when no modifier or
    /// those of one held-modifier action are down, the key alone is tried
    /// against the actions and the hotkeys: `Shift+Return` opens the selected
    /// tile in a private window. If there are no tiles, Open opens the
    /// overflow menu (PICK-08).
    #[must_use]
    pub fn dispatch(&self, event: &KeyEvent, hotkeys: &[Option<Hotkey>]) -> KeyOutcome {
        let mode = self.held.mode_for(event.modifiers);
        let bare = (event.modifiers.is_empty() || mode.is_some()).then(|| KeyEvent {
            modifiers: Modifiers::NONE,
            ..event.clone()
        });
        let outcome = LAYOUT_THEN_POSITION
            .into_iter()
            .find_map(|matches| {
                if let Some(action) = self.action_for(event, matches) {
                    return Some(KeyOutcome::Action { action, mode: None });
                }
                let bare = bare.as_ref()?;
                if let Some(action) = self.action_for(bare, matches) {
                    return Some(KeyOutcome::Action { action, mode });
                }
                hotkeys::find_by(hotkeys, bare, matches)
                    .map(|index| KeyOutcome::Hotkey { index, mode })
            })
            .unwrap_or(KeyOutcome::Ignored);
        match outcome {
            KeyOutcome::Action {
                action: PickerAction::Open,
                ..
            } if hotkeys.is_empty() => KeyOutcome::Action {
                action: PickerAction::More,
                mode: None,
            },
            outcome => outcome,
        }
    }
}

/// Moves the selection (PICK-22): next and previous wrap around, first and
/// last jump. Other actions leave it. `len` is the number of tiles.
#[must_use]
pub const fn select(action: PickerAction, selected: usize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    match action {
        PickerAction::Next => (selected + 1) % len,
        PickerAction::Previous => (selected + len - 1) % len,
        PickerAction::First => 0,
        PickerAction::Last => len - 1,
        _ => {
            if selected < len {
                selected
            } else {
                len - 1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::link_text::LinkParts;

    const CASES: &str = include_str!("../../../wye-ui/fixtures/picker/cases.json");

    /// Returns the action whose configuration key is `name`.
    fn action_named(name: &str) -> PickerAction {
        PickerAction::ALL
            .into_iter()
            .find(|&action| action_name(action) == name)
            .expect("known action")
    }

    /// Returns the configuration key of `action`.
    fn action_name(action: PickerAction) -> &'static str {
        match action {
            PickerAction::Open => "open",
            PickerAction::Cancel => "cancel",
            PickerAction::Next => "next",
            PickerAction::Previous => "previous",
            PickerAction::First => "first",
            PickerAction::Last => "last",
            PickerAction::CopyLink => "copy-link",
            PickerAction::More => "more",
            PickerAction::CreateRule => "create-rule",
        }
    }

    /// Asserts the exact dispatched choice for the given shared `case`.
    fn assert_dispatch(case: &Value) {
        let keys = &case["keys"];
        let mut settings = keys["actions"].as_object().cloned().unwrap_or_default();
        if let Some(modifiers) = keys["modifierActions"].as_object() {
            settings.extend(
                modifiers
                    .iter()
                    .map(|(key, value)| (format!("{key}-modifier"), value.clone())),
            );
        }
        if let Some(raw) = case["configCancel"].as_str() {
            settings.insert("cancel".to_owned(), json!([raw]));
        }
        let config: PickerKeys = serde_json::from_value(settings.into()).expect("picker keys");
        if case["configCancel"].is_string() {
            assert_eq!(json!(config.cancel), keys["actions"]["cancel"]);
        }
        let event = &case["event"];
        let press = KeyEvent {
            key: event["key"].as_str().map(str::to_owned),
            text: event["text"].as_str().map(str::to_owned),
            native_scancode: serde_json::from_value(event["keycode"].clone()).expect("keycode"),
            modifiers: event.get("mods").map_or(Modifiers::NONE, |mods| {
                serde_json::from_value(mods.clone()).expect("modifiers")
            }),
        };
        let hotkeys: Vec<_> = case["hotkeys"]
            .as_array()
            .expect("hotkeys")
            .iter()
            .map(|key| key.as_str().and_then(Hotkey::new))
            .collect();
        let actual = match PickerKeymap::new(&config).dispatch(&press, &hotkeys) {
            KeyOutcome::Action { action, mode } => json!({
                "action": action_name(action),
                "mode": mode.map(OpenMode::name),
            }),
            KeyOutcome::Hotkey { index, mode } => {
                json!({"index": index, "mode": mode.map(OpenMode::name)})
            }
            KeyOutcome::Ignored => Value::Null,
        };
        assert_eq!(actual, case["expected"], "{}", case["name"]);
    }

    #[test]
    fn picker_cases_match_the_shell() {
        let cases: Value = serde_json::from_str(CASES).expect("picker cases");
        for case in cases["dispatch"].as_array().expect("dispatch cases") {
            assert_dispatch(case);
        }
        for case in cases["selection"].as_array().expect("selection cases") {
            let (action, selected, count, expected): (String, usize, usize, usize) =
                serde_json::from_value(case.clone()).expect("selection case");
            assert_eq!(
                select(action_named(&action), selected, count),
                expected,
                "{case}"
            );
        }
        for case in cases["elide"].as_array().expect("elision cases") {
            let parts = LinkParts {
                host: case[0]["host"].as_str().expect("host").to_owned(),
                rest: case[0]["rest"].as_str().expect("rest").to_owned(),
            };
            let max = serde_json::from_value(case[1].clone()).expect("maximum length");
            let actual = parts.truncated(max);
            assert_eq!(
                json!({"host": actual.host, "rest": actual.rest}),
                case[2],
                "{case}"
            );
        }
    }
}
