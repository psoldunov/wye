//! Recording a key (KEY-02, BLK-16): a key press as a stored binding.
//!
//! While a recorder listens, every key press goes here. Escape cancels,
//! Backspace clears, a modifier on its own waits for the key it modifies,
//! and anything else is the binding, stored with XKB names (KEY-03).

use serde::Serialize;
use wye_core::Modifiers;
use wye_core::keybinding::{KeyBinding, KeyEvent};

/// What a key press did to a recorder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Recorded {
    /// Keep listening: only a modifier is down.
    Pending,
    /// Escape: stop recording, change nothing.
    Cancel,
    /// Backspace: clear the binding.
    Clear,
    /// The binding, as stored and as shown.
    Binding { stored: String, label: String },
}

/// The outcome of `press` after the host filters modifier keys. With `single`
/// set, store only the key (KEY-12). Printable keypad keys are recorded
/// as their typed character, so the top row can also trigger the binding.
#[must_use]
pub fn record(press: &KeyEvent, single: bool) -> Recorded {
    let key = press.key.as_deref();
    match (key, press.modifiers.is_empty()) {
        (Some("Escape"), true) => return Recorded::Cancel,
        (Some("BackSpace"), true) => return Recorded::Clear,
        _ => {}
    }
    let text = press.text.as_deref();
    let name = match key {
        Some(key) if !key.starts_with("KP_") => Some(key),
        _ => text.or(key),
    };
    let Some(name) = name else {
        return Recorded::Pending;
    };
    let held = if single {
        Modifiers::NONE
    } else {
        press.modifiers
    };
    match KeyBinding::new(held, name) {
        Ok(binding) => Recorded::Binding {
            stored: binding.stored(),
            label: binding.label(),
        },
        Err(_) => Recorded::Pending,
    }
}

/// How the `stored` binding reads in a chip (KEY-03, "Ctrl+Shift+O"); one that
/// does not parse is shown as it is stored.
#[must_use]
pub fn label(stored: &str) -> String {
    stored
        .parse::<KeyBinding>()
        .map_or_else(|_| stored.to_owned(), |binding| binding.label())
}

#[cfg(test)]
mod tests {
    use super::*;

    use wye_core::Modifier;

    /// A binding recorded as `stored` and shown as `label`.
    fn binding(stored: &str, label: &str) -> Recorded {
        Recorded::Binding {
            stored: stored.to_owned(),
            label: label.to_owned(),
        }
    }

    #[test]
    fn key_03_a_combination_is_stored_with_xkb_names() {
        let held = Modifiers::from_slice(&[Modifier::Ctrl, Modifier::Shift]);
        assert_eq!(
            record(&KeyEvent::named("o", held), false),
            binding("Ctrl+Shift+o", "Ctrl+Shift+O")
        );
    }

    #[test]
    fn key_02_escape_cancels_and_backspace_clears() {
        assert_eq!(
            record(&KeyEvent::named("Escape", Modifiers::NONE), false),
            Recorded::Cancel
        );
        assert_eq!(
            record(&KeyEvent::named("BackSpace", Modifiers::NONE), false),
            Recorded::Clear
        );
    }

    #[test]
    fn function_keys_and_named_keys_are_recorded() {
        assert_eq!(
            record(&KeyEvent::named("F5", Modifiers::NONE), false),
            binding("F5", "F5")
        );
        assert_eq!(
            record(&KeyEvent::named("Return", Modifiers::NONE), false),
            binding("Return", "Return")
        );
    }

    #[test]
    fn punctuation_comes_from_the_text() {
        let event = KeyEvent {
            text: Some(",".into()),
            ..KeyEvent::default()
        };
        assert_eq!(record(&event, false), binding("comma", ","));
    }

    #[test]
    fn shown_04_a_single_key_ignores_the_modifiers() {
        let shift = Modifiers::from_slice(&[Modifier::Shift]);
        assert_eq!(
            record(&KeyEvent::named("A", shift), true),
            binding("a", "A")
        );
    }

    #[test]
    fn key_03_stored_bindings_read_as_desktop_labels() {
        assert_eq!(
            ["Ctrl+c", "Return", "###"].map(label),
            ["Ctrl+C", "Return", "###"]
        );
    }
}
