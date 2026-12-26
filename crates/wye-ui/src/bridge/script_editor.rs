//! `ScriptEditorBackend`: the Rust side of the script editor
//! (16-script-editor.md, SCR-01 to SCR-09). It loads and saves the script
//! through `GetScript`/`SetScript`, test-runs it with `RunScript`, and
//! listens for `ScriptFileChanged`. The logic lives in
//! [`crate::script_editor`]; this file converts types and calls the service.
//!
//! Used from `qml/script/`.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    #[namespace = "rust::cxxqtlib1"]
    unsafe extern "C++" {
        include!("cxx-qt-lib/common.h");

        #[allow(dead_code, reason = "constructs an editor for callback tests")]
        fn make_unique() -> UniquePtr<ScriptEditorBackend>;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(QString, title)]
        #[qproperty(bool, busy)]
        #[qproperty(QString, error)]
        #[qproperty(QString, error_kind, cxx_name = "errorKind")]
        #[qproperty(bool, dirty)]
        #[qproperty(bool, editable)]
        #[qproperty(bool, can_save, cxx_name = "canSave")]
        #[qproperty(bool, external_change, cxx_name = "externalChange")]
        #[qproperty(QString, status)]
        #[qproperty(QString, segments_json, cxx_name = "segmentsJson")]
        #[qproperty(QString, result_message, cxx_name = "resultMessage")]
        #[qproperty(i32, error_line, cxx_name = "errorLine")]
        #[qproperty(bool, syntax_error, cxx_name = "syntaxError")]
        #[qproperty(QString, result_time, cxx_name = "resultTime")]
        #[qproperty(QString, logs)]
        #[qproperty(QString, test_url, cxx_name = "testUrl")]
        #[qproperty(QString, source_app, cxx_name = "sourceApp")]
        #[qproperty(QString, sources_json, cxx_name = "sourcesJson")]
        #[qproperty(i32, save_refusals, cxx_name = "saveRefusals")]
        #[qproperty(QString, save_refusal, cxx_name = "saveRefusal")]
        #[qproperty(QString, save_refusal_kind, cxx_name = "saveRefusalKind")]
        type ScriptEditorBackend = super::ScriptEditorBackendRust;

        /// Open the script `argument` names (`ShowWindow`'s argument).
        /// `shown` says the window is on screen: the same script is then only
        /// raised, and unsaved changes are asked about before another one
        /// replaces them (SET-04, SCR-10).
        #[qinvokable]
        fn open(self: Pin<&mut Self>, argument: &QString, shown: bool);

        /// The editor's text changed.
        #[qinvokable]
        fn edit(self: Pin<&mut Self>, text: &QString);

        /// Run the script on the test link (SCR-04).
        #[qinvokable]
        #[cxx_name = "runTest"]
        fn run_test(self: Pin<&mut Self>);

        /// Save the script (SCR-07).
        #[qinvokable]
        fn save(self: Pin<&mut Self>);

        /// Read the file again: Revert, or accept a change made elsewhere
        /// (SCR-08).
        #[qinvokable]
        fn reload(self: Pin<&mut Self>);

        /// The bracket matching the one at `position` (or just before it),
        /// or -1 (SCR-02).
        #[qinvokable]
        #[cxx_name = "matchingBracket"]
        fn matching_bracket(self: &Self, text: &QString, position: i32) -> i32;

        /// What Return inserts at `position`: newline and indentation
        /// (SCR-02).
        #[qinvokable]
        #[cxx_name = "newlineAt"]
        fn newline_at(self: &Self, text: &QString, position: i32) -> QString;

        /// What Tab inserts.
        #[qinvokable]
        #[cxx_name = "indentText"]
        fn indent_text(self: &Self) -> QString;

        /// The editor must show `text` (after a load or a reload).
        #[qsignal]
        #[cxx_name = "sourceLoaded"]
        fn source_loaded(self: Pin<&mut Self>, text: QString);

        /// The script `argument` names was asked for over unsaved changes
        /// (SCR-10).
        #[qsignal]
        #[cxx_name = "switchAsked"]
        fn switch_asked(self: Pin<&mut Self>, argument: QString);
    }

    impl cxx_qt::Threading for ScriptEditorBackend {}
    impl cxx_qt::Initialize for ScriptEditorBackend {}
}

use core::pin::Pin;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use futures_lite::StreamExt as _;
use wye_api::Error;
use wye_api::actions::ScriptScope;
use wye_api::proxy::Wye1Proxy;
use wye_ui_model::script_editor::document::{self, Document};
use wye_ui_model::script_editor::editing;
use wye_ui_model::script_editor::opening::{self, Fixture, Opening};
use wye_ui_model::script_editor::readiness::Readiness;
use wye_ui_model::script_editor::result::{self, ResultView};
use wye_ui_model::script_editor::session::{self, Reopen, Session};
use wye_ui_model::service::uncached_proxy;

use crate::error_text::{self, ErrorText};
use crate::json_text::{json_text, q};
use crate::{script_brackets, service};

/// What the editor keeps besides its properties.
#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one field per boolean Q_PROPERTY QML binds to"
)]
pub struct ScriptEditorBackendRust {
    title: QString,
    busy: bool,
    error: QString,
    error_kind: QString,
    dirty: bool,
    editable: bool,
    can_save: bool,
    external_change: bool,
    status: QString,
    segments_json: QString,
    result_message: QString,
    error_line: i32,
    syntax_error: bool,
    result_time: QString,
    logs: QString,
    test_url: QString,
    source_app: QString,
    sources_json: QString,
    /// Saves the service refused or failed since the host started, and the
    /// reason of the last (SCR-10): what a quit reports for a save that was
    /// out, whatever the editor shows by then.
    save_refusals: i32,
    save_refusal: QString,
    save_refusal_kind: QString,
    scope: Option<ScriptScope>,
    rule_name: Option<String>,
    document: Document,
    session: Session,
    /// Set while the self-test's data stands in for the service.
    fixture: Option<Fixture>,
    /// Whether the script and the test link have arrived for the first run.
    readiness: Readiness,
    /// A `ScriptFileChanged` subscription is running.
    listening: bool,
}

impl cxx_qt::Initialize for qobject::ScriptEditorBackend {
    /// Retire the pending test when its link or source app changes (SCR-04).
    fn initialize(mut self: Pin<&mut Self>) {
        self.as_mut()
            .on_test_url_changed(Self::cancel_test)
            .release();
        self.on_source_app_changed(Self::cancel_test).release();
    }
}

impl qobject::ScriptEditorBackend {
    /// Show `text` in the message bar; empty clears it.
    fn show_error(mut self: Pin<&mut Self>, text: &ErrorText) {
        self.as_mut().set_error_kind(q(text.kind));
        self.set_error(q(&text.detail));
    }

    /// See the bridge declaration. A self-test fixture replaces whatever the
    /// window shows.
    pub fn open(self: Pin<&mut Self>, argument: &QString, shown: bool) {
        let opening = match opening::parse(&argument.to_string()) {
            Ok(opening) => opening,
            Err(message) => {
                self.show_error(&ErrorText::plain(message));
                return;
            }
        };
        let reopen = session::reopen(
            shown && opening.fixture.is_none(),
            self.scope.as_ref() == Some(&opening.scope),
            self.session.is_loading(),
            &self.document,
        );
        match reopen {
            Reopen::Raise => {}
            Reopen::Ask => self.switch_asked(argument.clone()),
            Reopen::Load => self.start(opening),
        }
    }

    /// Replace what the window shows with `opening`'s script. Answers still
    /// out for the previous opening are dropped from here on.
    fn start(mut self: Pin<&mut Self>, opening: Opening) {
        let title = opening::title(&opening.scope, opening.rule_name.as_deref());
        self.as_mut().set_title(q(&title));
        self.as_mut().show_error(&ErrorText::default());
        self.as_mut().set_external_change(false);
        self.as_mut().set_busy(false);
        {
            let mut rust = self.as_mut().rust_mut();
            let rust = rust.as_mut().get_mut();
            rust.scope = Some(opening.scope.clone());
            rust.rule_name.clone_from(&opening.rule_name);
            rust.document = Document::default();
            rust.session = rust.session.opened();
            rust.fixture.clone_from(&opening.fixture);
            rust.readiness = Readiness::default();
        }
        self.as_mut().source_loaded(QString::default());
        self.as_mut().show_result(&ResultView::default());
        if let Some(fixture) = opening.fixture {
            self.load_fixture(&fixture);
        } else {
            self.as_mut().load();
            self.as_mut()
                .fetch_context(&opening.scope, opening.rule_name.is_some());
            self.listen();
        }
    }

    /// See the bridge declaration.
    pub fn edit(mut self: Pin<&mut Self>, text: &QString) {
        let edited = self.document.edited(&text.to_string());
        self.as_mut().rust_mut().get_mut().document = edited;
        self.as_mut().cancel_test();
        self.update_flags();
    }

    /// Retire the test before the next debounced run (SCR-04).
    fn cancel_test(self: Pin<&mut Self>) {
        let session = self.session.test_cancelled();
        self.rust_mut().get_mut().session = session;
    }

    /// See the bridge declaration. Without a loaded script there is nothing
    /// to run.
    pub fn run_test(mut self: Pin<&mut Self>) {
        if !self.document.is_loaded() {
            return;
        }
        let (session, ticket) = self.session.test_started();
        self.as_mut().rust_mut().get_mut().session = session;
        let source = self.document.text().to_owned();
        if let Some(fixture) = &self.fixture {
            let view = fixture
                .run
                .as_ref()
                .map_or_else(ResultView::default, ResultView::of);
            self.judge(&source, &view);
            return;
        }
        let tested = source.clone();
        let url = self.test_url.to_string();
        let app = self.source_app.to_string();
        let rule = self.rule_name.clone();
        self.request(
            move |proxy| async move {
                wye_ui_model::script_editor::run(&proxy, &source, &url, &app, rule.as_deref()).await
            },
            move |backend, answer| {
                if backend.session.accepts_test(ticket) {
                    backend.judge(&tested, &ResultView::from_run_answer(answer));
                }
            },
        );
    }

    /// See the bridge declaration. Only the text sent counts as saved, so
    /// what is typed while `SetScript` is out stays unsaved (SCR-07, SCR-10).
    pub fn save(mut self: Pin<&mut Self>) {
        if !self.can_save {
            return;
        }
        let Some(scope) = self.scope.clone() else {
            return;
        };
        let session = self.session.write_started();
        self.as_mut().rust_mut().get_mut().session = session;
        let sent = self.document.text().to_owned();
        if self.fixture.is_some() {
            self.saved(&sent);
            return;
        }
        self.as_mut().set_busy(true);
        self.as_mut().update_flags();
        let text = sent.clone();
        self.request(
            move |proxy| async move { proxy.set_script(&scope.to_string(), &text).await },
            move |backend, answer| backend.save_answered(&sent, answer),
        );
    }

    /// Settle the service's save `answer` for the text `sent` (SCR-07, SCR-10).
    fn save_answered(mut self: Pin<&mut Self>, sent: &str, answer: Result<(), Error>) {
        self.as_mut().set_busy(false);
        match answer {
            Ok(()) => self.saved(sent),
            Err(Error::ScriptSyntax(reason)) => {
                let view = ResultView::save_refusal(&reason);
                self.as_mut()
                    .refuse_save(&ErrorText::plain(view.message.as_str()));
                if self.document.text() == sent {
                    self.judge(sent, &view);
                } else {
                    self.update_flags();
                }
            }
            Err(error) => {
                let text = error_text::describe(&error);
                self.as_mut().refuse_save(&text);
                self.as_mut().show_error(&text);
                self.update_flags();
            }
        }
    }

    /// See the bridge declaration. Nothing happens while a load or a save is
    /// still out.
    pub fn reload(self: Pin<&mut Self>) {
        if self.busy {
            return;
        }
        match self.fixture.clone() {
            Some(fixture) => self.load_fixture(&Fixture {
                external_change: false,
                ..fixture
            }),
            None => self.load(),
        }
    }

    /// See the bridge declaration.
    #[allow(
        clippy::unused_self,
        reason = "a QML invokable belongs to the object although the answer does not depend on its state"
    )]
    pub fn matching_bracket(&self, text: &QString, position: i32) -> i32 {
        usize::try_from(position)
            .ok()
            .and_then(|position| script_brackets::matching_bracket(&text.to_string(), position))
            .and_then(|partner| i32::try_from(partner).ok())
            .unwrap_or(-1)
    }

    /// See the bridge declaration.
    #[allow(
        clippy::unused_self,
        reason = "a QML invokable belongs to the object although the answer does not depend on its state"
    )]
    pub fn newline_at(&self, text: &QString, position: i32) -> QString {
        let position = usize::try_from(position).unwrap_or(0);
        q(&editing::newline_with_indent(&text.to_string(), position))
    }

    /// See the bridge declaration.
    #[allow(
        clippy::unused_self,
        reason = "a QML invokable belongs to the object although the answer does not depend on its state"
    )]
    pub fn indent_text(&self) -> QString {
        q(editing::INDENT)
    }

    /// A save was refused or failed for `reason`: count it and keep the
    /// reason, for a quit that was waiting for it (SCR-10).
    fn refuse_save(mut self: Pin<&mut Self>, reason: &ErrorText) {
        let refusals = self.save_refusals.saturating_add(1);
        self.as_mut().set_save_refusals(refusals);
        self.as_mut().set_save_refusal_kind(q(reason.kind));
        self.set_save_refusal(q(&reason.detail));
    }

    /// Take a successful save of `sent`, keeping any edits made meanwhile
    /// (SCR-07). The message of an earlier failure goes.
    fn saved(mut self: Pin<&mut Self>, sent: &str) {
        {
            let mut rust = self.as_mut().rust_mut();
            let rust = rust.as_mut().get_mut();
            rust.document = rust.document.saved_as(sent);
            rust.session = rust.session.written();
        }
        self.as_mut().show_error(&ErrorText::default());
        self.update_flags();
    }

    /// [`service::request`] for the script on screen: `work` calls the service
    /// and `deliver` gets its answer, unless the editor has opened a script
    /// since, so an answer never reaches another one (SCR-07, SET-04).
    fn request<W, F, R, D>(self: Pin<&mut Self>, work: W, deliver: D)
    where
        W: FnOnce(Wye1Proxy<'static>) -> F + Send + 'static,
        F: Future<Output = Result<R, Error>> + Send + 'static,
        R: Send + 'static,
        D: FnOnce(Pin<&mut Self>, Result<R, Error>) + Send + 'static,
    {
        let asked = self.session.opening();
        service::request(self.qt_thread(), work, move |backend, answer| {
            if backend.session.opening() == asked {
                deliver(backend, answer);
            }
        });
    }

    /// Show `fixture` in place of service answers.
    fn load_fixture(mut self: Pin<&mut Self>, fixture: &Fixture) {
        let url = fixture
            .test_url
            .clone()
            .unwrap_or_else(|| result::DEFAULT_TEST_URL.to_owned());
        self.as_mut().set_test_url(q(&url));
        {
            let mut rust = self.as_mut().rust_mut();
            let rust = rust.as_mut().get_mut();
            rust.readiness = rust.readiness.with_link();
            rust.session = rust.session.fixture_loaded(fixture.external_change);
        }
        let choices = document::source_choices(&fixture.apps);
        self.as_mut().set_sources_json(q(&json_text(&choices)));
        self.loaded(&fixture.source);
    }

    /// `GetScript`, then a first test run. The editor takes no typing until
    /// the answer is in.
    fn load(mut self: Pin<&mut Self>) {
        let Some(scope) = self.scope.clone() else {
            return;
        };
        let (session, ticket) = self.session.load_started();
        self.as_mut().rust_mut().get_mut().session = session;
        self.as_mut().set_busy(true);
        self.as_mut().update_flags();
        self.request(
            move |proxy| async move { proxy.get_script(&scope.to_string()).await },
            move |mut backend, answer| {
                let Some(session) = backend.session.load_answered(ticket, answer.is_ok()) else {
                    return;
                };
                backend.as_mut().rust_mut().get_mut().session = session;
                backend.as_mut().set_busy(false);
                match answer {
                    Ok(text) => {
                        backend.as_mut().show_error(&ErrorText::default());
                        backend.loaded(&text);
                    }
                    Err(error) => {
                        backend.as_mut().show_error(&error_text::describe(&error));
                        backend.update_flags();
                    }
                }
            },
        );
    }

    /// Show `text` as the script on disk, and run the first test once the
    /// test link is in too (SCR-04).
    fn loaded(mut self: Pin<&mut Self>, text: &str) {
        self.as_mut().rust_mut().get_mut().document = Document::loaded(text);
        self.as_mut().source_loaded(q(text));
        self.as_mut().update_flags();
        let ready = self.readiness.with_script();
        self.as_mut().rust_mut().get_mut().readiness = ready;
        if ready.is_ready() {
            self.run_test();
        }
    }

    /// Ask for what surrounds the script at `scope`: the rule's name for the
    /// title unless it is already `named`, the last link for the test and the
    /// apps for the source popup (SCR-01, SCR-04). A link the user has typed
    /// by then stays, and a test that ran before the name came runs again.
    fn fetch_context(mut self: Pin<&mut Self>, scope: &ScriptScope, named: bool) {
        if let (ScriptScope::Rule(id), false) = (scope, named) {
            let id = id.clone();
            let scope = scope.clone();
            self.as_mut().request(
                |proxy| async move { proxy.get_config().await },
                move |mut backend, answer| {
                    let name = answer
                        .ok()
                        .and_then(|(json, _)| opening::rule_name(&json, &id));
                    if name.is_some() {
                        let title = opening::title(&scope, name.as_deref());
                        backend.as_mut().rust_mut().get_mut().rule_name = name;
                        backend.as_mut().set_title(q(&title));
                        if backend.readiness.is_ready() {
                            backend.run_test();
                        }
                    }
                },
            );
        }
        self.as_mut().set_test_url(q(&result::test_url(None)));
        self.as_mut().request(
            |proxy| async move { proxy.get_history().await },
            |mut backend, answer| {
                if let Ok(json) = answer
                    && backend.test_url.to_string() == result::test_url(None)
                {
                    backend
                        .as_mut()
                        .set_test_url(q(&result::test_url(Some(&json))));
                }
                let before = backend.readiness;
                let after = before.with_link();
                backend.as_mut().rust_mut().get_mut().readiness = after;
                if after.is_ready() && !before.is_ready() {
                    backend.run_test();
                }
            },
        );
        self.request(
            |proxy| async move { proxy.get_apps(true).await },
            |backend, answer| {
                let apps = answer
                    .map(|json| document::apps_of(&json))
                    .unwrap_or_default();
                let choices = document::source_choices(&apps);
                backend.set_sources_json(q(&json_text(&choices)));
            },
        );
    }

    /// Follow `ScriptFileChanged` for the editor's lifetime and offer to
    /// reload when it names this editor's script (SCR-08). One subscription
    /// for the whole time, so no change falls between two.
    fn listen(mut self: Pin<&mut Self>) {
        if self.listening {
            return;
        }
        self.as_mut().rust_mut().get_mut().listening = true;
        service::follow(
            self.qt_thread(),
            |connection| async move {
                let proxy = uncached_proxy(&connection).await?;
                let changes = proxy.receive_script_file_changed().await?;
                Ok(changes.filter_map(|signal| Some(signal.args().ok()?.scope.to_string())))
            },
            |mut backend, scope: String| {
                let ours = backend
                    .scope
                    .as_ref()
                    .is_some_and(|mine| mine.to_string() == scope);
                if ours {
                    let rust = backend.as_mut().rust_mut().get_mut();
                    rust.session = rust.session.disk_changed();
                    backend.update_flags();
                }
            },
        );
    }

    /// Show `view`, what a test run or a save said about the script text
    /// `source`. A compile error refuses that text alone (SCR-07).
    fn judge(mut self: Pin<&mut Self>, source: &str, view: &ResultView) {
        if view.syntax_error {
            let refused = self.document.refusing(source);
            self.as_mut().rust_mut().get_mut().document = refused;
        }
        self.show_result(view);
    }

    /// Put `view` in the result properties and bring the flags up to date.
    fn show_result(mut self: Pin<&mut Self>, view: &ResultView) {
        self.as_mut().set_status(q(view.status.name()));
        self.as_mut()
            .set_segments_json(q(&json_text(&view.segments)));
        self.as_mut().set_result_message(q(&view.message));
        self.as_mut()
            .set_error_line(i32::try_from(view.error_line).unwrap_or(0));
        self.as_mut().set_result_time(q(&view.time));
        self.as_mut().set_logs(q(&view.logs));
        self.update_flags();
    }

    /// Update the editor controls and disk-change notice from the document and session.
    fn update_flags(mut self: Pin<&mut Self>) {
        let dirty = self.document.is_dirty();
        let editable = self.document.is_loaded() && !self.session.is_loading();
        let syntax_error = self.document.is_refused();
        let can_save = self.document.can_save(syntax_error) && !self.busy;
        let unread = self.session.has_unread_change();
        self.as_mut().set_external_change(unread);
        self.as_mut().set_syntax_error(syntax_error);
        self.as_mut().set_dirty(dirty);
        self.as_mut().set_editable(editable);
        self.set_can_save(can_save);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scr_10_quit_sees_a_refusal_for_earlier_text() {
        let mut editor = qobject::make_unique();
        let mut editor = editor.pin_mut();
        editor.as_mut().rust_mut().get_mut().document = Document::loaded("").edited("a(");
        editor.as_mut().set_busy(true);
        editor.as_mut().edit(&q("a()"));
        editor.as_mut().save_answered(
            "a(",
            Err(Error::ScriptSyntax(
                "1:3: SyntaxError: unexpected end".into(),
            )),
        );
        assert!(!editor.busy);
        assert_eq!(editor.save_refusals, 1);
        assert_eq!(
            editor.save_refusal.to_string(),
            "SyntaxError: unexpected end"
        );
        assert!(!editor.syntax_error);
    }

    #[test]
    fn scr_10_a_failed_save_does_not_show_the_bus_name() {
        let mut editor = qobject::make_unique();
        let mut editor = editor.pin_mut();
        editor
            .as_mut()
            .save_answered("a()", Err(Error::InvalidArgs("too long".into())));
        assert_eq!(editor.error.to_string(), "too long");
        assert_eq!(editor.error_kind.to_string(), "refused");
        assert_eq!(editor.save_refusal.to_string(), "too long");
        assert_eq!(editor.save_refusal_kind.to_string(), "refused");
    }

    #[test]
    fn scr_07_a_saved_retry_clears_the_failure() {
        let mut editor = qobject::make_unique();
        let mut editor = editor.pin_mut();
        editor
            .as_mut()
            .save_answered("a()", Err(Error::failed("the disk is full")));
        assert_eq!(editor.error.to_string(), "the disk is full");
        editor.as_mut().save_answered("a()", Ok(()));
        assert_eq!(editor.error.to_string(), "");
        assert_eq!(editor.error_kind.to_string(), "");
    }

    #[test]
    fn scr_04_a_test_is_obsolete_as_soon_as_an_input_changes() {
        let mut editor = qobject::make_unique();
        let mut editor = editor.pin_mut();
        editor.as_mut().rust_mut().get_mut().document = Document::loaded("a()");
        let edits: [fn(Pin<&mut qobject::ScriptEditorBackend>); 3] = [
            |editor| editor.edit(&q("b()")),
            |editor| editor.set_test_url(q("https://example.org/")),
            |editor| editor.set_source_app(q("firefox.desktop")),
        ];
        for (index, edit) in edits.into_iter().enumerate() {
            let (session, ticket) = editor.session.test_started();
            editor.as_mut().rust_mut().get_mut().session = session;
            edit(editor.as_mut());
            assert!(!editor.session.accepts_test(ticket), "input {index}");
        }
    }
}
