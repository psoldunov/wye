//! `RulesBackend`: the Rust side of the Rules page and the rule editor
//! (08-rules.md). A QML singleton, so the page, its sheets and the Settings
//! window reach it as `RulesBackend`.
//!
//! The rules live in the configuration: the page reads them from
//! `SettingsBackend.configJson` and saves every change as the merge patch an
//! invokable here builds, through `SettingsBackend.applyPatch` (SET-06).
//! The logic is in [`crate::rules`]; this file converts types and calls the
//! service for the apps list and the rules file (RUL-02).
//!
//! Used from `qml/settings/RulesPage.qml` and `qml/rules/`.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[qproperty(QString, apps_json, cxx_name = "appsJson")]
        #[qproperty(QString, error)]
        #[qproperty(QString, error_kind, cxx_name = "errorKind")]
        #[qproperty(bool, can_undo, cxx_name = "canUndo")]
        #[qproperty(bool, busy)]
        #[qproperty(i32, failures)]
        type RulesBackend = super::RulesBackendRust;

        /// The Settings window was asked for the rule editor or the tester
        /// (`ShowWindow("rule-editor" | "test-rules", argument)`).
        #[qinvokable]
        fn request(self: Pin<&mut Self>, key: &QString, argument: &QString);

        /// The pending request as JSON `{key, argument}`, or empty; taking
        /// it clears it.
        #[qinvokable]
        #[cxx_name = "takeRequest"]
        fn take_request(self: Pin<&mut Self>) -> QString;

        /// Read the installed apps (`GetApps(true)`) into `appsJson`.
        #[qinvokable]
        #[cxx_name = "loadApps"]
        fn load_apps(self: Pin<&mut Self>);

        /// The list's rows (RUL-07) as JSON.
        #[qinvokable]
        fn rows(self: &Self, config_json: &QString, apps_json: &QString) -> QString;

        /// The patch that turns rule `index` on or off (RUL-07).
        #[qinvokable]
        #[cxx_name = "togglePatch"]
        fn toggle_patch(self: &Self, config_json: &QString, index: i32, enabled: bool) -> QString;

        /// The patch that moves rule `from` to `to` (RUL-04).
        #[qinvokable]
        #[cxx_name = "movePatch"]
        fn move_patch(self: &Self, config_json: &QString, from: i32, to: i32) -> QString;

        /// The patch that deletes rule `index`; Undo can bring it back once
        /// `deletionSent` and `saveAnswered` saw it saved (RUL-06).
        #[qinvokable]
        #[cxx_name = "deletePatch"]
        fn delete_patch(self: Pin<&mut Self>, config_json: &QString, index: i32) -> QString;

        /// The patch that deletes every rule; Undo can bring them back, as
        /// after `deletePatch`.
        #[qinvokable]
        #[cxx_name = "deleteAllPatch"]
        fn delete_all_patch(self: Pin<&mut Self>, config_json: &QString) -> QString;

        /// The patch that puts the last deleted rules back; empty when
        /// they are all there. The undo is kept, so it is offered again if
        /// this save is refused (RUL-06).
        #[qinvokable]
        #[cxx_name = "undoPatch"]
        fn undo_patch(self: &Self, config_json: &QString) -> QString;

        /// Whether the configuration still lacks a rule the last delete took
        /// out: Undo is offered only then (RUL-06).
        #[qinvokable]
        #[cxx_name = "undoNeeded"]
        fn undo_needed(self: &Self, config_json: &QString) -> bool;

        /// The patch `deletePatch` or `deleteAllPatch` built went out as
        /// `SettingsBackend.applyTracked`'s `ticket`.
        #[qinvokable]
        #[cxx_name = "deletionSent"]
        fn deletion_sent(self: Pin<&mut Self>, ticket: i32);

        /// `SettingsBackend.saveFinished`: a saved deletion is offered for
        /// Undo now (RUL-06).
        #[qinvokable]
        #[cxx_name = "saveAnswered"]
        fn save_answered(self: Pin<&mut Self>, ticket: i32, ok: bool);

        /// Forget the undo (the toast timed out).
        #[qinvokable]
        #[cxx_name = "dropUndo"]
        fn drop_undo(self: Pin<&mut Self>);

        /// The patch that adds a copy of rule `index` below it.
        #[qinvokable]
        #[cxx_name = "duplicatePatch"]
        fn duplicate_patch(self: &Self, config_json: &QString, index: i32) -> QString;

        /// The patch that saves `draft` over the rule the editor was opened
        /// on (`opened_json` the configuration as it was then, `index` the
        /// rule's position in it; empty for a new rule, added at the bottom,
        /// RUL-20). Empty when the draft is not a rule or the opened one is
        /// gone, changed or cannot be told from a twin (RUL-28).
        #[qinvokable]
        #[cxx_name = "savePatch"]
        fn save_patch(
            self: &Self,
            config_json: &QString,
            opened_json: &QString,
            index: i32,
            draft_json: &QString,
        ) -> QString;

        /// Where the rule `index` of the configuration `opened_json` sits in
        /// `config_json`, or -1 when it is gone, changed or cannot be told
        /// from a twin: the editor's rule (RUL-20, RUL-28).
        #[qinvokable]
        #[cxx_name = "editorPosition"]
        fn editor_position(
            self: &Self,
            config_json: &QString,
            opened_json: &QString,
            index: i32,
        ) -> i32;

        /// Rule `index` exactly as the configuration holds it, or empty: what
        /// the editor keeps to find the rule again.
        #[qinvokable]
        #[cxx_name = "ruleAt"]
        fn rule_at(self: &Self, config_json: &QString, index: i32) -> QString;

        /// Where the rule `origin_json` (from `ruleAt`, `index` its position
        /// then) sits now, or -1 when it is gone or changed (RUL-20, RUL-28).
        #[qinvokable]
        #[cxx_name = "positionOf"]
        fn position_of(
            self: &Self,
            config_json: &QString,
            origin_json: &QString,
            index: i32,
        ) -> i32;

        /// Whether `target_json` can open a new window, going by the targets
        /// in `inventory_json` (RUL-23).
        #[qinvokable]
        #[cxx_name = "canForceNewWindow"]
        fn can_force_new_window(
            self: &Self,
            inventory_json: &QString,
            target_json: &QString,
        ) -> bool;

        /// A new rule's draft, filled from a `rule-editor` argument
        /// (PICK-31).
        #[qinvokable]
        #[cxx_name = "newDraft"]
        fn new_draft(self: &Self, config_json: &QString, argument: &QString) -> QString;

        /// Rule `index` as a draft, or empty.
        #[qinvokable]
        #[cxx_name = "draftFor"]
        fn draft_for(self: &Self, config_json: &QString, index: i32) -> QString;

        /// Whether the draft can be saved and what to flag (RUL-14, RUL-18,
        /// RUL-27), as JSON.
        #[qinvokable]
        fn check(self: &Self, draft_json: &QString, config_json: &QString) -> QString;

        /// The kinds of URL matcher with their examples (RUL-14, RUL-19)
        /// as JSON, without their translatable names.
        #[qinvokable]
        #[cxx_name = "matcherKinds"]
        fn matcher_kinds(self: &Self) -> QString;

        /// The source-app rows of a draft (RUL-16) as JSON.
        #[qinvokable]
        #[cxx_name = "sourceRows"]
        fn source_rows(self: &Self, specs_json: &QString, apps_json: &QString) -> QString;

        /// The link the tester starts from for this draft (RUL-19).
        #[qinvokable]
        #[cxx_name = "testUrl"]
        fn test_url(self: &Self, draft_json: &QString) -> QString;

        /// Export every rule with its script to the chosen file (RUL-02).
        #[qinvokable]
        #[cxx_name = "exportTo"]
        fn export_to(self: Pin<&mut Self>, file_url: &QString);

        /// Add the rules of the chosen file at the end (RUL-02).
        #[qinvokable]
        #[cxx_name = "importFrom"]
        fn import_from(self: Pin<&mut Self>, file_url: &QString);

        /// A request is pending (`takeRequest`).
        #[qsignal]
        fn requested(self: Pin<&mut Self>);

        /// Rules were imported; the configuration changed.
        #[qsignal]
        fn imported(self: Pin<&mut Self>, count: i32);

        /// A deletion of `count` rules (`name` when it was one) can be
        /// undone for the next few seconds (RUL-06); each one starts the
        /// time again.
        #[qsignal]
        #[cxx_name = "undoArmed"]
        fn undo_armed(self: Pin<&mut Self>, count: i32, name: QString);

        /// The rules were written to the chosen file (RUL-02).
        #[qsignal]
        fn exported(self: Pin<&mut Self>);
    }

    impl cxx_qt::Threading for RulesBackend {}
}

use core::pin::Pin;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use serde_json::{Value, json};
use wye_core::{Modifiers, Rule};
use wye_ui_model::rules::draft::{self, Prefill};
use wye_ui_model::rules::list;
use wye_ui_model::rules::matcher_kinds::MATCHER_KINDS;
use wye_ui_model::rules::ops::{self, Removed};
use wye_ui_model::rules::origin::Origin;

use crate::error_text::{self, ErrorText};
use crate::json_text::{json_text, q};
use crate::rules::deletions::Deletions;
use crate::rules::files;
use crate::service;
use crate::settings::icon::ICONS;

/// What the page keeps besides its properties.
#[derive(Default)]
pub struct RulesBackendRust {
    apps_json: QString,
    error: QString,
    error_kind: QString,
    can_undo: bool,
    busy: bool,
    /// Imports and exports that failed since the host started, so a quit sees
    /// a repeat of the same failure (SET-06).
    failures: i32,
    /// `{key, argument}` of the last `request`, until taken.
    pending: Option<Value>,
    /// What the last delete took out (RUL-06).
    removed: Removed,
    /// The deletions whose saves are still out.
    deletions: Deletions,
}

/// `value` as JSON text in a `QString`.
fn text(value: &Value) -> QString {
    q(&value.to_string())
}

fn index(value: i32) -> Option<usize> {
    usize::try_from(value).ok()
}

/// The rules of `config_json`, or `None` (logged) when they cannot be
/// read: no change is built then, since one built on an empty list would
/// delete every rule.
fn rules(config_json: &QString) -> Option<Vec<Rule>> {
    list::rules_of(&config_json.to_string())
        .inspect_err(|error| tracing::warn!(%error, "cannot change the rules"))
        .ok()
}

/// The patch that saves `rules`, or empty (QML then saves nothing).
fn patch_text(rules: &[Rule]) -> QString {
    ops::patch(rules).map_or_else(
        |error| {
            tracing::warn!(%error, "cannot write the rules");
            QString::default()
        },
        |patch| text(&patch),
    )
}

/// `browsers.alternative-key` of the configuration (RUL-27).
fn alternative_key(config_json: &QString) -> Modifiers {
    serde_json::from_str::<Value>(&config_json.to_string())
        .ok()
        .and_then(|config| config.pointer("/browsers/alternative-key").cloned())
        .and_then(|keys| serde_json::from_value(keys).ok())
        .unwrap_or_else(|| wye_core::Config::default().browsers.alternative_key)
}

/// What a file transfer brought, from the service's `answer` around the
/// file's own result.
///
/// # Errors
///
/// Why it failed, for the message bar: the service's refusal or the file's.
fn transferred<T>(answer: Result<Result<T, String>, wye_api::Error>) -> Result<T, ErrorText> {
    answer
        .map_err(|error| error_text::describe(&error))?
        .map_err(ErrorText::plain)
}

#[allow(
    clippy::unused_self,
    reason = "a QML invokable belongs to the object although the answer does not depend on its state"
)]
impl qobject::RulesBackend {
    /// See the bridge declaration.
    pub fn request(mut self: Pin<&mut Self>, key: &QString, argument: &QString) {
        let pending = json!({"key": key.to_string(), "argument": argument.to_string()});
        self.as_mut().rust_mut().get_mut().pending = Some(pending);
        self.requested();
    }

    /// See the bridge declaration.
    pub fn take_request(mut self: Pin<&mut Self>) -> QString {
        self.as_mut()
            .rust_mut()
            .get_mut()
            .pending
            .take()
            .map_or_else(QString::default, |pending| text(&pending))
    }

    /// See the bridge declaration.
    pub fn load_apps(self: Pin<&mut Self>) {
        service::request(
            self.qt_thread(),
            |proxy| async move { proxy.get_apps(true).await },
            |backend, answer| match answer {
                Ok(json) => backend.set_apps_json(q(&json)),
                Err(error) => tracing::info!(%error, "no apps for the rule summaries"),
            },
        );
    }

    /// See the bridge declaration.
    pub fn rows(&self, config_json: &QString, apps_json: &QString) -> QString {
        let names = list::app_names(&apps_json.to_string());
        let shown = list::rules_of(&config_json.to_string()).unwrap_or_default();
        let rows = list::rows(&shown, &names);
        q(&json_text(&rows))
    }

    /// See the bridge declaration.
    pub fn toggle_patch(&self, config_json: &QString, at: i32, enabled: bool) -> QString {
        let (Some(rules), Some(at)) = (rules(config_json), index(at)) else {
            return QString::default();
        };
        patch_text(&ops::toggled(&rules, at, enabled))
    }

    /// See the bridge declaration.
    pub fn move_patch(&self, config_json: &QString, from: i32, to: i32) -> QString {
        match (rules(config_json), index(from), index(to)) {
            (Some(rules), Some(from), Some(to)) => patch_text(&ops::moved(&rules, from, to)),
            _ => QString::default(),
        }
    }

    /// See the bridge declaration.
    pub fn delete_patch(self: Pin<&mut Self>, config_json: &QString, at: i32) -> QString {
        let (Some(rules), Some(at)) = (rules(config_json), index(at)) else {
            return QString::default();
        };
        let (rest, removed) = ops::removed(&rules, at);
        let patch = patch_text(&rest);
        if !patch.is_empty() {
            self.rust_mut().get_mut().deletions.build(removed);
        }
        patch
    }

    /// See the bridge declaration.
    pub fn delete_all_patch(self: Pin<&mut Self>, config_json: &QString) -> QString {
        let Some(rules) = rules(config_json) else {
            return QString::default();
        };
        let removed = ops::all_removed(&rules);
        self.rust_mut().get_mut().deletions.build(removed);
        patch_text(&[])
    }

    /// See the bridge declaration.
    pub fn undo_patch(&self, config_json: &QString) -> QString {
        rules(config_json)
            .filter(|rules| self.removed.restorable(rules))
            .map_or_else(QString::default, |rules| {
                patch_text(&self.removed.restored(&rules))
            })
    }

    /// See the bridge declaration.
    pub fn undo_needed(&self, config_json: &QString) -> bool {
        list::rules_of(&config_json.to_string()).is_ok_and(|rules| self.removed.restorable(&rules))
    }

    /// See the bridge declaration.
    pub fn deletion_sent(mut self: Pin<&mut Self>, ticket: i32) {
        let saved = self.as_mut().rust_mut().get_mut().deletions.sent(ticket);
        if let Some(removed) = saved {
            self.remember(removed);
        }
    }

    /// See the bridge declaration.
    pub fn save_answered(mut self: Pin<&mut Self>, ticket: i32, ok: bool) {
        let saved = self
            .as_mut()
            .rust_mut()
            .get_mut()
            .deletions
            .answered(ticket, ok);
        if let Some(removed) = saved {
            self.remember(removed);
        }
    }

    /// See the bridge declaration.
    pub fn drop_undo(self: Pin<&mut Self>) {
        self.remember(Removed::default());
    }

    /// Keep `removed` as what Undo brings back, and say so unless it is
    /// empty (RUL-06).
    fn remember(mut self: Pin<&mut Self>, removed: Removed) {
        let armed = !removed.is_empty();
        let (count, name) = removed.summary();
        let (count, name) = (i32::try_from(count).unwrap_or(i32::MAX), q(name));
        self.as_mut().set_can_undo(armed);
        self.as_mut().rust_mut().get_mut().removed = removed;
        if armed {
            self.undo_armed(count, name);
        }
    }

    /// See the bridge declaration.
    pub fn duplicate_patch(&self, config_json: &QString, at: i32) -> QString {
        let (Some(rules), Some(at)) = (rules(config_json), index(at)) else {
            return QString::default();
        };
        let id = draft::fresh_id(&rules, draft::seed());
        patch_text(&ops::duplicated(&rules, at, &id))
    }

    /// See the bridge declaration.
    pub fn save_patch(
        &self,
        config_json: &QString,
        opened_json: &QString,
        at: i32,
        draft_json: &QString,
    ) -> QString {
        let rule = serde_json::from_str::<Value>(&draft_json.to_string())
            .map_err(|error| error.to_string())
            .and_then(|draft| draft::rule_of(&draft));
        let opened_text = opened_json.to_string();
        let opened = (!opened_text.is_empty()).then(|| list::rules_of(&opened_text));
        match (rules(config_json), rule, opened.transpose()) {
            (Some(rules), Ok(rule), Ok(opened)) => {
                let opened = match opened.as_deref() {
                    Some(opened) => {
                        let Some(origin) = Origin::of(opened, index(at).unwrap_or_default()) else {
                            return QString::default();
                        };
                        if origin.position(&rules).is_none() {
                            return QString::default();
                        }
                        Some(origin)
                    }
                    None => None,
                };
                ops::replaced(&rules, opened.as_ref().map(Origin::opened), rule)
                    .map_or_else(QString::default, |list| patch_text(&list))
            }
            (None, _, _) => QString::default(),
            (_, Err(error), _) => {
                tracing::warn!(%error, "the rule draft is not a rule");
                QString::default()
            }
            (_, _, Err(error)) => {
                tracing::warn!(%error, "the opened rules are not rules");
                QString::default()
            }
        }
    }

    /// See the bridge declaration.
    pub fn editor_position(&self, config_json: &QString, opened_json: &QString, at: i32) -> i32 {
        rules(config_json)
            .zip(rules(opened_json))
            .and_then(|(rules, opened)| {
                Origin::of(&opened, index(at).unwrap_or_default())?.position(&rules)
            })
            .and_then(|found| i32::try_from(found).ok())
            .unwrap_or(-1)
    }

    /// See the bridge declaration.
    pub fn rule_at(&self, config_json: &QString, at: i32) -> QString {
        let rules = list::rules_of(&config_json.to_string()).unwrap_or_default();
        index(at)
            .and_then(|at| rules.get(at))
            .and_then(|rule| serde_json::to_string(rule).ok())
            .map_or_else(QString::default, |json| q(&json))
    }

    /// See the bridge declaration.
    pub fn position_of(&self, config_json: &QString, origin_json: &QString, at: i32) -> i32 {
        serde_json::from_str::<Rule>(&origin_json.to_string())
            .ok()
            .zip(list::rules_of(&config_json.to_string()).ok())
            .and_then(|(opened, rules)| {
                ops::position_of(&rules, &opened, index(at).unwrap_or_default())
            })
            .and_then(|found| i32::try_from(found).ok())
            .unwrap_or(-1)
    }

    /// See the bridge declaration.
    pub fn can_force_new_window(&self, inventory_json: &QString, target_json: &QString) -> bool {
        serde_json::from_str::<Value>(&target_json.to_string())
            .is_ok_and(|target| list::opens_new_window(&inventory_json.to_string(), &target))
    }

    /// See the bridge declaration.
    pub fn new_draft(&self, config_json: &QString, argument: &QString) -> QString {
        let rules = list::rules_of(&config_json.to_string()).unwrap_or_default();
        let id = draft::fresh_id(&rules, draft::seed());
        text(&draft::new_draft(
            &Prefill::parse(&argument.to_string()),
            &id,
        ))
    }

    /// See the bridge declaration.
    pub fn draft_for(&self, config_json: &QString, at: i32) -> QString {
        let rules = list::rules_of(&config_json.to_string()).unwrap_or_default();
        let id = draft::fresh_id(&rules, draft::seed());
        index(at)
            .and_then(|at| draft::draft_for(&rules, at, &id))
            .map_or_else(QString::default, |draft| text(&draft))
    }

    /// See the bridge declaration.
    pub fn check(&self, draft_json: &QString, config_json: &QString) -> QString {
        let check = match serde_json::from_str::<Value>(&draft_json.to_string()) {
            Ok(draft) => draft::check(&draft, alternative_key(config_json)),
            Err(error) => draft::Check {
                error: error.to_string(),
                ..draft::Check::default()
            },
        };
        q(&serde_json::to_string(&check).unwrap_or_default())
    }

    /// See the bridge declaration.
    pub fn matcher_kinds(&self) -> QString {
        q(&json_text(&MATCHER_KINDS))
    }

    /// See the bridge declaration.
    pub fn source_rows(&self, specs_json: &QString, apps_json: &QString) -> QString {
        let specs: Vec<String> = serde_json::from_str(&specs_json.to_string()).unwrap_or_default();
        let rows = list::source_rows(&specs, &apps_json.to_string(), ICONS);
        q(&json_text(&rows))
    }

    /// See the bridge declaration.
    pub fn test_url(&self, draft_json: &QString) -> QString {
        serde_json::from_str::<Value>(&draft_json.to_string())
            .map_or_else(|_| QString::default(), |draft| q(&draft::test_url(&draft)))
    }

    /// Show `text` in the message bar; empty clears it.
    fn show_error(mut self: Pin<&mut Self>, text: &ErrorText) {
        self.as_mut().set_error_kind(q(text.kind));
        self.set_error(q(&text.detail));
    }

    /// A file transfer failed with `error`: show it and count it.
    fn fail(mut self: Pin<&mut Self>, error: &ErrorText) {
        let failures = self.failures.saturating_add(1);
        self.as_mut().set_failures(failures);
        self.show_error(error);
    }

    /// See the bridge declaration.
    pub fn export_to(mut self: Pin<&mut Self>, file_url: &QString) {
        let chosen = file_url.to_string();
        self.as_mut().set_busy(true);
        service::request(
            self.qt_thread(),
            move |proxy| async move {
                let text = proxy.export_rules().await?;
                Ok::<_, wye_api::Error>(
                    files::off_thread(move || files::write(&chosen, &text)).await,
                )
            },
            |mut backend, answer| {
                backend.as_mut().set_busy(false);
                match transferred(answer) {
                    Ok(()) => backend.exported(),
                    Err(error) => backend.fail(&error),
                }
            },
        );
    }

    /// See the bridge declaration.
    pub fn import_from(mut self: Pin<&mut Self>, file_url: &QString) {
        let chosen = file_url.to_string();
        self.as_mut().set_busy(true);
        service::request(
            self.qt_thread(),
            move |proxy| async move {
                match files::off_thread(move || files::read(&chosen)).await {
                    Ok(text) => proxy.import_rules(&text).await.map(Ok),
                    Err(error) => Ok(Err(error)),
                }
            },
            |mut backend, answer| {
                backend.as_mut().set_busy(false);
                match transferred(answer) {
                    Ok(count) => backend.imported(i32::try_from(count).unwrap_or(i32::MAX)),
                    Err(error) => backend.fail(&error),
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rul_02_a_refused_import_is_worded_without_the_bus_name() {
        let refused = transferred::<u32>(Err(wye_api::Error::InvalidArgs("not rules".into())));
        let expected = ErrorText {
            kind: "refused",
            detail: "not rules".into(),
        };
        assert_eq!(refused, Err(expected));
        assert_eq!(
            transferred::<u32>(Ok(Err("no such file".into()))),
            Err(ErrorText::plain("no such file"))
        );
        assert_eq!(transferred(Ok(Ok(2))), Ok(2));
    }
}
