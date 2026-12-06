//! The editor's state and what it does: open a script (SCR-01), follow the
//! edits (SCR-07), run the test as the user types (SCR-04), save, revert and
//! reload (SCR-08), and ask before unsaved changes go (SCR-10). The calls to
//! the service are in [`super::calls`]; with a fixture none are made.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use wye_api::actions::ScriptScope;

use super::document::{self, Document, SourceChoice};
use super::frame::{Frame, action, page};
use super::opening::{self, Fixture, Opening};
use super::pending::Loads;
use super::readiness::Readiness;
use super::result::{self, ResultView};
use super::unsaved::{self, Answer};
use crate::service::Subscription;

/// SCR-04: how long typing pauses before the test runs.
const RUN_DELAY: Duration = Duration::from_millis(300);

/// SET-06, SCR-10: how long a stop waits for a save in flight before it asks
/// about the edits instead, the drain's own bound; the host ends
/// [`crate::host::TERM_GRACE`] after the signal whatever is answered, so a
/// save that hangs must not spend the time the question needs.
const STOP_SAVE_WAIT: Duration = Duration::from_secs(5);

/// What follows a save the SCR-10 question asked for, or a Discard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum After {
    /// Close the window (its close button, Escape, Ctrl+W).
    Close,
    /// Open another script (a `ShowWindow` for a different scope).
    Open(String),
    /// Let the host quit (`Windows1.Quit`).
    Quit(Quit),
    /// Let the host stop (`SIGTERM`): the question has no Cancel.
    Stop(Quit),
}

/// What quits the host.
type QuitHost = Box<dyn FnOnce()>;

/// The host's quit, held while the SCR-10 question waits; it runs once.
#[derive(Clone)]
pub struct Quit(Rc<Cell<Option<QuitHost>>>);

impl Quit {
    fn new(quit: QuitHost) -> Self {
        Self(Rc::new(Cell::new(Some(quit))))
    }

    fn run(&self) {
        if let Some(quit) = self.0.take() {
            quit();
        }
    }
}

impl std::fmt::Debug for Quit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Quit")
    }
}

impl PartialEq for Quit {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Quit {}

/// What the window shows, besides the widgets' own state.
#[derive(Debug, Default)]
pub struct State {
    pub scope: Option<ScriptScope>,
    pub rule_name: Option<String>,
    /// SCR-01's full title.
    pub title: String,
    pub document: Document,
    /// The self-test's data in place of the service.
    pub fixture: Option<Fixture>,
    pub result: ResultView,
    /// SCR-08: the `GetScript` requests, and the change on disk still to read.
    pub loads: Loads,
    pub readiness: Readiness,
    pub test_url: String,
    /// The source app's desktop ID; empty for none.
    pub source_app: String,
    pub choices: Vec<SourceChoice>,
    /// A save is in flight.
    pub busy: bool,
}

/// The window and its state.
pub struct Controller {
    pub(super) frame: Frame,
    pub(super) me: Weak<Self>,
    pub(super) state: RefCell<State>,
    /// Counts openings, so a late answer for an earlier script is dropped.
    pub(super) generation: Cell<u64>,
    /// Counts test runs, so a late answer never replaces a newer one.
    pub(super) run: Cell<u64>,
    /// Widgets are being filled by code, not by the user.
    filling: Cell<bool>,
    pending_run: RefCell<Option<glib::SourceId>>,
    /// SCR-10: answered, so the close that follows is not asked about again.
    close_confirmed: Cell<bool>,
    /// SCR-10: Save was chosen in the question; this follows once it went through.
    after_save: RefCell<Option<After>>,
    /// SCR-10: a service manager's stop is under way, so no other question
    /// may take over what it waits for.
    stopping: Cell<bool>,
    /// SCR-08: `ScriptFileChanged`, followed while the host runs.
    pub(super) subscription: RefCell<Option<Subscription>>,
    save_action: gio::SimpleAction,
    revert_action: gio::SimpleAction,
}

impl std::fmt::Debug for Controller {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Controller")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// `document` once a result is in: `compiled` is the source that was
/// compiled, refused when `syntax_error`. A result that compiled nothing, or
/// compiled, keeps what was refused before (SCR-07).
pub(super) fn judged(document: &Document, compiled: Option<&str>, syntax_error: bool) -> Document {
    compiled
        .filter(|_| syntax_error)
        .map_or_else(|| document.clone(), |source| document.refusing(source))
}

/// `then` on the controller behind `me`, if it is still there.
fn on(me: &Weak<Controller>, then: impl Fn(&Controller) + 'static) -> impl Fn() + 'static {
    let me = me.clone();
    move || {
        if let Some(controller) = me.upgrade() {
            then(&controller);
        }
    }
}

impl Controller {
    pub fn new(app: &adw::Application) -> Rc<Self> {
        let controller = Rc::new_cyclic(|me: &Weak<Self>| {
            let frame = Frame::new(app);
            let save_action = frame.add_action(action::SAVE, on(me, Self::save));
            let revert_action = frame.add_action(action::REVERT, on(me, Self::reload));
            frame.add_action(action::RUN_TEST, on(me, Self::run_test));
            frame.add_action(
                action::REFERENCE,
                on(me, |this| {
                    let split = &this.frame.split;
                    split.set_show_sidebar(!split.shows_sidebar());
                }),
            );
            Self {
                frame,
                me: me.clone(),
                state: RefCell::default(),
                generation: Cell::new(0),
                run: Cell::new(0),
                filling: Cell::new(false),
                pending_run: RefCell::default(),
                close_confirmed: Cell::new(false),
                after_save: RefCell::default(),
                stopping: Cell::new(false),
                subscription: RefCell::default(),
                save_action,
                revert_action,
            }
        });
        controller.connect();
        controller
    }

    /// `then` on this controller later, if it is still there.
    pub(super) fn later(&self, then: impl Fn(&Self) + 'static) -> impl Fn() + 'static {
        on(&self.me, then)
    }

    fn connect(&self) {
        let frame = &self.frame;
        let edited = self.later(Self::edited);
        frame.code.buffer.connect_changed(move |_| edited());
        let link = self.later(Self::link_edited);
        frame.test.link.connect_changed(move |_| link());
        let source = self.later(Self::source_chosen);
        frame.test.source.connect_selected_notify(move |_| source());
        let reload = self.later(Self::reload);
        frame.external.connect_button_clicked(move |_| reload());
        let retry = self.later(Self::retry);
        frame.retry.connect_clicked(move |_| retry());
        let me = self.me.clone();
        frame.window.connect_close_request(move |_| {
            me.upgrade()
                .map_or(glib::Propagation::Proceed, |this| this.closing())
        });
        let me = self.me.clone();
        frame.test.follow_style(move || {
            me.upgrade()
                .map(|this| this.state.borrow().result.clone())
                .unwrap_or_default()
        });
    }

    /// `ShowWindow("script-editor", argument)`: show, raise and focus the
    /// window (SET-04) with the script `argument` names.
    pub fn show(&self, argument: &str) {
        let opening = match opening::parse(argument) {
            Ok(opening) => opening,
            Err(message) => {
                tracing::warn!(%message, "script editor: the argument is not valid");
                self.frame.window.present();
                return;
            }
        };
        let window = &self.frame.window;
        if opening.fixture.is_some() {
            // The self-test's next case: whatever the last one opened goes.
            if let Some(dialog) = window.visible_dialog() {
                dialog.force_close();
            }
        } else if window.is_visible() && self.state.borrow().scope.as_ref() == Some(&opening.scope)
        {
            // The script on screen: keep the edits, only raise it.
            window.present();
            return;
        } else if window.is_visible() && self.state.borrow().document.is_dirty() {
            window.present();
            self.ask(After::Open(argument.to_owned()));
            return;
        }
        self.open(opening);
        self.close_confirmed.set(false);
        window.present();
        self.apply_window_keys();
    }

    /// The self-test's `edit`, `reference` and `confirmClose`.
    fn apply_window_keys(&self) {
        let Some(fixture) = self.state.borrow().fixture.clone() else {
            return;
        };
        self.frame.split.set_show_sidebar(fixture.reference);
        if let Some(text) = &fixture.edit {
            // As the user would type it: an edit, with its undo step.
            self.frame.code.type_text(text);
        }
        if fixture.confirm_close {
            self.frame.window.close();
        }
    }

    /// Replace what the window holds with the script `opening` names, and
    /// read it (or take the self-test's). A changed source app stays; the
    /// test link is the new opening's.
    fn open(&self, opening: Opening) {
        self.generation.set(self.generation.get() + 1);
        self.cancel_run();
        *self.after_save.borrow_mut() = None;
        let title = opening::title(&opening.scope, opening.rule_name.as_deref());
        {
            let mut state = self.state.borrow_mut();
            *state = State {
                scope: Some(opening.scope.clone()),
                rule_name: opening.rule_name.clone(),
                title,
                fixture: opening.fixture.clone(),
                source_app: std::mem::take(&mut state.source_app),
                choices: std::mem::take(&mut state.choices),
                readiness: Readiness::waiting(),
                ..State::default()
            };
        }
        self.frame.error.set_revealed(false);
        self.show_title();
        self.show_result(ResultView::default(), None);
        if let Some(fixture) = opening.fixture {
            self.load_fixture(&fixture);
        } else {
            self.frame.stack.set_visible_child_name(page::LOADING);
            self.load();
            self.fetch_context(&opening.scope, opening.rule_name.is_some());
            self.listen();
        }
    }

    /// The fixture in place of `GetScript`, `GetHistory` and `GetApps`.
    fn load_fixture(&self, fixture: &Fixture) {
        let url = fixture
            .test_url
            .clone()
            .unwrap_or_else(|| result::DEFAULT_TEST_URL.to_owned());
        self.set_test_url(&url);
        self.link_arrived();
        self.set_choices(document::source_choices(&fixture.apps));
        self.loaded(&fixture.source);
        {
            let mut state = self.state.borrow_mut();
            let loads = Loads::default();
            state.loads = if fixture.external_change {
                loads.changed()
            } else {
                loads
            };
        }
        self.update_flags();
    }

    /// The script arrived: show it, and run the first test once the link is
    /// there too (SCR-04).
    fn loaded(&self, text: &str) {
        self.state.borrow_mut().document = Document::loaded(text);
        self.fill(|| self.frame.code.load(text));
        self.frame.stack.set_visible_child_name(page::EDITOR);
        self.update_flags();
        // A reload (Revert, SCR-08) runs again on the text now shown.
        let ready = {
            let mut state = self.state.borrow_mut();
            state.readiness = state.readiness.with_script();
            state.readiness.is_ready()
        };
        if ready {
            self.run_test();
        }
    }

    /// The test link arrived (`GetHistory`, or the fixture's).
    pub(super) fn link_arrived(&self) {
        let ready = {
            let mut state = self.state.borrow_mut();
            let before = state.readiness;
            state.readiness = before.with_link();
            !before.is_ready() && state.readiness.is_ready()
        };
        if ready {
            self.run_test();
        }
    }

    /// Send a new `GetScript`: it supersedes any still out, and the code
    /// area is read-only until it answers (SCR-08). Returns its ticket.
    pub(super) fn load_asked(&self) -> u64 {
        let ticket = {
            let mut state = self.state.borrow_mut();
            state.loads = state.loads.asked();
            state.loads.ticket()
        };
        self.frame.error.set_revealed(false);
        self.update_flags();
        ticket
    }

    /// The answer to the `GetScript` of `ticket` is in: the script, or why it
    /// could not be read. A superseded answer is dropped.
    pub(super) fn load_answered(&self, ticket: u64, answer: Result<String, String>) {
        let Some(loads) = self.state.borrow().loads.answered(ticket, answer.is_ok()) else {
            return;
        };
        self.state.borrow_mut().loads = loads;
        match answer {
            Ok(text) => self.loaded(&text),
            Err(sentence) => self.load_failed(&sentence),
        }
    }

    /// The script could not be read: say why. A failed reload keeps the text
    /// on screen, editable again, under a banner; a first read offers Try
    /// Again.
    fn load_failed(&self, sentence: &str) {
        if self.state.borrow().document.is_loaded() {
            self.frame
                .error
                .set_title(&format!("The script was not reloaded. {sentence}"));
            self.frame.error.set_revealed(true);
            self.update_flags();
            return;
        }
        self.frame
            .failed
            .set_description(Some(&glib::markup_escape_text(sentence)));
        self.frame.stack.set_visible_child_name(page::FAILED);
    }

    fn retry(&self) {
        self.frame.stack.set_visible_child_name(page::LOADING);
        self.load();
    }

    /// Put `url` in the Link entry without it counting as typing.
    pub(super) fn set_test_url(&self, url: &str) {
        url.clone_into(&mut self.state.borrow_mut().test_url);
        self.fill(|| self.frame.test.link.set_text(url));
    }

    /// Offer `choices` in the Source App popup.
    pub(super) fn set_choices(&self, choices: Vec<SourceChoice>) {
        let chosen = self.state.borrow().source_app.clone();
        let now = self.fill(|| self.frame.test.set_choices(&choices, &chosen));
        let mut state = self.state.borrow_mut();
        state.source_app = now;
        state.choices = choices;
    }

    /// Run `work` on the widgets as code, not as the user.
    fn fill<R>(&self, work: impl FnOnce() -> R) -> R {
        let was = self.filling.replace(true);
        let result = work();
        self.filling.set(was);
        result
    }

    fn edited(&self) {
        if self.filling.get() {
            return;
        }
        let text = self.frame.code.text();
        {
            let mut state = self.state.borrow_mut();
            state.document = state.document.edited(&text);
        }
        self.update_flags();
        self.schedule_run();
    }

    fn link_edited(&self) {
        if self.filling.get() {
            return;
        }
        self.state.borrow_mut().test_url = self.frame.test.link.text().into();
        self.schedule_run();
    }

    fn source_chosen(&self) {
        if self.filling.get() {
            return;
        }
        let index = usize::try_from(self.frame.test.source.selected()).unwrap_or(0);
        {
            let mut state = self.state.borrow_mut();
            state.source_app = index
                .checked_sub(1)
                .and_then(|index| state.choices.get(index))
                .map(|choice| choice.id.clone())
                .unwrap_or_default();
        }
        self.schedule_run();
    }

    /// SCR-04: run the test once typing pauses.
    fn schedule_run(&self) {
        self.cancel_run();
        let me = self.me.clone();
        let id = glib::timeout_add_local_once(RUN_DELAY, move || {
            if let Some(this) = me.upgrade() {
                // It fired: nothing left to cancel.
                this.pending_run.borrow_mut().take();
                this.run_test();
            }
        });
        *self.pending_run.borrow_mut() = Some(id);
    }

    /// Drop the test waiting to run and the answer of any still running: the
    /// input or the script they were for is gone (SCR-04).
    fn cancel_run(&self) {
        self.run.set(self.run.get() + 1);
        if let Some(id) = self.pending_run.borrow_mut().take() {
            id.remove();
        }
    }

    /// Run the script on the test link (SCR-04).
    pub(super) fn run_test(&self) {
        self.cancel_run();
        let run = self.run.get() + 1;
        self.run.set(run);
        let fixture_run = self.state.borrow().fixture.as_ref().map(|fixture| {
            fixture
                .run
                .as_ref()
                .map_or_else(ResultView::default, ResultView::of)
        });
        match fixture_run {
            Some(view) => {
                let source = self.state.borrow().document.text().to_owned();
                self.show_result(view, Some(&source));
            }
            None => self.request_run(run),
        }
    }

    /// Show `view` and mark its error line (SCR-05). `compiled` is the source
    /// the result compiled, if it did: a syntax error is then about that
    /// source (SCR-07).
    pub(super) fn show_result(&self, view: ResultView, compiled: Option<&str>) {
        self.frame.test.show(&view);
        self.frame.code.mark_error(view.error_line);
        {
            let mut state = self.state.borrow_mut();
            state.document = judged(&state.document, compiled, view.syntax_error);
            state.result = view;
        }
        self.update_flags();
    }
}

/// Saving, and what closing asks first (SCR-07, SCR-10).
impl Controller {
    /// Save the script (SCR-07).
    fn save(&self) {
        if !self.can_save() {
            self.after_save.borrow_mut().take();
            return;
        }
        let fixture_text = {
            let state = self.state.borrow();
            state
                .fixture
                .is_some()
                .then(|| state.document.text().to_owned())
        };
        {
            let mut state = self.state.borrow_mut();
            state.loads = state.loads.saving();
        }
        if let Some(text) = fixture_text {
            self.saved(&text);
            return;
        }
        self.state.borrow_mut().busy = true;
        self.update_flags();
        self.request_save();
    }

    /// The save of `sent` went through. What waited for it (SCR-10) is
    /// settled now: it happens at once when nothing was typed meanwhile, and
    /// asks first otherwise.
    pub(super) fn saved(&self, sent: &str) {
        {
            let mut state = self.state.borrow_mut();
            state.document = state.document.saved_as(sent);
            state.loads = state.loads.saved();
            state.busy = false;
        }
        self.update_flags();
        let after = self.after_save.borrow_mut().take();
        if let Some(after) = after {
            self.settle(after);
        }
    }

    /// The save failed with `sentence`, if there is one to show: the window
    /// stays open (SCR-10) and the reason shows, and a close or a quit that
    /// waited for the save is called off. A stop that waited for it asks
    /// again, since the host is still stopping.
    pub(super) fn save_failed(&self, sentence: Option<&str>) {
        self.state.borrow_mut().busy = false;
        let after = self.after_save.borrow_mut().take();
        if let Some(sentence) = sentence {
            self.frame.error.set_title(sentence);
            self.frame.error.set_revealed(true);
        }
        self.update_flags();
        if let Some(after @ After::Stop(_)) = after {
            self.settle(after);
        }
    }

    /// Read the saved script again: Revert, or take the change made on disk
    /// (SCR-08). Nothing happens while a save is out. The notice of that
    /// change stays until the read succeeds.
    fn reload(&self) {
        if self.state.borrow().busy {
            return;
        }
        let fixture = self.state.borrow().fixture.clone();
        match fixture {
            Some(fixture) => self.load_fixture(&Fixture {
                external_change: false,
                ..fixture
            }),
            None => self.load(),
        }
        self.update_flags();
    }

    /// SCR-08: the script's file changed on disk.
    pub(super) fn changed_on_disk(&self) {
        {
            let mut state = self.state.borrow_mut();
            state.loads = state.loads.changed();
        }
        self.update_flags();
    }

    /// SCR-07: whether Save is on: changed text that is not known to be
    /// broken, with no save or load out.
    fn can_save(&self) -> bool {
        let state = self.state.borrow();
        state.document.can_save(state.document.is_refused()) && !state.busy && !state.loads.is_out()
    }

    /// A quit this editor agreed to is under way: the test stops and the
    /// window takes no more input, so nothing typed can be lost unasked
    /// (SCR-10).
    pub fn freeze(&self) {
        self.cancel_run();
        self.frame.window.set_sensitive(false);
    }

    /// SCR-10 for `Windows1.Quit`: with unsaved changes on screen the
    /// question comes first, and the host quits after Save (once saved) or
    /// Discard; Cancel keeps it running.
    pub fn before_quit(&self, quit: Box<dyn FnOnce()>) {
        self.settle(After::Quit(Quit::new(quit)));
    }

    /// [`Self::before_quit`] for a service manager's stop: the question
    /// offers only Save and Discard, since the host is ended either way
    /// (SCR-10). An editor frozen by a quit it agreed to has answered. A
    /// question already open (a switch to another script, a quit) is
    /// retired, and the window's close button is idle from here on, so
    /// nothing answered after this can drop the stop.
    pub fn before_stop(&self, quit: Box<dyn FnOnce()>) {
        if self.frame.window.is_sensitive() {
            self.stopping.set(true);
            if let Some(dialog) = self.frame.window.visible_dialog() {
                dialog.force_close();
            }
            self.settle(After::Stop(Quit::new(quit)));
        } else {
            quit();
        }
    }

    /// Do `leave` once the unsaved changes on screen, if any, are asked
    /// about. While a save is out it waits for the answer instead
    /// ([`Self::saved`], [`Self::save_failed`]), which decides what is left
    /// to ask about and whether Save is on.
    fn settle(&self, leave: After) {
        let on_screen = self.frame.window.is_visible();
        let (busy, dirty) = {
            let state = self.state.borrow();
            (state.busy, state.document.is_dirty())
        };
        if on_screen && busy {
            if matches!(leave, After::Stop(_)) {
                self.give_up_waiting(leave.clone(), STOP_SAVE_WAIT);
            }
            self.after_save.replace(Some(leave));
        } else if on_screen && dirty {
            self.frame.window.present();
            self.ask(leave);
        } else {
            self.perform(leave);
        }
    }

    /// SET-06, SCR-10: after `wait`, a `stop` still parked on a save that
    /// has not answered asks about the edits, with Save off while that save
    /// is out, so a hung service leaves time to answer.
    fn give_up_waiting(&self, stop: After, wait: Duration) {
        let me = self.me.clone();
        glib::timeout_add_local_once(wait, move || {
            let Some(this) = me.upgrade() else {
                return;
            };
            if this.after_save.borrow().as_ref() != Some(&stop) {
                return;
            }
            this.after_save.borrow_mut().take();
            if this.state.borrow().document.is_dirty() {
                this.frame.window.present();
                this.ask(stop);
            } else {
                this.perform(stop);
            }
        });
    }

    /// SCR-10: closing with unsaved changes asks first. Not while a stop is
    /// under way: it asks, and a second question could replace it.
    fn closing(&self) -> glib::Propagation {
        if self.stopping.get() && !self.close_confirmed.get() {
            return glib::Propagation::Stop;
        }
        if self.close_confirmed.replace(false) || !self.state.borrow().document.is_dirty() {
            self.cancel_run();
            return glib::Propagation::Proceed;
        }
        self.ask(After::Close);
        glib::Propagation::Stop
    }

    /// SCR-10: ask about the unsaved changes; Save or Discard then does
    /// `after`, Cancel nothing.
    fn ask(&self, after: After) {
        let (title, broken) = {
            let state = self.state.borrow();
            (state.title.clone(), state.document.is_refused())
        };
        let question = unsaved::Question {
            can_save: self.can_save(),
            syntax_error: broken,
            stopping: matches!(after, After::Stop(_)),
        };
        let me = self.me.clone();
        unsaved::ask(&self.frame.window, &title, question, move |answer| {
            let Some(this) = me.upgrade() else {
                return;
            };
            match answer {
                Answer::Save => {
                    *this.after_save.borrow_mut() = Some(after.clone());
                    this.save();
                }
                Answer::Discard => this.perform(after.clone()),
            }
        });
    }

    /// Do what `after` says once the unsaved changes are settled: close,
    /// let the host go, or open the next script in place of the edits, which
    /// were answered for.
    fn perform(&self, after: After) {
        match after {
            After::Close => {
                self.close_confirmed.set(true);
                self.frame.window.close();
            }
            After::Quit(quit) | After::Stop(quit) => quit.run(),
            After::Open(argument) => {
                let fresh = self.state.borrow().document.saved();
                self.state.borrow_mut().document = fresh;
                self.show(&argument);
            }
        }
    }

    /// The title, Save, Revert, the banner and the tooltip from the state.
    fn update_flags(&self) {
        let can_save = self.can_save();
        let state = self.state.borrow();
        let dirty = state.document.is_dirty();
        let loading = state.loads.is_out();
        self.save_action.set_enabled(can_save);
        self.revert_action
            .set_enabled(dirty && !state.busy && !loading);
        self.frame.code.view.set_editable(!loading);
        self.frame.external.set_sensitive(!state.busy);
        let tooltip = if state.document.is_refused() {
            "Fix the syntax error to save"
        } else {
            "Save (Ctrl+S)"
        };
        self.frame.save.set_tooltip_text(Some(tooltip));
        self.frame.external.set_title(if dirty {
            "The script changed on disk. Reloading discards your changes."
        } else {
            "The script changed on disk."
        });
        self.frame.external.set_revealed(state.loads.is_unread());
        drop(state);
        self.show_title();
    }

    /// SCR-01 in the window's title; the scope below the name in the header,
    /// with "Edited" while there are unsaved changes.
    fn show_title(&self) {
        let state = self.state.borrow();
        let title = if state.title.is_empty() {
            "Transform Script"
        } else {
            &state.title
        };
        self.frame.window.set_title(Some(title));
        let (name, scope) = title.split_once(" \u{2014} ").unwrap_or((title, ""));
        self.frame.heading.set_title(name);
        let subtitle = if state.document.is_dirty() {
            format!("{scope} \u{b7} Edited")
        } else {
            scope.to_owned()
        };
        self.frame.heading.set_subtitle(&subtitle);
    }

    /// A rule's name arrived for the title (SCR-01).
    pub(super) fn named(&self, scope: &ScriptScope, name: String) {
        {
            let mut state = self.state.borrow_mut();
            if state.scope.as_ref() != Some(scope) {
                return;
            }
            state.title = opening::title(scope, Some(&name));
            state.rule_name = Some(name);
        }
        self.show_title();
    }
}

/// Checks that need a display; `widgets::gtk_tests` runs them.
#[cfg(test)]
pub(crate) mod gtk_checks {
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
        let after = After::Stop(Quit::new(Box::new(|| {})));
        *controller.after_save.borrow_mut() = Some(after);
        controller.save_failed(None);
        let again = window
            .visible_dialog()
            .and_downcast::<adw::AlertDialog>()
            .expect("asked again after the failed save");
        assert!(!again.has_response("cancel"));
        window.destroy();
    }

    /// An edited script over a window of `app` whose save is on its way when a
    /// stop arrives, and whether the stop has let the host go.
    fn stopped_mid_save(app: &adw::Application) -> (Rc<Controller>, Rc<Cell<bool>>) {
        let controller = Controller::new(app);
        controller.show(r#"{"scope": "global", "fixture": {"source": "a", "edit": "b"}}"#);
        while glib::MainContext::default().iteration(false) {}
        {
            let mut state = controller.state.borrow_mut();
            state.loads = state.loads.saving();
            state.busy = true;
        }
        let stopped = Rc::new(Cell::new(false));
        let mark = Rc::clone(&stopped);
        controller.before_stop(Box::new(move || mark.set(true)));
        assert!(controller.frame.window.visible_dialog().is_none());
        assert!(!stopped.get(), "not before the save is answered");
        (controller, stopped)
    }

    /// SCR-10, SET-06: a stop parked on a save that never answers asks about
    /// the edits once `wait` has passed, with Save off, and Discard lets the
    /// host go.
    pub(crate) fn scr_10_a_stop_does_not_wait_for_ever_on_a_save(app: &adw::Application) {
        let (hung, stopped) = stopped_mid_save(app);
        let stop = hung
            .after_save
            .borrow()
            .clone()
            .expect("the stop is parked");
        hung.give_up_waiting(stop, Duration::from_millis(50));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while hung.frame.window.visible_dialog().is_none() {
            assert!(std::time::Instant::now() < deadline, "no question came");
            glib::MainContext::default().iteration(false);
        }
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

    /// SCR-10, SET-06: a stop that finds the switch question to another
    /// script open retires it, and the close button cannot drop the stop; the
    /// host goes once the save is answered.
    pub(crate) fn scr_10_a_stop_outlives_an_open_switch_question(app: &adw::Application) {
        let controller = Controller::new(app);
        controller.show(r#"{"scope": "global", "fixture": {"source": "a", "edit": "b"}}"#);
        while glib::MainContext::default().iteration(false) {}
        {
            let mut state = controller.state.borrow_mut();
            state.loads = state.loads.saving();
            state.busy = true;
        }
        controller.show("rule:other");
        assert!(
            controller.frame.window.visible_dialog().is_some(),
            "the switch question"
        );
        let stopped = Rc::new(Cell::new(false));
        let mark = Rc::clone(&stopped);
        controller.before_stop(Box::new(move || mark.set(true)));
        assert!(
            controller.frame.window.visible_dialog().is_none(),
            "the switch question is retired"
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
    /// answered, with Save on, when older text was saved or the save failed,
    /// and lets the host go unasked when all of it was saved.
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
}
