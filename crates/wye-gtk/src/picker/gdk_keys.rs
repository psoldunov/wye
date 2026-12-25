//! GDK adapters for picker input (KEY-03, KEY-05, KEY-11, KEY-13).

use gtk::gdk;
use wye_core::keybinding::KeyEvent;
use wye_core::{Modifier, Modifiers};
use wye_ui_model::picker::keys::QtKey;
use wye_ui_model::picker::state::{Effect, PickerState};

/// Whether `key` changes the held modifiers or a lock.
pub fn is_modifier(key: gdk::Key) -> bool {
    modifier_mask(key).is_some()
        || matches!(
            key,
            gdk::Key::Caps_Lock | gdk::Key::Num_Lock | gdk::Key::ISO_Level3_Shift
        )
}

/// The layout event for `key` and hardware `code` with `state` held.
fn event(key: gdk::Key, code: u32, state: gdk::ModifierType) -> KeyEvent {
    let text = key
        .to_unicode()
        .filter(|c| !c.is_control())
        .map(String::from);
    let name = key.name().map(|name| name.to_string());
    KeyEvent {
        key: if text.is_some() && name.as_deref().is_some_and(|name| name.starts_with("KP_")) {
            text.clone()
        } else {
            name
        },
        text,
        native_scancode: (code != 0).then_some(code),
        modifiers: held(state),
    }
}

/// The key `keyval` at hardware `keycode` with `modifiers` held, for the key recorder.
pub fn press(keyval: gdk::Key, keycode: u32, modifiers: gdk::ModifierType) -> QtKey {
    let event = event(keyval, keycode, modifiers);
    let key = match keyval {
        gdk::Key::Escape => 0x0100_0000,
        gdk::Key::BackSpace => 0x0100_0003,
        key if is_modifier(key) => 0x0100_0020,
        _ => 0,
    };
    QtKey {
        key,
        text: event.text.or(event.key).unwrap_or_default(),
        native_scancode: keycode,
        modifiers: modifier_bits(modifiers),
    }
}

/// Applies `keyval` at `keycode` with `modifiers` held to `state`.
///
/// The typed key wins (KEY-11). A printable keypad key can still reach a
/// stored keypad name when the typed key is unbound (KEY-02, KEY-20).
pub fn dispatch(
    state: PickerState,
    keyval: gdk::Key,
    keycode: u32,
    modifiers: gdk::ModifierType,
) -> (PickerState, Effect) {
    let press = event(keyval, keycode, modifiers);
    match state.key(&press) {
        (state, Effect::Ignored) if press.text.is_some() => {
            if let Some(name) = keyval.name().filter(|name| name.starts_with("KP_")) {
                state.key(&KeyEvent::named(&name, press.modifiers))
            } else {
                (state, Effect::Ignored)
            }
        }
        handled => handled,
    }
}

/// The Wye modifiers held in GDK's `state` (KEY-01).
pub fn held(state: gdk::ModifierType) -> Modifiers {
    use gdk::ModifierType as M;
    let modifiers: Vec<_> = [
        (M::SHIFT_MASK, Modifier::Shift),
        (M::CONTROL_MASK, Modifier::Ctrl),
        (M::ALT_MASK, Modifier::Alt),
        (M::SUPER_MASK | M::META_MASK, Modifier::Super),
    ]
    .into_iter()
    .filter_map(|(mask, modifier)| state.intersects(mask).then_some(modifier))
    .collect();
    Modifiers::from_slice(&modifiers)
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
fn modifier_bits(state: gdk::ModifierType) -> u32 {
    held(state).iter().fold(0, |bits, modifier| {
        bits | match modifier {
            Modifier::Shift => 0x0200_0000,
            Modifier::Ctrl => 0x0400_0000,
            Modifier::Alt => 0x0800_0000,
            Modifier::Super => 0x1000_0000,
        }
    })
}

#[cfg(test)]
mod tests {
    use gtk::gdk::{Key, ModifierType};
    use wye_ui_model::picker::view::PickerView;
    use wye_ui_model::test_support::picker as fixture;

    use super::*;

    /// Constructs the interpreted event for `keyval` with `modifiers` down.
    fn interpreted(keyval: Key, modifiers: ModifierType) -> KeyEvent {
        event(keyval, 0, modifiers)
    }

    #[test]
    fn named_keys_read_as_their_xkb_names() {
        let none = ModifierType::empty();
        assert_eq!(
            interpreted(Key::Return, none).key.as_deref(),
            Some("Return")
        );
        assert_eq!(
            interpreted(Key::KP_Enter, none).key.as_deref(),
            Some("KP_Enter")
        );
        assert_eq!(
            interpreted(Key::Escape, none).key.as_deref(),
            Some("Escape")
        );
        assert_eq!(interpreted(Key::space, none).key.as_deref(), Some("space"));
        assert_eq!(interpreted(Key::Menu, none).key.as_deref(), Some("Menu"));
    }

    #[test]
    fn letters_digits_and_keypad_digits_read_in_lower_case() {
        // KEY-11: GDK reports Shift+f as `F`.
        let shifted = interpreted(Key::F, ModifierType::SHIFT_MASK);
        assert!(shifted.is_layout_key("f"));
        assert!(shifted.modifiers.contains(Modifier::Shift));
        assert_eq!(
            interpreted(Key::KP_1, ModifierType::empty()).key.as_deref(),
            Some("1")
        );
    }

    #[test]
    fn shift_tab_matches_the_shift_tab_binding() {
        let binding: wye_core::keybinding::KeyBinding = "Shift+Tab".parse().expect("binding");
        assert!(binding.matches(&interpreted(Key::ISO_Left_Tab, ModifierType::SHIFT_MASK)));
    }

    #[test]
    fn modifier_keys_are_modifiers_and_super_is_super() {
        assert!(press(Key::Shift_R, 0, ModifierType::empty()).is_modifier());
        assert!(press(Key::Super_L, 0, ModifierType::empty()).is_modifier());
        assert!(!press(Key::a, 0, ModifierType::empty()).is_modifier());
        for super_mask in [ModifierType::SUPER_MASK, ModifierType::META_MASK] {
            assert!(held(super_mask).contains(Modifier::Super));
        }
        assert_eq!(held(ModifierType::LOCK_MASK), wye_core::Modifiers::NONE);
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
        let held = held(down.after(Key::Shift_L, 50, none, true));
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
        let (_, effect) = state.key(&event(Key::Cyrillic_ef, 41, ModifierType::empty()));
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
    fn keypad_digit_uses_the_typed_binding_before_the_keypad_hotkey() {
        let mut request = fixture::request();
        request["tiles"][1]["hotkey"] = serde_json::json!("KP_2");
        request["keys"]["actions"]["cancel"] = serde_json::json!(["2"]);
        let view = PickerView::parse(&request.to_string()).expect("a valid request");
        let (_, effect) = dispatch(PickerState::new(view), Key::KP_2, 88, ModifierType::empty());
        assert_eq!(effect, Effect::Cancel);
    }

    #[test]
    fn ctrl_r_creates_a_rule() {
        // PICK-31.
        let state = PickerState::new(fixture::view());
        let (_, effect) = state.key(&event(Key::r, 0, ModifierType::CONTROL_MASK));
        assert_eq!(effect, Effect::CreateRule);
    }
}
