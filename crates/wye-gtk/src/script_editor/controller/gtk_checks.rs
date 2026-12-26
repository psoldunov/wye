//! Checks of the SCR-10 stop path that need a display.

use super::*;

/// SCR-10, SET-06: the question a stop puts to an edited script over a
/// window of `app` has no Cancel and cannot be closed; Discard lets the
/// host go.
pub(crate) fn scr_10_a_stop_question_offers_no_way_back(app: &adw::Application) {
    let controller = Controller::new(app);
    controller.show(r#"{"scope": "global", "fixture": {"source": "a", "edit": "b"}}"#);
    while glib::MainContext::default().iteration(false) {}
    let stopped = Rc::new(Cell::new(false));
    let mark = Rc::clone(&stopped);
    controller.before_stop(Box::new(move || mark.set(true)));
    let window = &controller.frame.window;
    let asked = window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>()
        .expect("the question");
    assert!(!asked.has_response("cancel"));
    assert!(!asked.close(), "no way back to the editor");
    assert!(!stopped.get());
    asked.emit_by_name::<()>("response", &[&"discard"]);
    assert!(stopped.get());
    controller.save_failed(None);
    assert!(
        window.visible_dialog().is_none(),
        "no second question after Discard"
    );
    window.destroy();
}

/// SCR-07: in the editor of `app`, the banner of a failed save goes once a
/// retry saved the script.
pub(crate) fn scr_07_a_saved_retry_hides_the_failure(app: &adw::Application) {
    let controller = Controller::new(app);
    controller.show(r#"{"scope": "global", "fixture": {"source": "a", "edit": "b"}}"#);
    controller.save_failed(Some("The script was not saved."));
    assert!(controller.frame.error.is_revealed());
    controller.save();
    assert!(!controller.frame.error.is_revealed());
    controller.frame.window.destroy();
}

/// How long the checks let a stop wait for a save that does not answer.
const SHORT_WAIT: Duration = Duration::from_millis(50);

/// An edited script over a window of `app` whose save is on its way when a
/// stop arrives, and whether the stop has let the host go. The stop waits
/// [`SHORT_WAIT`] for the save, by the production timer.
fn stopped_mid_save(app: &adw::Application) -> (Rc<Controller>, Rc<Cell<bool>>) {
    let controller = Controller::new(app);
    controller.show(r#"{"scope": "global", "fixture": {"source": "a", "edit": "b"}}"#);
    while glib::MainContext::default().iteration(false) {}
    {
        let mut state = controller.state.borrow_mut();
        state.session = state.session.write_started();
        state.busy = true;
    }
    controller.stop_wait.set(SHORT_WAIT);
    let stopped = Rc::new(Cell::new(false));
    let mark = Rc::clone(&stopped);
    controller.before_stop(Box::new(move || mark.set(true)));
    assert!(controller.frame.window.visible_dialog().is_none());
    assert!(!stopped.get(), "not before the save is answered");
    (controller, stopped)
}

/// Run the main loop until the stop's question is up over `controller`.
fn wait_for_question(controller: &Controller) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while controller.frame.window.visible_dialog().is_none() {
        assert!(std::time::Instant::now() < deadline, "no question came");
        glib::MainContext::default().iteration(false);
    }
}

/// SCR-10, SET-06: a stop parked on a save that never answers asks about
/// the edits once the wait has passed, with Save off, and Discard lets the
/// host go. Only the stop's own timer runs.
pub(crate) fn scr_10_a_stop_does_not_wait_for_ever_on_a_save(app: &adw::Application) {
    let (hung, stopped) = stopped_mid_save(app);
    wait_for_question(&hung);
    assert!(!offers_save(&hung), "a save is still out");
    assert!(!stopped.get());
    hung.frame
        .window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>()
        .expect("the question")
        .emit_by_name::<()>("response", &[&"discard"]);
    assert!(stopped.get());
    hung.frame.window.destroy();
}

/// SCR-10, SET-06: the question a stop put up after giving up on a save
/// is refreshed when that save answers: Save is on again after a failure
/// or an older text, and the host goes when all of it was saved.
pub(crate) fn scr_10_a_save_answered_after_the_stop_gave_up_settles_the_stop(
    app: &adw::Application,
) {
    let (older, stopped) = stopped_mid_save(app);
    wait_for_question(&older);
    older.saved("older");
    assert!(offers_save(&older), "the newer text can be saved");
    assert!(!stopped.get());
    older.frame.window.destroy();

    let (failed, stopped) = stopped_mid_save(app);
    wait_for_question(&failed);
    failed.save_failed(Some("The script was not saved."));
    assert!(offers_save(&failed), "saving can be tried again");
    assert!(!stopped.get());
    failed.frame.window.destroy();

    let (whole, stopped) = stopped_mid_save(app);
    wait_for_question(&whole);
    whole.saved("b");
    assert!(whole.frame.window.visible_dialog().is_none());
    assert!(stopped.get(), "nothing left to ask about");
    whole.frame.window.destroy();
}

/// SCR-10, SET-06: a stop that finds switch questions to other scripts
/// open, stacked, retires all of them: no answer to one opens a script or
/// drops the stop, and the close button cannot either; the host goes once
/// the save is answered.
pub(crate) fn scr_10_a_stop_outlives_open_switch_questions(app: &adw::Application) {
    let controller = Controller::new(app);
    controller.show(r#"{"scope": "global", "fixture": {"source": "a", "edit": "b"}}"#);
    while glib::MainContext::default().iteration(false) {}
    {
        let mut state = controller.state.borrow_mut();
        state.session = state.session.write_started();
        state.busy = true;
    }
    controller.show("rule:other");
    let first = controller
        .frame
        .window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>()
        .expect("the switch question");
    controller.show("rule:third");
    let second = controller
        .frame
        .window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>()
        .expect("the second switch question");
    assert_ne!(first, second, "the questions are stacked");
    let stopped = Rc::new(Cell::new(false));
    let mark = Rc::clone(&stopped);
    controller.before_stop(Box::new(move || mark.set(true)));
    assert!(
        controller.frame.window.visible_dialog().is_none(),
        "every switch question is retired"
    );
    for question in [&second, &first] {
        question.emit_by_name::<()>("response", &[&"discard"]);
    }
    assert!(
        controller.state.borrow().document.is_dirty(),
        "no answer dropped the edits"
    );
    controller.show("rule:fourth");
    assert_eq!(
        controller.state.borrow().scope,
        Some(ScriptScope::Global),
        "no answer opened another script"
    );
    controller.frame.window.close();
    assert!(controller.frame.window.visible_dialog().is_none());
    assert!(!stopped.get(), "not before the save is answered");
    controller.saved("b");
    assert!(stopped.get(), "the stop kept what it waited for");
    controller.frame.window.destroy();
}

/// Whether the question over `controller`'s window offers Save.
fn offers_save(controller: &Controller) -> bool {
    controller
        .frame
        .window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>()
        .expect("the question")
        .is_response_enabled("save")
}

/// SCR-10, SET-06: a stop that finds a save on its way asks once it is
/// answered. A refusal disables Save only for the current text. The host
/// goes ahead without asking if all edits were saved.
///
/// `app` is the running GTK self-test application.
pub(crate) fn scr_10_a_stop_during_a_save_asks_once_it_is_answered(app: &adw::Application) {
    let (older, stopped) = stopped_mid_save(app);
    older.saved("older");
    assert!(offers_save(&older), "the newer text can be saved");
    assert!(!stopped.get());
    older.frame.window.destroy();

    let (failed, stopped) = stopped_mid_save(app);
    failed.save_failed(Some("The script was not saved."));
    assert!(offers_save(&failed), "saving can be tried again");
    assert!(!stopped.get());
    failed.frame.window.destroy();

    let (edited, stopped) = stopped_mid_save(app);
    edited.syntax_refused("older", "line 1: unexpected end");
    assert!(
        offers_save(&edited),
        "a refusal for the older text is obsolete"
    );
    assert!(!stopped.get());
    edited.frame.window.destroy();

    let (broken, stopped) = stopped_mid_save(app);
    broken.syntax_refused("b", "line 1: unexpected end");
    assert!(!offers_save(&broken), "known not to compile");
    assert!(!stopped.get());
    broken.frame.window.destroy();

    let (whole, stopped) = stopped_mid_save(app);
    whole.saved("b");
    assert!(stopped.get(), "nothing left to ask about");
    whole.frame.window.destroy();
}

/// SCR-01: an earlier opening's name cannot replace the one now shown in `app`.
pub(crate) fn scr_01_an_earlier_opening_cannot_rename_the_same_rule(app: &adw::Application) {
    let controller = Controller::new(app);
    controller.show(r#"{"scope":"rule:example","fixture":{"source":""}}"#);
    let opening = controller.state.borrow().session.opening();
    controller.show(r#"{"scope":"rule:example","ruleName":"Current","fixture":{"source":""}}"#);
    let scope = ScriptScope::Rule("example".into());
    controller.named(opening, "Old".into());
    assert_eq!(
        controller.state.borrow().title,
        opening::title(&scope, Some("Current")),
    );
    controller.frame.window.destroy();
}

/// SCR-04: the rule's name is an input of the test in `app`, so one that
/// arrives after the first run retires that run and tests again.
pub(crate) fn scr_04_a_late_rule_name_runs_the_test_again(app: &adw::Application) {
    let controller = Controller::new(app);
    controller.show(r#"{"scope":"rule:example","fixture":{"source":"","run":{"ok":true}}}"#);
    let (opening, unnamed) = {
        let mut state = controller.state.borrow_mut();
        state.result = ResultView::default();
        let (session, ticket) = state.session.test_started();
        state.session = session;
        (session.opening(), ticket)
    };
    controller.named(opening, "Example".into());
    let state = controller.state.borrow();
    assert!(!state.session.accepts_test(unnamed));
    assert_ne!(state.result, ResultView::default());
    drop(state);
    controller.frame.window.destroy();
}
