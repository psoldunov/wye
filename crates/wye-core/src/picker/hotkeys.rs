//! Target hotkeys (KEY-10, KEY-11, PICK-21): which key opens which tile.

use super::keymap::PickerKeymap;
use crate::config::HotkeyScheme;
use crate::keybinding::{KeyEvent, KeyMatch, LAYOUT_THEN_POSITION, canonical_key, display_key};
use crate::target_menu::ShownTarget;

/// The digits the "Numbers" scheme assigns (KEY-10: 1–9 by position).
pub const MAX_NUMBERED: usize = 9;

/// A tile's hotkey: the canonical XKB key name and the character shown above
/// the tile (PICK-04).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hotkey {
    pub key: String,
    pub label: String,
}

impl Hotkey {
    /// `None` when `name` is not a single key.
    #[must_use]
    pub fn new(name: &str) -> Option<Self> {
        if name.contains('+') && name.trim() != "+" {
            return None;
        }
        let key = canonical_key(name).ok()?;
        Some(Self {
            label: display_key(&key),
            key,
        })
    }
}

/// One hotkey per shown target, in order, for `scheme` (KEY-10).
///
/// No target gets a key the picker's actions in `keymap` use without a
/// modifier (KEY-12), and the automatic letters also leave out those an action
/// uses with a held-modifier set (KEY-13). Keys are unique: when two targets
/// ask for the same one, the first keeps it (SHOWN-04).
#[must_use]
pub fn assign(
    scheme: HotkeyScheme,
    shown: &[ShownTarget],
    keymap: &PickerKeymap,
) -> Vec<Option<Hotkey>> {
    let reserved = keymap.plain_keys();
    match scheme {
        HotkeyScheme::Off => vec![None; shown.len()],
        HotkeyScheme::Numbers => numbers(shown.len(), &reserved),
        HotkeyScheme::PerTarget => per_target(shown, &reserved),
        HotkeyScheme::Letters => letters(shown, [reserved, keymap.keys_with_held_modes()].concat()),
    }
}

/// The "Numbers" scheme for `count` tiles: the digit of each position up to
/// [`MAX_NUMBERED`] (KEY-10). Returns one entry per tile; a position whose
/// digit is in `reserved` gets none, and the later digits stay put (KEY-12).
fn numbers(count: usize, reserved: &[String]) -> Vec<Option<Hotkey>> {
    (0..count)
        .map(|position| {
            (position < MAX_NUMBERED)
                .then(|| (position + 1).to_string())
                .and_then(|digit| Hotkey::new(&digit))
                .filter(|hotkey| !reserved.contains(&hotkey.key))
        })
        .collect()
}

/// The "Assigned per browser" scheme: each target of `shown` keeps its own
/// hotkey (SHOWN-04). Returns one entry per target; an unreadable, `reserved`
/// (KEY-12) or already taken key gives none.
fn per_target(shown: &[ShownTarget], reserved: &[String]) -> Vec<Option<Hotkey>> {
    let mut used: Vec<String> = Vec::new();
    shown
        .iter()
        .map(|target| {
            let hotkey = target.hotkey.as_deref().and_then(Hotkey::new)?;
            if reserved.contains(&hotkey.key) || used.contains(&hotkey.key) {
                return None;
            }
            used.push(hotkey.key.clone());
            Some(hotkey)
        })
        .collect()
}

/// Gives each target of `shown` the first letter of its name that is not in
/// `used` and that no earlier target took (KEY-10), case-insensitively.
/// Returns one entry per target; one whose letters are all taken gets none.
fn letters(shown: &[ShownTarget], mut used: Vec<String>) -> Vec<Option<Hotkey>> {
    shown
        .iter()
        .map(|target| {
            let hotkey = target
                .info
                .long_name
                .chars()
                .filter(|c| c.is_alphabetic())
                .filter_map(|c| Hotkey::new(&c.to_string()))
                .find(|hotkey| !used.contains(&hotkey.key))?;
            used.push(hotkey.key.clone());
            Some(hotkey)
        })
        .collect()
}

/// The tile whose hotkey `event` presses (PICK-21). Matching ignores case
/// and modifiers (modifiers choose how the tile opens, KEY-13), and accepts
/// the layout's character or, when no tile has that, the Latin key at the same
/// position (KEY-11). Returns the tile's index, `None` when no tile matches.
#[must_use]
pub fn find(hotkeys: &[Option<Hotkey>], event: &KeyEvent) -> Option<usize> {
    LAYOUT_THEN_POSITION
        .into_iter()
        .find_map(|matches| find_by(hotkeys, event, matches))
}

/// The first tile of `hotkeys` whose key `event` presses according to
/// `matches`: its index, `None` when no tile matches that way.
pub(super) fn find_by(
    hotkeys: &[Option<Hotkey>],
    event: &KeyEvent,
    matches: KeyMatch,
) -> Option<usize> {
    hotkeys
        .iter()
        .position(|hotkey| hotkey.as_ref().is_some_and(|h| matches(event, &h.key)))
}
