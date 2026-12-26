//! The kit under a real GTK: a value the store pushes is never written back
//! (SET-06, BLK-04, BLK-06), rows built again leave no handler on the store,
//! and the checklist keeps the keyboard focus on its row when the list is
//! built again (BLK-15). The host checks that need a display run here too
//! (ONB-05, ONB-06, SCR-10, SET-06, SCR-07, TRAY-08, DLG-APP-03, PICK-27, PIPE-13, RUL-12, DLG-TST-03,
//! SHOWN-09).
//!
//! GTK needs a display and lives on the thread that initialised it, so the
//! test runs itself again in a child on a private Xvfb (as `--self-test`
//! does), with every check in that one child. It fails without `Xvfb` on
//! `PATH`: the dev shell and the flake's `test` check both have it.

use std::process::Command;

use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::json;
use wye_ui_model::settings::menu::Surface;

use super::checklist::{Checklist, ChecklistItem};
use super::choice_row::ChoiceRow;
use super::radio_row::RadioRow;
use super::target_row::TargetRow;
use super::{row, switch_row};
use crate::selftest::display::Display;
use crate::settings::store::SettingsStore;
use crate::settings::store::tests::store_with;

/// Set in the child that runs the checks.
const CHILD: &str = "WYE_GTK_KIT_TEST";
/// This test, as libtest names it.
const NAME: &str = "widgets::gtk_tests::kit_under_gtk";

/// The child draws with the cairo renderer, as the self-test does: Xvfb has
/// no GPU.
#[test]
fn kit_under_gtk() {
    if std::env::var_os(CHILD).is_some() {
        gtk::init().expect("GTK on the private display");
        adw::init().expect("libadwaita");
        an_unknown_value_is_never_written_back();
        rows_built_again_leave_no_handler();
        the_checklist_keeps_the_focus_on_its_row();
        an_icon_button_keeps_its_own_class();
        crate::picker::panel_checks::pick_27_a_replaced_tile_is_freed();
        crate::onboarding::gtk_checks::onb_05_a_refused_finish_returns_to_editing();
        crate::onboarding::gtk_checks::onb_06_a_waiting_done_can_be_closed_early();
        let app = application();
        crate::history::gtk_checks::dlg_his_01_a_late_failure_still_shows(&app);
        crate::history::gtk_checks::set_06_a_quit_waits_for_turn_on(&app);
        crate::settings::sheets::app_chooser::gtk_checks::dlg_app_03_browse_keeps_the_checked_apps(
            &app,
        );
        crate::script_editor::stop_checks::scr_10_a_saved_script_settles_the_open_question(&app);
        crate::script_editor::stop_checks::scr_10_a_failed_save_asks_again_with_the_reason(&app);
        crate::script_editor::stop_checks::scr_10_a_cancelled_question_stays_cancelled(&app);
        crate::script_editor::stop_checks::scr_07_a_saved_retry_hides_the_failure(&app);
        crate::app::gtk_checks::scr_10_a_draining_quit_freezes_the_script_editor(&app);
        crate::tray_menu::gtk_checks::tray_08_a_close_before_the_map_answers_the_opening(&app);
        crate::tray_menu::gtk_checks::tray_08_a_close_whose_reply_is_lost_stays_closed(&app);
        crate::tray_menu::gtk_checks::key_50_quit_takes_the_hosts_own_quit(&app);
        crate::onboarding::browsers_checks::shown_09_the_browsers_step_explains_the_last_box_once();
        crate::onboarding::pages_checks::onb_05_each_extension_row_opens_its_store();
        crate::rules::editor::gtk_checks::rul_12_open_in_follows_the_installed_browsers(&app);
        crate::rules::tester_sheet::gtk_checks::dlg_tst_03_a_refilled_source_list_keeps_the_result(
            &app,
        );
        crate::script_editor::stop_checks::scr_04_a_late_rule_name_runs_the_test_again(&app);
        crate::script_editor::stop_checks::scr_01_an_earlier_opening_cannot_rename_the_same_rule(
            &app,
        );
        crate::script_editor::stop_checks::scr_10_a_stop_question_offers_no_way_back(&app);
        crate::script_editor::stop_checks::scr_10_a_stop_during_a_save_asks_once_it_is_answered(
            &app,
        );
        crate::script_editor::stop_checks::scr_10_a_stop_does_not_wait_for_ever_on_a_save(&app);
        crate::script_editor::stop_checks::scr_10_a_stop_outlives_open_switch_questions(&app);
        crate::script_editor::stop_checks::scr_10_a_save_answered_after_the_stop_gave_up_settles_the_stop(
            &app,
        );
        crate::app::gtk_checks::pipe_13_a_quit_refuses_new_picker_requests(&app);
        crate::app::gtk_checks::set_06_a_stop_drains_beside_the_editor_question(&app);
        return;
    }
    let display = Display::launch()
        .expect("Xvfb starts")
        .expect("Xvfb on PATH: run the tests in `nix develop`");
    let status = Command::new(std::env::current_exe().expect("the test binary"))
        .args([NAME, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .env("DISPLAY", display.name())
        .env("GDK_BACKEND", "x11")
        .env("GSETTINGS_BACKEND", "memory")
        .env("NO_AT_BRIDGE", "1")
        .env("GSK_RENDERER", "cairo")
        .status()
        .expect("the child runs");
    assert!(status.success(), "the GTK checks failed: {status}");
}

/// Styling an icon button keeps the class GTK gives it, which the theme draws
/// it by.
fn an_icon_button_keeps_its_own_class() {
    let button = super::button_row::icon_button("user-trash-symbolic", "Remove", "Remove Slack");
    for class in ["image-button", "flat", "circular"] {
        assert!(button.has_css_class(class), "{class}");
    }
}

/// A started application the checks put their windows in.
fn application() -> adw::Application {
    let app = adw::Application::builder()
        .application_id("dev.soldunov.wye.Test")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>)
        .expect("the application starts");
    app
}

/// SET-06: a value a newer Wye wrote shows as the default and stays in the
/// file until the user chooses.
fn an_unknown_value_is_never_written_back() {
    let store = store_with(&json!({
        "general": {"tray-icon": "newer"},
        "picker": {"icon-size": "huge"}
    }));
    let choice = ChoiceRow::new(
        "Tray icon",
        "",
        &[("primary-browser", "Primary Browser"), ("wye", "Wye")],
    );
    choice.bind(&store, "general.tray-icon", "primary-browser");
    let radio = RadioRow::new("Icon size", "", &[("small", "Small"), ("large", "Large")]);
    radio.bind(&store, "picker.icon-size", "large");
    // Another change makes both show the store again.
    store.set_value("general.show-tray-icon", json!(false));
    assert_eq!(store.string_value("general.tray-icon", ""), "newer");
    assert_eq!(store.string_value("picker.icon-size", ""), "huge");
    assert_eq!(choice.row().selected(), 0, "shown as the default");
    assert_eq!(radio.toggles().active_name().as_deref(), Some("large"));
    // The user's choice is saved.
    choice.row().set_selected(1);
    radio.toggles().set_active_name(Some("small"));
    assert_eq!(store.string_value("general.tray-icon", ""), "wye");
    assert_eq!(store.string_value("picker.icon-size", ""), "small");
}

/// Whether anything still follows `store`'s `changed`.
fn followed(store: &SettingsStore) -> bool {
    let changed = glib::subclass::SignalId::lookup("changed", SettingsStore::static_type())
        .expect("the store's signal");
    glib::signal::signal_has_handler_pending(store, changed, None, true)
}

/// Rows a page builds again (the Apps page's services, the expansion
/// sheet's domains) must not stay connected to the store for its life.
fn rows_built_again_leave_no_handler() {
    let store = store_with(&json!({}));
    for _ in 0..3 {
        let switch = switch_row::switch_row("Switch", "");
        switch_row::bind(&store, &switch, "general.show-tray-icon", true);
        let target = TargetRow::new("Browser", "", Surface::Browsers);
        target.bind(&store, "browsers.primary", &json!({"picker": true}));
        let label = gtk::Label::new(None);
        row::follow_writable(&store, &label, |_| true);
        assert!(followed(&store));
        drop((switch, target, label));
        store.set_value("general.show-tray-icon", json!(false));
        assert!(!followed(&store), "a dropped row still follows the store");
    }
}

fn item(key: &str, checked: bool) -> ChecklistItem {
    ChecklistItem {
        key: key.to_owned(),
        title: key.to_uppercase(),
        subtitle: String::new(),
        icon: String::new(),
        badge: None,
        checked,
        extra: None,
    }
}

/// BLK-15: the list is built again after every change; the focus stays on
/// the row it was on, wherever that row lands.
fn the_checklist_keeps_the_focus_on_its_row() {
    let checklist = Checklist::new();
    let window = gtk::Window::builder().child(checklist.widget()).build();
    checklist.set_items(&[item("a", true), item("b", true), item("c", false)]);
    window.present();
    while glib::MainContext::default().iteration(false) {}
    let check = checklist.check_of("b").expect("row b");
    check.grab_focus();
    // Moved up (Alt+Up), then unchecked: rebuilt both times.
    checklist.set_items(&[item("b", true), item("a", true), item("c", false)]);
    let focus = gtk::prelude::GtkWindowExt::focus(&window);
    assert_eq!(
        focus.as_ref(),
        checklist.check_of("b").map(Cast::upcast).as_ref()
    );
    checklist.set_items(&[item("a", true), item("b", false), item("c", false)]);
    let focus = gtk::prelude::GtkWindowExt::focus(&window);
    assert_eq!(
        focus.as_ref(),
        checklist.check_of("b").map(Cast::upcast).as_ref()
    );
    assert_ne!(
        checklist.check_of("b"),
        Some(check),
        "the row was built again"
    );
    let only = checklist.check_of("a").expect("row a");
    assert!(!only.is_sensitive(), "SHOWN-09: the last box stays checked");
    assert!(checklist.check_of("b").expect("row b").is_sensitive());
    window.destroy();
}
