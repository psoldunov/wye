//! GDK key events in the shape the shared picker logic reads (KEY-03,
//! KEY-05, KEY-11, KEY-13).
//!
//! `keys.rs` and `state.rs` are crates/wye-ui's, compiled here from the same
//! files with their tests, and they read a press as Qt reports it: a
//! `Qt::Key` code, the text, the native scan code and `Qt::KeyboardModifiers`
//! bits. This module turns a GDK press into exactly that, so both pickers
//! answer every key through one path: XKB key names to Qt's codes for the
//! keys the bindings name, letters and digits as the upper-case character
//! (Qt's convention), the keypad flag on `KP_` keys, and GDK's hardware key
//! code, which is XKB's (evdev plus 8) like Qt's native scan code.

use gtk::gdk;
use wye_core::Modifiers;

use super::keys::{self, QtKey};
use super::state::{Effect, PickerState};

/// `Qt::KeyboardModifier` bits.
const SHIFT: u32 = 0x0200_0000;
const CONTROL: u32 = 0x0400_0000;
const ALT: u32 = 0x0800_0000;
const META: u32 = 0x1000_0000;
const KEYPAD: u32 = 0x2000_0000;

/// XKB key names with the `Qt::Key` code Qt gives the key: the keys the
/// picker's bindings name, and the modifier keys (KEY-13).
const QT_CODES: &[(&str, u32)] = &[
    ("Escape", 0x0100_0000),
    ("Tab", 0x0100_0001),
    ("ISO_Left_Tab", 0x0100_0002),
    ("BackSpace", 0x0100_0003),
    ("Return", 0x0100_0004),
    ("KP_Enter", 0x0100_0005),
    ("Insert", 0x0100_0006),
    ("Delete", 0x0100_0007),
    ("Pause", 0x0100_0008),
    ("Print", 0x0100_0009),
    ("Home", 0x0100_0010),
    ("End", 0x0100_0011),
    ("Left", 0x0100_0012),
    ("Up", 0x0100_0013),
    ("Right", 0x0100_0014),
    ("Down", 0x0100_0015),
    ("Page_Up", 0x0100_0016),
    ("Page_Down", 0x0100_0017),
    ("Menu", 0x0100_0055),
    ("space", 0x20),
    ("Shift_L", 0x0100_0020),
    ("Shift_R", 0x0100_0020),
    ("Control_L", 0x0100_0021),
    ("Control_R", 0x0100_0021),
    ("Meta_L", 0x0100_0022),
    ("Meta_R", 0x0100_0022),
    ("Alt_L", 0x0100_0023),
    ("Alt_R", 0x0100_0023),
    ("Caps_Lock", 0x0100_0024),
    ("Num_Lock", 0x0100_0025),
    ("Super_L", 0x0100_0053),
    ("Super_R", 0x0100_0054),
    ("ISO_Level3_Shift", 0x0100_1103),
];

/// The press GTK reported to an `EventControllerKey`: `keyval` at hardware
/// `keycode` with `state` held.
///
/// A key with neither a character nor a code in [`QT_CODES`] (`F5`,
/// `KP_Home`, a media key) carries its XKB name as its text, which is how the
/// recorder stores it and the core keymap matches it (KEY-02, KEY-03).
pub fn press(keyval: gdk::Key, keycode: u32, state: gdk::ModifierType) -> QtKey {
    let name = keyval
        .name()
        .map(|name| name.to_string())
        .unwrap_or_default();
    let keypad = if name.starts_with("KP_") { KEYPAD } else { 0 };
    let character = keyval.to_unicode();
    let key = QT_CODES
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, code)| *code)
        .or_else(|| {
            character
                .and_then(|c| c.to_uppercase().next())
                .map(u32::from)
        })
        .unwrap_or_default();
    let text = match character {
        Some(character) => String::from(character),
        None if key == 0 => name,
        None => String::new(),
    };
    QtKey {
        key,
        text,
        native_scancode: keycode,
        modifiers: modifier_bits(state) | keypad,
    }
}

/// What a key press means to the picker (PICK-21, PICK-22, KEY-13): `keyval`
/// at hardware `keycode` with `modifiers` held, given to `state`; the new
/// state and what to do.
///
/// A keypad key is first read under its XKB name alone (`KP_2`, `KP_Add`),
/// which the GTK recorder used to store, so those bindings still fire
/// (KEY-02, KEY-20). Otherwise it is read as [`press`] reads it, as the
/// character it types, which is what the recorder stores now; that way the
/// top row's bindings mean what they did.
pub fn dispatch(
    state: PickerState,
    keyval: gdk::Key,
    keycode: u32,
    modifiers: gdk::ModifierType,
) -> (PickerState, Effect) {
    let state = match keypad_name(keyval, modifiers) {
        Some(named) => match state.key(&named) {
            (state, Effect::Ignored) => state,
            handled => return handled,
        },
        None => state,
    };
    state.key(&press(keyval, keycode, modifiers))
}

/// The press of a keypad key that types a character, `keyval` with `state`
/// held, as its XKB name and nothing else; `None` for any other key.
fn keypad_name(keyval: gdk::Key, state: gdk::ModifierType) -> Option<QtKey> {
    keyval.to_unicode()?;
    let name = keyval.name().filter(|name| name.starts_with("KP_"))?;
    Some(QtKey {
        key: 0,
        text: name.to_string(),
        native_scancode: 0,
        modifiers: modifier_bits(state) | KEYPAD,
    })
}

/// The modifiers `state` holds, as the picker and the service name them
/// (KEY-01).
pub fn held(state: gdk::ModifierType) -> Modifiers {
    keys::modifiers(modifier_bits(state))
}

/// The modifier a modifier key holds; `None` for any other key.
pub fn modifier_mask(keyval: gdk::Key) -> Option<gdk::ModifierType> {
    Some(match keyval {
        gdk::Key::Shift_L | gdk::Key::Shift_R => gdk::ModifierType::SHIFT_MASK,
        gdk::Key::Control_L | gdk::Key::Control_R => gdk::ModifierType::CONTROL_MASK,
        gdk::Key::Alt_L | gdk::Key::Alt_R | gdk::Key::Meta_L | gdk::Key::Meta_R => {
            gdk::ModifierType::ALT_MASK
        }
        gdk::Key::Super_L | gdk::Key::Super_R => gdk::ModifierType::SUPER_MASK,
        _ => return None,
    })
}

/// The modifier keys seen down, by hardware key code, so releasing one of
/// two alike keeps the modifier held (KEY-13, TRAY-21).
#[derive(Debug, Default)]
pub struct HeldKeys(Vec<(u32, gdk::ModifierType)>);

impl HeldKeys {
    /// What is held once the press (`pressed`) or release of `keyval` at
    /// `keycode` has taken effect, given the `state` GDK reports with it.
    ///
    /// That state is the one from before the event: on Shift's press, Shift
    /// is not yet in it, on its release it still is. A key tracked as down
    /// whose modifier the state lacks was released out of sight and is
    /// forgotten. Seeing one event twice (two controllers) changes nothing.
    pub fn after(
        &mut self,
        keyval: gdk::Key,
        keycode: u32,
        state: gdk::ModifierType,
        pressed: bool,
    ) -> gdk::ModifierType {
        let Some(mask) = modifier_mask(keyval) else {
            return state;
        };
        self.0
            .retain(|(code, held)| *code != keycode && state.contains(*held));
        if pressed {
            self.0.push((keycode, mask));
            state | mask
        } else if self.0.iter().any(|(_, held)| *held == mask) {
            state
        } else {
            state - mask
        }
    }
}

/// A GDK modifier state as `Qt::KeyboardModifiers` bits; left and right
/// alike (KEY-01). Super arrives as `SUPER` on Wayland and may be `META` on
/// X11.
pub fn modifier_bits(state: gdk::ModifierType) -> u32 {
    [
        (gdk::ModifierType::SHIFT_MASK, SHIFT),
        (gdk::ModifierType::CONTROL_MASK, CONTROL),
        (gdk::ModifierType::ALT_MASK, ALT),
        (
            gdk::ModifierType::SUPER_MASK | gdk::ModifierType::META_MASK,
            META,
        ),
    ]
    .into_iter()
    .filter(|(mask, _)| state.intersects(*mask))
    .fold(0, |bits, (_, bit)| bits | bit)
}

#[cfg(test)]
mod tests {
    use gtk::gdk::{Key, ModifierType};
    use wye_core::Modifier;

    use super::super::fixture;
    use super::super::view::PickerView;
    use super::*;

    fn event(keyval: Key, modifiers: ModifierType) -> wye_core::keybinding::KeyEvent {
        press(keyval, 0, modifiers).event()
    }

    #[test]
    fn named_keys_read_as_their_xkb_names() {
        let none = ModifierType::empty();
        assert_eq!(event(Key::Return, none).key.as_deref(), Some("Return"));
        assert_eq!(event(Key::KP_Enter, none).key.as_deref(), Some("KP_Enter"));
        assert_eq!(event(Key::Escape, none).key.as_deref(), Some("Escape"));
        assert_eq!(event(Key::space, none).key.as_deref(), Some("space"));
        assert_eq!(event(Key::Menu, none).key.as_deref(), Some("Menu"));
    }

    #[test]
    fn letters_digits_and_keypad_digits_read_in_lower_case() {
        // KEY-11: GDK reports Shift+f as `F`.
        let shifted = event(Key::F, ModifierType::SHIFT_MASK);
        assert_eq!(shifted.key.as_deref(), Some("f"));
        assert!(shifted.modifiers.contains(Modifier::Shift));
        assert_eq!(
            event(Key::KP_1, ModifierType::empty()).key.as_deref(),
            Some("1")
        );
    }

    #[test]
    fn shift_tab_matches_the_shift_tab_binding() {
        let binding: wye_core::keybinding::KeyBinding = "Shift+Tab".parse().expect("binding");
        assert!(binding.matches(&event(Key::ISO_Left_Tab, ModifierType::SHIFT_MASK)));
    }

    #[test]
    fn modifier_keys_are_modifiers_and_super_is_super() {
        assert!(press(Key::Shift_R, 0, ModifierType::empty()).is_modifier());
        assert!(press(Key::Super_L, 0, ModifierType::empty()).is_modifier());
        assert!(!press(Key::a, 0, ModifierType::empty()).is_modifier());
        for super_mask in [ModifierType::SUPER_MASK, ModifierType::META_MASK] {
            assert!(keys::modifiers(modifier_bits(super_mask)).contains(Modifier::Super));
        }
        assert_eq!(
            keys::modifiers(modifier_bits(ModifierType::LOCK_MASK)),
            wye_core::Modifiers::NONE
        );
    }

    /// The hint shows while Shift is down (PICK-14).
    #[test]
    fn key_13_a_modifier_counts_from_its_press_until_its_release() {
        let none = ModifierType::empty();
        let shift = ModifierType::SHIFT_MASK;
        let mut down = HeldKeys::default();
        assert_eq!(down.after(Key::Shift_L, 50, none, true), shift);
        assert_eq!(down.after(Key::Shift_L, 50, shift, false), none);
        assert_eq!(
            down.after(Key::Super_L, 133, none, true),
            ModifierType::SUPER_MASK
        );
        assert_eq!(down.after(Key::a, 38, shift, true), shift);
        let state = PickerState::new(fixture::view());
        let held = keys::modifiers(modifier_bits(down.after(Key::Shift_L, 50, none, true)));
        assert_eq!(state.with_held(held).hint(), "Open in a private window");
    }

    #[test]
    fn key_13_tray_21_releasing_one_of_two_shifts_keeps_shift_held() {
        let none = ModifierType::empty();
        let shift = ModifierType::SHIFT_MASK;
        let mut down = HeldKeys::default();
        down.after(Key::Shift_L, 50, none, true);
        down.after(Key::Shift_R, 62, shift, true);
        assert_eq!(down.after(Key::Shift_L, 50, shift, false), shift);
        assert_eq!(down.after(Key::Shift_L, 50, shift, false), shift);
        assert_eq!(down.after(Key::Shift_R, 62, shift, false), none);
        down.after(Key::Shift_L, 50, none, true);
        down.after(Key::Shift_R, 62, none, true);
        assert_eq!(
            down.after(Key::Shift_R, 62, shift, false),
            none,
            "the left Shift went up unseen"
        );
    }

    #[test]
    fn a_hotkey_on_another_layout_matches_by_key_code() {
        // KEY-11: `ф` sits where `f` does (XKB key code 41); Firefox opens.
        let state = PickerState::new(fixture::view());
        let (_, effect) = state.key(&press(Key::Cyrillic_ef, 41, ModifierType::empty()));
        let Effect::Choose(choice) = effect else {
            panic!("expected a choice, got {effect:?}");
        };
        assert_eq!(choice.target, r#"{"app":"firefox.desktop"}"#);
    }

    #[test]
    fn key_02_key_20_a_stored_keypad_binding_still_fires() {
        let mut request = fixture::request();
        request["tiles"][1]["hotkey"] = serde_json::json!("KP_2");
        let stored = PickerView::parse(&request.to_string()).expect("a valid request");
        let chosen = |view: PickerView, keyval| {
            let state = PickerState::new(view);
            match dispatch(state, keyval, 0, ModifierType::empty()).1 {
                Effect::Choose(choice) => Some(choice.target),
                _ => None,
            }
        };
        let work = |target: Option<String>| target.is_some_and(|t| t.contains("Profile 1"));
        assert!(work(chosen(stored.clone(), Key::KP_2)));
        assert_eq!(
            chosen(stored, Key::_2),
            None,
            "the top row is not the keypad"
        );
        assert!(work(chosen(fixture::view(), Key::KP_2)), "bound to `2`");
        assert!(work(chosen(fixture::view(), Key::_2)));
    }

    #[test]
    fn ctrl_r_creates_a_rule() {
        // PICK-31.
        let state = PickerState::new(fixture::view());
        let (_, effect) = state.key(&press(Key::r, 0, ModifierType::CONTROL_MASK));
        assert_eq!(effect, Effect::CreateRule);
    }
}
