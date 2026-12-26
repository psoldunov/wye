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
use wye_ui_model::script_editor::document::{self, Document, SourceChoice};
use wye_ui_model::script_editor::opening::{self, Fixture, Opening};
use wye_ui_model::script_editor::readiness::Readiness;
use wye_ui_model::script_editor::result::{self, ResultView};
use wye_ui_model::script_editor::session::Session;

use super::frame::{Frame, action, page};
use super::unsaved::{self, Answer, Leaving};
use crate::service::Subscription;

/// SCR-04: how long typing pauses before the test runs.
const RUN_DELAY: Duration = Duration::from_millis(300);

/// SET-06, SCR-10: how long a stop waits for a save in flight before it asks
/// about the edits instead, the drain's own bound; the host ends
/// [`crate::host::TERM_GRACE`] after the signal whatever is answered, so a
/// save that hangs must not spend the time the question needs.
const STOP_SAVE_WAIT: Duration = Duration::from_secs(5);

/// What follows a save the SCR-10 question asked for, or a Discard.
#[derive(Clone)]
pub enum After {
    /// Close the window (its close button, Escape, Ctrl+W).
    Close,
    /// Open another script (a `ShowWindow` for a different scope).
    Open(String),
    /// Let the host quit (`Windows1.Quit`).
    Quit(Quit),
    /// Let the host stop (`SIGTERM`): the question has no Cancel. What
    /// stops is [`Controller::stop`], not carried here.
    Stop,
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

    /// Whether [`Self::run`] has already consumed the host's callback.
    fn is_spent(&self) -> bool {
        let quit = self.0.take();
        let spent = quit.is_none();
        self.0.set(quit);
        spent
    }

    fn run(&self) {
        if let Some(quit) = self.0.take() {
            quit();
        }
    }
}

/// A question about unsaved changes that is up and not answered yet (SCR-10).
struct Asked {
    /// Tells its answer from the other questions'.
    id: u64,
    dialog: adw::AlertDialog,
    /// What it stands before.
    after: After,
}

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
    pub session: Session,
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
    /// Widgets are being filled by code, not by the user.
    filling: Cell<bool>,
    pending_run: RefCell<Option<glib::SourceId>>,
    /// SCR-10: answered, so the close that follows is not asked about again.
    close_confirmed: Cell<bool>,
    /// SCR-10: Save was chosen in the question; this follows once it went through.
    after_save: RefCell<Option<After>>,
    /// SCR-10: the questions that are up, the last on top, without the stop's
    /// ([`Self::resume_stop`] sees to that one).
    asked: RefCell<Vec<Asked>>,
    /// How many questions were put, for [`Asked::id`].
    questions: Cell<u64>,
    /// SCR-10: the service manager's stop, from `before_stop` until the host
    /// has gone. While it is held, no other question, save outcome or window
    /// may take over what it waits for: [`Self::resume_stop`] settles it.
    stop: RefCell<Option<Quit>>,
    /// SET-06, SCR-10: how long the stop waits for a save in flight before it
    /// asks about the edits instead; [`STOP_SAVE_WAIT`] unless a check shortens it.
    stop_wait: Cell<Duration>,
    /// The timer that ends that wait, while one runs.
    stop_timer: RefCell<Option<glib::SourceId>>,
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
    /// The script editor of `app`: its window with the actions wired, empty and
    /// hidden until [`Self::show`].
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
                filling: Cell::new(false),
                pending_run: RefCell::default(),
                close_confirmed: Cell::new(false),
                after_save: RefCell::default(),
                asked: RefCell::default(),
                questions: Cell::new(0),
                stop: RefCell::default(),
                stop_wait: Cell::new(STOP_SAVE_WAIT),
                stop_timer: RefCell::default(),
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
    /// window (SET-04) with the script `argument` names. A fixture opening is
    /// the self-test's next case, so whatever the last one opened goes. The
    /// script already on screen keeps its edits and is only raised.
    pub fn show(&self, argument: &str) {
        if self.stop_pending() {
            return;
        }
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
            if let Some(dialog) = window.visible_dialog() {
                dialog.force_close();
            }
        } else if window.is_visible() && self.state.borrow().scope.as_ref() == Some(&opening.scope)
        {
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
                session: state.session.opened(),
                source_app: std::mem::take(&mut state.source_app),
                choices: std::mem::take(&mut state.choices),
                readiness: Readiness::default(),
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
            state.session = state.session.fixture_loaded(fixture.external_change);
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
            let (session, ticket) = state.session.load_started();
            state.session = session;
            ticket
        };
        self.frame.error.set_revealed(false);
        self.update_flags();
        ticket
    }

    /// The answer to the `GetScript` of `ticket` is in: the script, or why it
    /// could not be read. A superseded answer is dropped. A question asked
    /// while the read was out is settled again (SCR-10).
    pub(super) fn load_answered(&self, ticket: u64, answer: Result<String, String>) {
        let Some(session) = self
            .state
            .borrow()
            .session
            .load_answered(ticket, answer.is_ok())
        else {
            return;
        };
        self.state.borrow_mut().session = session;
        match answer {
            Ok(text) => self.loaded(&text),
            Err(sentence) => self.load_failed(&sentence),
        }
        self.settle_asked(None);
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
        {
            let mut state = self.state.borrow_mut();
            state.session = state.session.test_cancelled();
        }
        if let Some(id) = self.pending_run.borrow_mut().take() {
            id.remove();
        }
    }

    /// Run the script on the test link (SCR-04).
    pub(super) fn run_test(&self) {
        self.cancel_run();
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
            None => self.request_run(),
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
            if view.syntax_error
                && let Some(source) = compiled
            {
                state.document = state.document.refusing(source);
            }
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
            state.session = state.session.write_started();
        }
        if let Some(text) = fixture_text {
            self.saved(&text);
            return;
        }
        self.state.borrow_mut().busy = true;
        self.update_flags();
        self.request_save();
    }

    /// The save of `sent` went through, so the banner of an earlier failure
    /// goes (SCR-07). What waited for it, or stands behind a question asked
    /// meanwhile (SCR-10), is settled now: it happens at once when nothing was
    /// typed since, and asks first otherwise. A pending stop settles whether or
    /// not it waited for this save, and replaces a question it had put up.
    pub(super) fn saved(&self, sent: &str) {
        {
            let mut state = self.state.borrow_mut();
            state.document = state.document.saved_as(sent);
            state.session = state.session.written();
            state.busy = false;
        }
        self.frame.error.set_revealed(false);
        self.update_flags();
        let after = self.after_save.borrow_mut().take();
        self.settle_asked(after);
    }

    /// Settle again what the open questions stand before, now that a save or a
    /// read was answered (SCR-10): a pending stop, else `waited`, what waited
    /// for the answer, else the question on top. The questions go; what is
    /// still unsaved is asked about anew, with Save as it is now.
    fn settle_asked(&self, waited: Option<After>) {
        let asked = self.asked.take();
        for question in &asked {
            question.dialog.force_close();
        }
        let on_top = asked.into_iter().next_back().map(|question| question.after);
        if self.stop_pending() {
            self.resume_stop();
        } else if let Some(after) = waited.or(on_top) {
            self.settle(after);
        }
    }

    /// The save failed with `sentence`, if there is one to show: the window
    /// stays open (SCR-10) and the reason shows, and a close or a quit that
    /// waited for the save is called off. A question asked meanwhile, or a
    /// pending stop's, is put again with Save on and the reason; the host is
    /// still stopping also when the stop had given up waiting for this save.
    pub(super) fn save_failed(&self, sentence: Option<&str>) {
        self.state.borrow_mut().busy = false;
        self.after_save.borrow_mut().take();
        if let Some(sentence) = sentence {
            self.frame.error.set_title(sentence);
            self.frame.error.set_revealed(true);
        }
        self.update_flags();
        self.settle_asked(None);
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
            state.session = state.session.disk_changed();
        }
        self.update_flags();
    }

    /// SCR-07: whether Save is on: changed text that is not known to be
    /// broken, with no save or load out.
    fn can_save(&self) -> bool {
        let state = self.state.borrow();
        state.document.can_save(state.document.is_refused())
            && !state.busy
            && !state.session.is_loading()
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
    /// (SCR-10). An editor frozen by a quit it agreed to has answered. The
    /// stop is held in [`Self::stop`] until it has run: every question open
    /// now is retired, and nothing answered or saved after this can drop it.
    pub fn before_stop(&self, quit: Box<dyn FnOnce()>) {
        if self.stop_pending() {
            return;
        }
        if !self.frame.window.is_sensitive() {
            quit();
            return;
        }
        *self.stop.borrow_mut() = Some(Quit::new(quit));
        self.after_save.borrow_mut().take();
        self.retire_questions();
        self.settle(After::Stop);
    }

    /// Whether a service manager's stop is held (SCR-10).
    fn stop_pending(&self) -> bool {
        self.stop.borrow().is_some()
    }

    /// Whether the held stop has already run, so nothing is left to settle:
    /// a save answer after the user's Discard must not ask again.
    fn stop_spent(&self) -> bool {
        self.stop.borrow().as_ref().is_some_and(Quit::is_spent)
    }

    /// Close every question the window has open, the stacked ones too.
    fn retire_questions(&self) {
        let open: Vec<adw::Dialog> = self
            .frame
            .window
            .dialogs()
            .iter::<adw::Dialog>()
            .flatten()
            .collect();
        for dialog in open {
            dialog.force_close();
        }
    }

    /// Do `leave` once the unsaved changes on screen, if any, are asked
    /// about. While a save is out it waits for the answer instead
    /// ([`Self::saved`], [`Self::save_failed`]), which decides what is left
    /// to ask about and whether Save is on. While a stop is pending nothing
    /// but the stop settles.
    fn settle(&self, leave: After) {
        if self.stop_pending() && !matches!(leave, After::Stop) {
            return;
        }
        let on_screen = self.frame.window.is_visible();
        let (busy, dirty) = {
            let state = self.state.borrow();
            (state.busy, state.document.is_dirty())
        };
        if on_screen && busy {
            match leave {
                After::Stop => self.arm_stop_wait(),
                leave => *self.after_save.borrow_mut() = Some(leave),
            }
        } else if on_screen && dirty {
            self.frame.window.present();
            self.ask(leave);
        } else {
            self.perform(leave);
        }
    }

    /// The pending stop, after the save it waited for answered, or after
    /// something else changed what it asks about: drop the wait and the
    /// questions, then settle it again, which asks with Save on when it can
    /// be saved, and lets the host go when nothing is left unsaved.
    fn resume_stop(&self) {
        if !self.stop_pending() || self.stop_spent() {
            return;
        }
        self.disarm_stop_wait();
        self.retire_questions();
        self.settle(After::Stop);
    }

    /// SET-06, SCR-10: start the bound on how long the pending stop waits for
    /// a save in flight, replacing any bound running.
    fn arm_stop_wait(&self) {
        self.disarm_stop_wait();
        let me = self.me.clone();
        let id = glib::timeout_add_local_once(self.stop_wait.get(), move || {
            if let Some(this) = me.upgrade() {
                this.stop_timer.borrow_mut().take();
                this.give_up_waiting();
            }
        });
        *self.stop_timer.borrow_mut() = Some(id);
    }

    /// Cancel the bound on the stop's wait.
    fn disarm_stop_wait(&self) {
        if let Some(id) = self.stop_timer.borrow_mut().take() {
            id.remove();
        }
    }

    /// SET-06, SCR-10: the pending stop has waited as long as it may for a
    /// save that has not answered: ask about the edits, with Save off while
    /// that save is out, so a hung service leaves time to answer. The save's
    /// answer, if it comes, settles the stop again ([`Self::resume_stop`]).
    fn give_up_waiting(&self) {
        if !self.stop_pending() || self.stop_spent() || !self.state.borrow().busy {
            return;
        }
        self.retire_questions();
        if self.state.borrow().document.is_dirty() {
            self.frame.window.present();
            self.ask(After::Stop);
        } else {
            self.perform(After::Stop);
        }
    }

    /// SCR-10: closing with unsaved changes asks first. Not while a stop is
    /// pending: it asks, and a second question could replace it.
    fn closing(&self) -> glib::Propagation {
        if self.stop_pending() {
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
    /// `after`, Cancel nothing. The reason in the banner, if one shows, is part
    /// of the question, which covers it. A save or a read answered before the
    /// user does settles the question ([`Self::settle_asked`]).
    fn ask(&self, after: After) {
        let (title, broken) = {
            let state = self.state.borrow();
            (state.title.clone(), state.document.is_refused())
        };
        let question = unsaved::Question {
            can_save: self.can_save(),
            syntax_error: broken,
            leaving: match after {
                After::Close | After::Quit(_) => Leaving::Close,
                After::Open(_) => Leaving::Switch,
                After::Stop => Leaving::Stop,
            },
        };
        let error = &self.frame.error;
        let failure = if error.is_revealed() {
            error.title()
        } else {
            glib::GString::default()
        };
        let id = self.questions.get() + 1;
        self.questions.set(id);
        let me = self.me.clone();
        let behind = after.clone();
        let window = &self.frame.window;
        let dialog = unsaved::ask(window, &title, question, &failure, move |answer| {
            let Some(this) = me.upgrade() else {
                return;
            };
            this.asked.borrow_mut().retain(|asked| asked.id != id);
            if this.stop_pending() && !matches!(after, After::Stop) {
                return;
            }
            let Some(answer) = answer else {
                return;
            };
            match answer {
                Answer::Save if matches!(after, After::Stop) => this.save_for_stop(),
                Answer::Save => {
                    *this.after_save.borrow_mut() = Some(after.clone());
                    this.save();
                }
                Answer::Discard => this.perform(after.clone()),
            }
        });
        if !matches!(behind, After::Stop) {
            self.asked.borrow_mut().push(Asked {
                id,
                dialog,
                after: behind,
            });
        }
    }

    /// Save was chosen in the stop's question: the stop waits for the save,
    /// for as long as it may, or asks again when the save was refused.
    fn save_for_stop(&self) {
        self.save();
        if self.state.borrow().busy {
            self.arm_stop_wait();
        } else {
            self.resume_stop();
        }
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
            After::Quit(quit) => quit.run(),
            After::Stop => {
                let stop = self.stop.borrow().clone();
                if let Some(stop) = stop {
                    stop.run();
                }
            }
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
        let loading = state.session.is_loading();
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
        self.frame
            .external
            .set_revealed(state.session.has_unread_change());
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

    /// Apply a rule's `name` only to the `opening` that requested it (SCR-01),
    /// and repeat a test that ran without it (SCR-04).
    pub(super) fn named(&self, opening: u64, name: String) {
        {
            let mut state = self.state.borrow_mut();
            if state.session.opening() != opening {
                return;
            }
            if let Some(scope) = &state.scope {
                state.title = opening::title(scope, Some(&name));
                state.rule_name = Some(name);
            }
        }
        self.show_title();
        if self.state.borrow().readiness.is_ready() {
            self.run_test();
        }
    }
}

/// Checks that need a display; `widgets::gtk_tests` runs them.
#[cfg(test)]
#[path = "controller/gtk_checks.rs"]
pub(crate) mod gtk_checks;
