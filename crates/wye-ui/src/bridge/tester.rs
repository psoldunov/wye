//! `TesterBackend`: the Rust side of the rule tester sheet (17-dialogs.md,
//! DLG-TST-01 to DLG-TST-03). It routes a link with `TestLink` (nothing
//! opens) and publishes the trace as the rows the sheet shows
//! ([`wye_ui_model::rules::tester`]).
//!
//! Used from `qml/rules/RuleTesterSheet.qml`.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(bool, busy)]
        #[qproperty(QString, view_json, cxx_name = "viewJson")]
        #[qproperty(QString, rule_json, cxx_name = "ruleJson")]
        #[qproperty(QString, rule_revision, cxx_name = "ruleRevision")]
        #[qproperty(QString, error)]
        #[qproperty(QString, error_kind, cxx_name = "errorKind")]
        type TesterBackend = super::TesterBackendRust;

        /// Route `url` as a link from `source_app` with `held_json` keys
        /// held (DLG-TST-01).
        #[qinvokable]
        fn test(
            self: Pin<&mut Self>,
            url: &QString,
            source_app: &QString,
            held_json: &QString,
            skip_network: bool,
        );

        /// Drop the shown result and any answer on its way: the rules its
        /// matched position counts in changed (DLG-TST-03). A fixture's
        /// trace stays.
        #[qinvokable]
        fn forget(self: Pin<&mut Self>);

        /// Show `trace_json` instead of asking the service (`--self-test`).
        /// False when it is not a trace.
        #[qinvokable]
        #[cxx_name = "loadTrace"]
        fn load_trace(self: Pin<&mut Self>, trace_json: &QString) -> bool;
    }

    impl cxx_qt::Threading for TesterBackend {}
}

use core::pin::Pin;
use std::collections::HashMap;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use serde_json::Value;
use wye_api::Error;
use wye_ui_model::rules::{list, tester};
use zbus::zvariant;

use crate::error_text::{self, ErrorText};
use crate::json_text::q;
use crate::service;

/// The tester's properties and its run counter.
#[derive(Default)]
pub struct TesterBackendRust {
    busy: bool,
    view_json: QString,
    /// The matched rule as the service held it ([`matched_rule`]), and the
    /// configuration revision it held it at.
    rule_json: QString,
    rule_revision: QString,
    error: QString,
    error_kind: QString,
    /// Numbers runs, so a late answer never replaces a newer one.
    run: u64,
    /// A fixture's trace stands in for the service.
    offline: bool,
}

/// The JSON context as D-Bus values.
fn dict(context: &Value) -> HashMap<&str, zvariant::Value<'_>> {
    let Some(object) = context.as_object() else {
        return HashMap::new();
    };
    object
        .iter()
        .filter_map(|(key, value)| {
            let value = match value {
                Value::Bool(flag) => zvariant::Value::from(*flag),
                Value::String(text) => zvariant::Value::from(text.as_str()),
                Value::Array(items) => zvariant::Value::from(
                    items.iter().filter_map(Value::as_str).collect::<Vec<_>>(),
                ),
                _ => return None,
            };
            Some((key.as_str(), value))
        })
        .collect()
}

/// What `TestLink` answered, with the configuration around it.
struct Answer {
    trace: String,
    /// The configuration read before the test.
    config: String,
    /// The configuration revision read before the test and after it.
    revisions: (u64, u64),
}

/// The rule a tested link matched, as the service held it, and the revision
/// it held it at.
#[derive(Debug, Default, PartialEq, Eq)]
struct Matched {
    rule: String,
    revision: String,
}

/// DLG-TST-03: the rule at `index` of `answer`'s configuration, so "Edit
/// Rule" opens that rule and not whatever holds its position in the list
/// Settings shows. Empty when no rule matched (`index` -1), the configuration
/// changed during the test, even back and forth, or it cannot be read.
fn matched_rule(index: i64, answer: &Answer) -> Matched {
    let (before, after) = answer.revisions;
    let rule = usize::try_from(index)
        .ok()
        .filter(|_| before == after && before != 0)
        .and_then(|index| list::rules_of(&answer.config).ok()?.into_iter().nth(index))
        .and_then(|rule| serde_json::to_string(&rule).ok());
    rule.map_or_else(Matched::default, |rule| Matched {
        rule,
        revision: before.to_string(),
    })
}

/// The sheet's view of a tested link, and the rule it matched
/// ([`matched_rule`]), from the service's `answer`.
///
/// # Errors
///
/// When the service refused the test, or the trace is not one.
fn read_answer(answer: Result<Answer, Error>) -> Result<(tester::TraceView, Matched), ErrorText> {
    let answer = answer.map_err(|error| error_text::describe(&error))?;
    let view = tester::view(&answer.trace).map_err(ErrorText::plain)?;
    let matched = matched_rule(view.rule_index, &answer);
    Ok((view, matched))
}

impl qobject::TesterBackend {
    /// Show `text` in the message bar; empty clears it.
    fn show_error(mut self: Pin<&mut Self>, text: &ErrorText) {
        self.as_mut().set_error_kind(q(text.kind));
        self.set_error(q(&text.detail));
    }

    /// Show `matched` as the rule "Edit Rule" opens.
    fn set_matched(mut self: Pin<&mut Self>, matched: &Matched) {
        self.as_mut().set_rule_revision(q(&matched.revision));
        self.set_rule_json(q(&matched.rule));
    }

    /// DLG-TST-01: no result. An answer still on its way is for inputs that
    /// are gone, so it must not land (the run number moves on) and the sheet
    /// must not keep spinning for it.
    fn clear(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().get_mut().run += 1;
        self.as_mut().set_busy(false);
        self.as_mut().show_error(&ErrorText::default());
        self.as_mut().set_matched(&Matched::default());
        self.set_view_json(QString::default());
    }

    /// See the bridge declaration.
    pub fn forget(self: Pin<&mut Self>) {
        if !self.offline {
            self.clear();
        }
    }

    /// See the bridge declaration.
    pub fn test(
        mut self: Pin<&mut Self>,
        url: &QString,
        source_app: &QString,
        held_json: &QString,
        skip_network: bool,
    ) {
        let url = url.to_string();
        if url.trim().is_empty() {
            self.clear();
            return;
        }
        if self.offline {
            return;
        }
        let run = self.run + 1;
        self.as_mut().rust_mut().get_mut().run = run;
        let held: Vec<String> = serde_json::from_str(&held_json.to_string()).unwrap_or_default();
        let context = tester::context(&source_app.to_string(), &held, skip_network);
        self.as_mut().set_busy(true);
        service::request(
            self.qt_thread(),
            move |proxy| async move {
                let (config, before) = proxy.get_config().await?;
                let trace = proxy.test_link(&url, dict(&context)).await?;
                let (_, after) = proxy.get_config().await?;
                Ok::<_, Error>(Answer {
                    trace,
                    config,
                    revisions: (before, after),
                })
            },
            move |mut backend, answer| {
                if backend.run != run {
                    return;
                }
                backend.as_mut().set_busy(false);
                match read_answer(answer) {
                    Ok((view, matched)) => {
                        backend.as_mut().show_error(&ErrorText::default());
                        backend.as_mut().set_matched(&matched);
                        backend.set_view_json(q(&serde_json::to_string(&view).unwrap_or_default()));
                    }
                    Err(error) => {
                        backend.as_mut().set_matched(&Matched::default());
                        backend.as_mut().set_view_json(QString::default());
                        backend.show_error(&error);
                    }
                }
            },
        );
    }

    /// See the bridge declaration.
    pub fn load_trace(mut self: Pin<&mut Self>, trace_json: &QString) -> bool {
        match tester::view(&trace_json.to_string()) {
            Ok(view) => {
                self.as_mut().rust_mut().get_mut().offline = true;
                self.set_view_json(q(&serde_json::to_string(&view).unwrap_or_default()));
                true
            }
            Err(error) => {
                self.show_error(&ErrorText::plain(error));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `TestLink`'s answer against the rules named `a` and `b`, the
    /// configuration at `revisions` before and after.
    fn answer(revisions: (u64, u64)) -> Answer {
        let rules = serde_json::json!([{"id": "a", "name": "a"}, {"id": "b", "name": "b"}]);
        Answer {
            trace: String::new(),
            config: serde_json::json!({ "rules": rules }).to_string(),
            revisions,
        }
    }

    #[test]
    fn dlg_tst_01_a_refused_test_is_worded_without_the_bus_name() {
        let refused = read_answer(Err(Error::InvalidArgs("not a link".into())));
        let expected = ErrorText {
            kind: "refused",
            detail: "not a link".into(),
        };
        assert_eq!(refused.map(|_| ()), Err(expected));
    }

    #[test]
    fn dlg_tst_03_the_matched_rule_is_the_one_the_link_was_tested_against() {
        let matched = matched_rule(1, &answer((7, 7)));
        assert!(matched.rule.contains("\"b\""));
        assert_eq!(matched.revision, "7");
        assert_eq!(matched_rule(-1, &answer((7, 7))), Matched::default());
        assert_eq!(matched_rule(2, &answer((7, 7))), Matched::default());
        assert_eq!(
            matched_rule(1, &answer((7, 9))),
            Matched::default(),
            "changed during the test, even if the rules read back the same"
        );
    }
}
