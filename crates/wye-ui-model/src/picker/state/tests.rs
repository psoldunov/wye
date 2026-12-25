use super::*;
use crate::test_support::picker as fixture;
use wye_core::Modifier;

/// Creates a named key event with these `modifiers` held.
fn key(name: &str, modifiers: &[Modifier]) -> KeyEvent {
    KeyEvent::named(name, Modifiers::from_slice(modifiers))
}

/// Starts a picker with the shared request fixture.
fn state() -> PickerState {
    PickerState::new(fixture::view()).with_held(Modifiers::NONE)
}

/// Returns the choice carried by the open `effect`.
fn chosen(effect: &Effect) -> &ChoiceOut {
    match effect {
        Effect::Choose(choice) => choice,
        other => panic!("expected a choice, got {other:?}"),
    }
}

#[test]
fn the_first_tile_is_selected_and_arrows_move() {
    // PICK-24, PICK-22.
    let state = state();
    assert_eq!(state.selected, 0);
    let (state, effect) = state.key(&key("Right", &[]));
    assert_eq!((state.selected, effect), (1, Effect::None));
    let (state, _) = state.key(&key("Right", &[]));
    assert_eq!(state.selected, 0, "wraps around");
}

#[test]
fn enter_opens_the_selected_tile() {
    // PICK-22.
    let (state, _) = state().key(&key("Right", &[]));
    let (_, effect) = state.key(&key("Return", &[]));
    let choice = chosen(&effect);
    assert!(choice.target.contains("Profile 1"), "{choice:?}");
    assert_eq!(choice.app_id, "google-chrome");
}

#[test]
fn a_hotkey_opens_its_tile_case_insensitively() {
    // PICK-21, KEY-11.
    let (_, effect) = state().key(&key("F", &[Modifier::Shift]));
    // Shift is the private-window modifier: Firefox opens privately.
    let choice = chosen(&effect);
    assert!(choice.target.contains("private"), "{choice:?}");
}

#[test]
fn held_shift_shows_the_hint_and_dims_what_cannot_open_privately() {
    // KEY-13, PICK-14.
    let state = state().with_held(Modifiers::from_slice(&[Modifier::Shift]));
    assert_eq!(state.hint(), "Open in a private window");
    assert_eq!(state.dimmed(), vec![false, true]);
    let released = state.with_held(wye_core::Modifiers::NONE);
    assert_eq!(released.hint(), "");
}

#[test]
fn clicks_follow_held_modifiers_and_middle_opens_in_the_background() {
    // PICK-20, PICK-32, PICK-33.
    let state = state();
    let plain = state.activate(0, false);
    assert_eq!(chosen(&plain).target, r#"{"app":"firefox.desktop"}"#);
    assert!(!chosen(&plain).background);
    assert!(chosen(&state.activate(0, true)).background);
    let held = state.with_held(wye_core::Modifiers::from_slice(&[wye_core::Modifier::Ctrl]));
    assert!(chosen(&held.activate(1, false)).background);
}

#[test]
fn escape_copy_and_create_rule_are_actions() {
    // PICK-23, KEY-22, PICK-31.
    assert_eq!(state().key(&key("Escape", &[])).1, Effect::Cancel);
    assert_eq!(
        state().key(&key("c", &[Modifier::Ctrl])).1,
        Effect::CopyLink
    );
    assert_eq!(
        state().key(&key("r", &[Modifier::Ctrl])).1,
        Effect::CreateRule
    );
    assert_eq!(state().key(&key("q", &[])).1, Effect::Ignored);
}

#[test]
fn open_in_chooses_a_target_that_is_not_a_tile() {
    // PICK-28.
    let effect = state().open_in(0, 0);
    assert_eq!(chosen(&effect).target, r#"{"app":"brave.desktop"}"#);
    assert_eq!(state().open_in(3, 0), Effect::Ignored);
}

#[test]
fn the_tile_menu_offers_only_what_the_target_supports() {
    // PICK-30.
    let state = state();
    let firefox: Vec<_> = state
        .tile_menu(0)
        .iter()
        .map(|entry| entry.action.as_str())
        .collect();
    assert!(firefox.contains(&"open-private"));
    let work: Vec<_> = state
        .tile_menu(1)
        .iter()
        .map(|entry| entry.action.as_str())
        .collect();
    assert!(!work.contains(&"open-private"));
    assert!(work.contains(&"make-primary"));
    assert!(matches!(
        state.tile_action(1, "make-primary"),
        Effect::MakePrimary(_)
    ));
    assert!(chosen(&state.tile_action(0, "open-new-window")).new_window);
}

#[test]
fn hovering_selects_but_only_real_tiles() {
    assert_eq!(state().hover(1).selected, 1);
    assert_eq!(state().hover(7).selected, 0);
}

#[test]
fn key_13_a_key_press_replaces_the_modifiers_the_request_reported() {
    // Shift was held when the link was clicked but released before the
    // picker had the keyboard: no release event arrives, and Enter without
    // Shift opens normally.
    let state = state().with_held(wye_core::Modifiers::from_slice(&[
        wye_core::Modifier::Shift,
    ]));
    assert_ne!(state.hint(), "");
    let (state, effect) = state.key(&key("Return", &[]));
    assert!(!chosen(&effect).target.contains("private"), "{effect:?}");
    assert_eq!(state.hint(), "");
}

#[test]
fn pick_33_the_labelled_open_menu_entry_ignores_shift() {
    let state = state().with_held(Modifiers::from_slice(&[Modifier::Shift]));
    assert_eq!(
        chosen(&state.tile_action(0, "open")).target,
        r#"{"app":"firefox.desktop"}"#
    );
}
