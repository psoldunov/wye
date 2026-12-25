use super::*;

const MENU: &str = r#"{
  "icon": {"kind": "picker"},
  "visible": true,
  "items": [
    {"id": "header-primary", "kind": "header", "label": "Open links in"},
    {"id": "primary:picker", "kind": "radio", "label": "Picker", "shortcut": "P", "checked": true},
    {"id": "primary:one", "kind": "radio", "label": "One", "shortcut": "1", "icon": "firefox"},
    {"id": "primary:two", "kind": "radio", "label": "Two", "shortcut": "2", "enabled": false},
    {"id": "sep-1", "kind": "separator"},
    {"id": "more", "kind": "submenu", "label": "More", "children": [
      {"id": "history", "kind": "action", "label": "History…"},
      {"id": "recent", "kind": "submenu", "label": "Recent Links", "children": [
        {"id": "recent:7", "kind": "action", "label": "example.com/seven"}
      ]},
      {"id": "none", "kind": "submenu", "label": "None", "children": [
        {"id": "nothing", "kind": "submenu", "label": "Nothing"}
      ]}
    ]},
    {"id": "empty", "kind": "submenu", "label": "Empty"},
    {"id": "settings", "kind": "action", "label": "Settings…", "shortcut": "Ctrl+,"}
  ],
  "placement": {"output": "DP-1", "x": 10, "y": 20}
}"#;

fn view() -> MenuView {
    MenuView::parse(MENU).expect("a menu")
}

#[test]
fn the_payload_is_the_tray_menu_and_the_pointer_tray_08() {
    let view = view();
    assert_eq!(view.rows.len(), 8);
    assert_eq!(
        view.placement,
        Some(Placement {
            output: "DP-1".into(),
            x: 10,
            y: 20,
        })
    );
    let bare = MenuView::parse(r#"{"icon":{"kind":"app"},"visible":true,"items":[]}"#)
        .expect("no placement");
    assert!(bare.placement.is_none());
    assert!(MenuView::parse("[]").is_err());
}

#[test]
fn only_enabled_actions_and_radios_can_be_chosen() {
    let view = view();
    let selectable: Vec<_> = view
        .rows
        .iter()
        .filter(|row| row.selectable)
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(selectable, ["primary:picker", "primary:one", "settings"]);
    assert!(view.is_selectable("history"), "submenu entries count");
    assert!(!view.is_selectable("primary:two"));
    assert!(!view.is_selectable("header-primary"));
    assert!(!view.is_selectable("nothing"));
}

#[test]
fn a_submenu_opens_only_with_entries_tray_15() {
    let view = view();
    let more = view.rows.iter().find(|row| row.id == "more").expect("more");
    assert!(more.opens);
    assert_eq!(more.children[0].id, "history");
    let empty = view
        .rows
        .iter()
        .find(|row| row.id == "empty")
        .expect("empty");
    assert!(!empty.opens);
}

#[test]
fn a_submenu_nests_in_a_submenu_tray_15() {
    let view = view();
    let more = view.rows.iter().find(|row| row.id == "more").expect("more");
    let recent = more
        .children
        .iter()
        .find(|row| row.id == "recent")
        .expect("recent");
    assert!(recent.opens);
    assert_eq!(recent.kind, "submenu");
    assert_eq!(recent.children[0].id, "recent:7");
    assert!(view.is_selectable("recent:7"));
    let none = more
        .children
        .iter()
        .find(|row| row.id == "none")
        .expect("none");
    assert!(none.opens, "a submenu with an entry opens");
    assert!(!none.children[0].opens, "an empty nested submenu does not");
}

/// The cases `frontends/gnome-shell/test-model.mjs` runs too.
#[derive(Deserialize)]
struct Cases {
    menu: serde_json::Value,
    keys: Vec<KeyCase>,
    held: Vec<HeldCase>,
}

#[derive(Debug, Deserialize)]
struct KeyCase {
    key: String,
    held: Vec<String>,
    chooses: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HeldCase {
    held: Vec<String>,
    opens: bool,
}

/// The modifiers `names` name.
fn modifiers(names: &[String]) -> Modifiers {
    let held: Vec<Modifier> = names
        .iter()
        .map(|name| name.parse().expect("a name"))
        .collect();
    Modifiers::from_slice(&held)
}

#[test]
fn keys_and_held_modifiers_act_as_the_shared_cases_say_tray_20_key_51() {
    let cases: Cases = serde_json::from_str(include_str!("../../../wye-core/src/tray/cases.json"))
        .expect("the cases");
    let view = MenuView::parse(&cases.menu.to_string()).expect("a menu");
    for case in cases.keys {
        assert_eq!(
            view.accelerator(&case.key, modifiers(&case.held)),
            case.chooses.as_deref(),
            "{case:?}"
        );
    }
    for case in cases.held {
        assert_eq!(view.opens(modifiers(&case.held)), case.opens, "{case:?}");
    }
}
