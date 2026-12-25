//! The editor's calls to the service: `GetScript` and `SetScript` (SCR-07),
//! `RunScript` (SCR-04), `GetConfig` for a rule's name (SCR-01),
//! `GetHistory` for the test link and `GetApps` for the Source App popup
//! (SCR-04), and `ScriptFileChanged` (SCR-08). Each answer is dropped when
//! the editor has opened another script meanwhile, and a test's also when
//! its input changed or another ran.

use std::collections::HashMap;
use std::rc::{Rc, Weak};

use futures_lite::StreamExt as _;
use wye_api::Error;
use wye_api::actions::ScriptScope;
use wye_api::context as keys;
use wye_api::proxy::Wye1Proxy;
use wye_api::scripts::ScriptRun;
use wye_ui_model::script_editor::document;
use wye_ui_model::script_editor::opening;
use wye_ui_model::script_editor::result::{self, ResultView};
use zbus::proxy::CacheProperties;
use zbus::zvariant::Value;

use super::controller::Controller;
use crate::error_text;
use crate::service;

impl Controller {
    /// `GetScript`, then the first test run.
    pub(super) fn load(&self) {
        let Some(scope) = self.state.borrow().scope.clone() else {
            return;
        };
        let generation = self.generation.get();
        let ticket = self.load_asked();
        let me = self.me.clone();
        service::request(
            move |proxy| async move { proxy.get_script(&scope.to_string()).await },
            move |answer| {
                let Some(this) = alive(&me, generation) else {
                    return;
                };
                this.load_answered(
                    ticket,
                    answer.map_err(|error| error_text::describe(&error).sentence()),
                );
            },
        );
    }

    /// The rule's name for the title of `scope` (unless it is `named`), the
    /// last link for the test (one the user already typed stays, SCR-04) and
    /// the apps for the popup.
    pub(super) fn fetch_context(&self, scope: &ScriptScope, named: bool) {
        if let (ScriptScope::Rule(id), false) = (scope, named) {
            let (id, scope) = (id.clone(), scope.clone());
            let me = self.me.clone();
            service::request(
                |proxy| async move { proxy.get_config().await },
                move |answer| {
                    let name = answer
                        .ok()
                        .and_then(|(json, _)| opening::rule_name(&json, &id));
                    if let (Some(this), Some(name)) = (me.upgrade(), name) {
                        this.named(&scope, name);
                    }
                },
            );
        }
        self.set_test_url(&result::test_url(None));
        let generation = self.generation.get();
        let me = self.me.clone();
        service::request(
            |proxy| async move { proxy.get_history().await },
            move |answer| {
                let Some(this) = alive(&me, generation) else {
                    return;
                };
                let untouched = this.state.borrow().test_url == result::test_url(None);
                if let (Ok(json), true) = (answer, untouched) {
                    this.set_test_url(&result::test_url(Some(&json)));
                }
                this.link_arrived();
            },
        );
        let me = self.me.clone();
        service::request(
            |proxy| async move { proxy.get_apps(true).await },
            move |answer| {
                let apps = answer
                    .map(|json| document::apps_of(&json))
                    .unwrap_or_default();
                if let Some(this) = alive(&me, generation) {
                    this.set_choices(document::source_choices(&apps));
                }
            },
        );
    }

    /// Follow `ScriptFileChanged` for as long as the host runs, so no change
    /// falls between two openings (SCR-08).
    pub(super) fn listen(&self) {
        if self.subscription.borrow().is_some() {
            return;
        }
        let me = self.me.clone();
        let subscription = service::follow(
            |connection| async move {
                let proxy = Wye1Proxy::builder(&connection)
                    .cache_properties(CacheProperties::No)
                    .build()
                    .await?;
                let changes = proxy.receive_script_file_changed().await?;
                Ok(changes.filter_map(|signal| Some(signal.args().ok()?.scope.to_string())))
            },
            move |scope: String| {
                let Some(this) = me.upgrade() else {
                    return;
                };
                let ours = this
                    .state
                    .borrow()
                    .scope
                    .as_ref()
                    .is_some_and(|mine| mine.to_string() == scope);
                if ours {
                    this.changed_on_disk();
                }
            },
        );
        *self.subscription.borrow_mut() = Some(subscription);
    }

    /// `RunScript` on the editor's text, link and source app; numbered
    /// `run`, so only the newest answer shows.
    pub(super) fn request_run(&self, run: u64) {
        let (source, url, app, rule) = {
            let state = self.state.borrow();
            (
                state.document.text().to_owned(),
                state.test_url.clone(),
                state.source_app.clone(),
                state.rule_name.clone(),
            )
        };
        let me = self.me.clone();
        let judged = source.clone();
        service::request(
            move |proxy| async move {
                let mut context: HashMap<&str, Value<'_>> = HashMap::new();
                if !app.is_empty() {
                    context.insert(keys::SOURCE_DESKTOP_ID, Value::from(app.as_str()));
                }
                if let Some(rule) = &rule {
                    context.insert(keys::RULE, Value::from(rule.as_str()));
                }
                proxy.run_script(&source, &url, context).await
            },
            move |answer| {
                let Some(this) = me.upgrade().filter(|this| this.run.get() == run) else {
                    return;
                };
                let (view, compiled) = view_of(answer);
                this.show_result(view, compiled.then_some(judged.as_str()));
            },
        );
    }

    /// `SetScript`; a syntax error the service finds goes to
    /// [`Self::syntax_refused`] (SCR-07).
    pub(super) fn request_save(&self) {
        let (scope, text) = {
            let state = self.state.borrow();
            let Some(scope) = state.scope.clone() else {
                return;
            };
            (scope, state.document.text().to_owned())
        };
        let generation = self.generation.get();
        let me = self.me.clone();
        let sent = text.clone();
        service::request(
            move |proxy| async move { proxy.set_script(&scope.to_string(), &text).await },
            move |answer| {
                let Some(this) = alive(&me, generation) else {
                    return;
                };
                match answer {
                    Ok(()) => this.saved(&sent),
                    Err(Error::ScriptSyntax(text)) => this.syntax_refused(&sent, &text),
                    Err(error) => {
                        let sentence = format!(
                            "The script was not saved. {}",
                            error_text::describe(&error).sentence()
                        );
                        this.save_failed(Some(&sentence));
                    }
                }
            },
        );
    }
}

/// A save the service refused.
impl Controller {
    /// The service refused the save of `sent` as not compiling, saying
    /// `text`: it shows as the result if the editor still holds `sent`
    /// (SCR-07). Only then is the save settled as failed, so that a question
    /// asked again knows the script cannot be saved (SCR-10).
    pub(super) fn syntax_refused(&self, sent: &str, text: &str) {
        if self.state.borrow().document.text() == sent {
            let (line, message) = result::parse_syntax_message(text);
            let view = ResultView {
                error_line: line,
                syntax_error: true,
                ..ResultView::failed(message)
            };
            self.show_result(view, Some(sent));
        }
        self.save_failed(None);
    }
}

/// The controller behind `me`, if it still shows the script of `generation`.
fn alive(me: &Weak<Controller>, generation: u64) -> Option<Rc<Controller>> {
    me.upgrade()
        .filter(|this| this.generation.get() == generation)
}

/// What the `RunScript` `answer` shows, and whether the service compiled the
/// script for it: only then does the view say anything about its syntax
/// (SCR-07). A refused test link or a failed call compiles nothing.
fn view_of(answer: Result<String, Error>) -> (ResultView, bool) {
    match answer {
        Ok(json) => match wye_api::json::decode::<ScriptRun>("ScriptRun", &json) {
            Ok(run) => (ResultView::of(&run), true),
            Err(error) => (ResultView::failed(error.to_string()), false),
        },
        Err(Error::InvalidArgs(message)) => (ResultView::failed(message), false),
        Err(error) => (ResultView::failed(error.to_string()), false),
    }
}

#[cfg(test)]
mod tests {
    use wye_ui_model::script_editor::document::Document;

    use super::*;
    use crate::script_editor::controller::judged;

    #[test]
    fn scr_07_an_invalid_test_link_keeps_the_syntax_error() {
        let rejected = judged(&Document::loaded("").edited("a("), Some("a("), true);
        let (view, compiled) = view_of(Err(Error::InvalidArgs("not a link".to_owned())));
        assert_eq!(view.message, "not a link");
        let after = judged(&rejected, compiled.then_some("a("), view.syntax_error);
        assert!(after.is_refused());
    }

    #[test]
    fn scr_07_a_refused_text_stays_refused_after_another_compiles() {
        let refused = judged(&Document::loaded("").edited("a("), Some("a("), true);
        let tested = judged(&refused.edited("b()"), Some("b()"), false);
        assert!(!tested.is_refused());
        assert!(
            tested.edited("a(").is_refused(),
            "undone to the refused text"
        );
    }
}
