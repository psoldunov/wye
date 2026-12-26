//! `SettingsBackend`: the Rust side of the Settings window
//! (03-settings-window.md). A QML singleton, so every page, component and
//! sheet reaches it as `SettingsBackend`.
//!
//! It holds the configuration, status, targets and services the service
//! returned in its `Edits` (`wye_ui_model::edits`) and publishes them to QML
//! as JSON text properties. Every control calls one invokable that turns its
//! value into a merge patch (`settings::patch`), which shows at once and is
//! saved in its turn; a refused one is taken back and raises `error` (SET-06).
//! While the window is on screen it follows the service's `PropertiesChanged`
//! (`service::watch`) and reads what moved, so changes made elsewhere (`wye
//! default`, a new browser) show without a restart.
//!
//! Under `wye-ui --self-test` there is no service: `loadFixture` fills the
//! snapshot from the fixture and every change stays local (`offline`).
//!
//! `generation` counts every change of the snapshot: a QML binding that
//! calls a query invokable (`targetMenu`, `shownRows`) reads it first, so it
//! runs again when the data changed.
//!
//! Used from `qml/settings/` and `qml/components/`.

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
        #[qproperty(QString, config_json, cxx_name = "configJson")]
        #[qproperty(QString, config_revision, cxx_name = "configRevision")]
        #[qproperty(QString, status_json, cxx_name = "statusJson")]
        #[qproperty(QString, targets_json, cxx_name = "targetsJson")]
        #[qproperty(QString, services_json, cxx_name = "servicesJson")]
        #[qproperty(QString, fixture_apps_json, cxx_name = "fixtureAppsJson")]
        #[qproperty(QString, error)]
        #[qproperty(QString, error_kind, cxx_name = "errorKind")]
        #[qproperty(QString, connection_error, cxx_name = "connectionError")]
        #[qproperty(QString, connection_error_kind, cxx_name = "connectionErrorKind")]
        #[qproperty(bool, loaded)]
        #[qproperty(bool, offline)]
        #[qproperty(bool, writable)]
        #[qproperty(bool, held_keys_available, cxx_name = "heldKeysAvailable")]
        #[qproperty(i32, generation)]
        #[qproperty(i32, popups)]
        #[qproperty(i32, settling)]
        #[qproperty(bool, clipboard_watch_available, cxx_name = "clipboardWatchAvailable")]
        #[qproperty(bool, expansion_loaded, cxx_name = "expansionLoaded")]
        #[qproperty(QString, shortcuts_json, cxx_name = "shortcutsJson")]
        #[qproperty(bool, live)]
        type SettingsBackend = super::SettingsBackendRust;

        /// Read everything again from the service.
        #[qinvokable]
        fn refresh(self: Pin<&mut Self>);

        /// Read what changed since the last read. The service's change
        /// signals call it while `live`; the window also calls it when it
        /// becomes active.
        #[qinvokable]
        fn poll(self: Pin<&mut Self>);

        /// Forget the last error.
        #[qinvokable]
        #[cxx_name = "clearError"]
        fn clear_error(self: Pin<&mut Self>);

        /// Save a merge patch (SET-06). `patchJson` is the patch.
        #[qinvokable]
        #[cxx_name = "applyPatch"]
        fn apply_patch(self: Pin<&mut Self>, patch_json: &QString);

        /// `applyPatch` for a caller that waits for the answer: `saveFinished`
        /// carries the number returned (RUL-06, RUL-20). 0 when the change is
        /// already in place (a fixture); -1 when `patchJson` is not a patch.
        #[qinvokable]
        #[cxx_name = "applyTracked"]
        fn apply_tracked(self: Pin<&mut Self>, patch_json: &QString) -> i32;

        /// Whether every save and `UiState` write is answered: quitting
        /// waits for it (SET-06, SET-08).
        #[qinvokable]
        #[cxx_name = "writesIdle"]
        fn writes_idle(self: &Self) -> bool;

        /// How many saves and `UiState` writes have failed so far.
        #[qinvokable]
        #[cxx_name = "failedWrites"]
        fn failed_writes(self: &Self) -> i32;

        /// The change `applyTracked` numbered `ticket` was answered; `ok` false
        /// means refused, with the reason in `error`. `configJson` shows the
        /// outcome already.
        #[qsignal]
        #[cxx_name = "saveFinished"]
        fn save_finished(self: Pin<&mut Self>, ticket: i32, ok: bool);

        /// Set the key at the dotted `path` (`general.show-tray-icon`) to
        /// `valueJson`: switches, radio groups, entries.
        #[qinvokable]
        #[cxx_name = "setValue"]
        fn set_value(self: Pin<&mut Self>, path: &QString, value_json: &QString);

        /// Set the target at `path` (`browsers.primary`) to `targetJson`.
        #[qinvokable]
        #[cxx_name = "setTarget"]
        fn set_target(self: Pin<&mut Self>, path: &QString, target_json: &QString);

        /// Map web service `service` to `targetJson` (APP-04, APP-06).
        #[qinvokable]
        #[cxx_name = "setServiceTarget"]
        fn set_service_target(self: Pin<&mut Self>, service: &QString, target_json: &QString);

        /// Set the modifier chooser at `path` to `namesJson`, a JSON array
        /// of the pressed buttons (KEY-01).
        #[qinvokable]
        #[cxx_name = "setModifiers"]
        fn set_modifiers(self: Pin<&mut Self>, path: &QString, names_json: &QString);

        /// The target menu's rows as JSON (TGT-02). `surface`: `browsers`,
        /// `apps`, `rule`. `service` is the mapped web service, if any.
        #[qinvokable]
        #[cxx_name = "targetMenu"]
        fn target_menu(
            self: &Self,
            surface: &QString,
            current_json: &QString,
            service: &QString,
        ) -> QString;

        /// The row for the closed popup (TGT-01) as JSON.
        #[qinvokable]
        #[cxx_name = "targetLabel"]
        fn target_label(
            self: &Self,
            surface: &QString,
            current_json: &QString,
            service: &QString,
        ) -> QString;

        /// The shown browsers sheet's rows as JSON (SHOWN-02, SHOWN-03).
        #[qinvokable]
        #[cxx_name = "shownRows"]
        fn shown_rows(self: &Self) -> QString;

        /// Check or uncheck a row (SHOWN-03).
        #[qinvokable]
        #[cxx_name = "shownToggle"]
        fn shown_toggle(self: Pin<&mut Self>, target_json: &QString, checked: bool);

        /// Move a checked row (SHOWN-03); indices are among checked rows.
        #[qinvokable]
        #[cxx_name = "shownMove"]
        fn shown_move(self: Pin<&mut Self>, from: i32, to: i32);

        /// Give a row a hotkey, or none when `key` is empty (SHOWN-04).
        #[qinvokable]
        #[cxx_name = "shownSetHotkey"]
        fn shown_set_hotkey(self: Pin<&mut Self>, target_json: &QString, key: &QString);

        /// Add an app chosen with "+" (SHOWN-05).
        #[qinvokable]
        #[cxx_name = "shownAdd"]
        fn shown_add(self: Pin<&mut Self>, target_json: &QString);

        /// Remove an app added with "+" (SHOWN-08).
        #[qinvokable]
        #[cxx_name = "shownRemove"]
        fn shown_remove(self: Pin<&mut Self>, target_json: &QString);

        /// The hotkey popup's choices as JSON (SHOWN-04, KEY-12).
        #[qinvokable]
        #[cxx_name = "hotkeyChoices"]
        fn hotkey_choices(self: &Self) -> QString;

        /// Check a recorded hotkey; JSON `{ok, key}` or `{ok, error}`.
        #[qinvokable]
        #[cxx_name = "checkHotkey"]
        fn check_hotkey(self: &Self, recorded: &QString) -> QString;

        /// A key press for a recorder (KEY-02): JSON `{kind: pending |
        /// cancel | clear | binding, stored, label}`.
        #[qinvokable]
        #[cxx_name = "recordKey"]
        fn record_key(
            self: &Self,
            key: i32,
            text: &QString,
            native_scan_code: i32,
            modifiers: i32,
            single: bool,
        ) -> QString;

        /// Stored bindings (a JSON array) as they read in a chip (KEY-03).
        #[qinvokable]
        #[cxx_name = "bindingLabels"]
        fn binding_labels(self: &Self, stored_json: &QString) -> QString;

        /// The help popover text for `id` (BLK-08); empty when unknown.
        #[qinvokable]
        #[cxx_name = "helpText"]
        fn help_text(self: &Self, id: &QString) -> QString;

        /// Whether the user dismissed callout `id` (BLK-09).
        #[qinvokable]
        #[cxx_name = "isCalloutDismissed"]
        fn is_callout_dismissed(self: &Self, id: &QString) -> bool;

        /// Hide callout `id` for good (BLK-09).
        #[qinvokable]
        #[cxx_name = "dismissCallout"]
        fn dismiss_callout(self: Pin<&mut Self>, id: &QString);

        /// Remember the page shown last (SET-08).
        #[qinvokable]
        #[cxx_name = "rememberPage"]
        fn remember_page(self: Pin<&mut Self>, page: &QString);

        /// Remember an app just picked in the app chooser (TGT-06):
        /// `infoJson` is a `TargetInfo`, so the target rows and the rule
        /// editor can name it before the service lists it.
        #[qinvokable]
        #[cxx_name = "rememberChosen"]
        fn remember_chosen(self: Pin<&mut Self>, info_json: &QString);

        /// Merge a patch into `Status.uiState` (`UpdateUiState`).
        #[qinvokable]
        #[cxx_name = "updateUiState"]
        fn update_ui_state(self: Pin<&mut Self>, patch_json: &QString);

        /// A button that acts on the machine: `make-default`,
        /// `stop-being-default`, `rescan` (GEN-05, BRW-06).
        #[qinvokable]
        fn act(self: Pin<&mut Self>, action: &QString);

        /// Open a link through Wye's own pipeline (BLK-17).
        #[qinvokable]
        #[cxx_name = "openLink"]
        fn open_link(self: Pin<&mut Self>, url: &QString);

        /// A popup or sheet opened: while any is open, Escape closes it and
        /// not the window (SET-07). Components do not call this themselves:
        /// a `WyePopupTracker` pairs it with `popupClosed` exactly once.
        #[qinvokable]
        #[cxx_name = "popupOpened"]
        fn popup_opened(self: Pin<&mut Self>);

        /// A popup or sheet closed.
        #[qinvokable]
        #[cxx_name = "popupClosed"]
        fn popup_closed(self: Pin<&mut Self>);

        /// A popup started its enter or exit transition: it is on screen
        /// but not settled. On Wayland a popup window opened meanwhile
        /// becomes the child of a fading one and goes with it, so a help
        /// popover waits for `settling` to be 0 (BLK-08). Paired by
        /// `WyePopupTracker`, as `popupOpened`.
        #[qinvokable]
        #[cxx_name = "popupSettling"]
        fn popup_settling(self: Pin<&mut Self>);

        /// A popup finished its transition.
        #[qinvokable]
        #[cxx_name = "popupSettled"]
        fn popup_settled(self: Pin<&mut Self>);

        /// Ask the window to open a sheet by name (`shown-browsers`, and
        /// U11's rule editor and tester). The page that owns it listens to
        /// `sheetRequested`.
        #[qinvokable]
        #[cxx_name = "requestSheet"]
        fn request_sheet(self: Pin<&mut Self>, name: &QString);

        /// A sheet was asked for with `requestSheet`.
        #[qsignal]
        #[cxx_name = "sheetRequested"]
        fn sheet_requested(self: Pin<&mut Self>, name: QString);

        /// Ask the window to switch to a page (`picker`, `browsers`, …), for
        /// a link in a note (ADV-08). The window listens to `pageRequested`.
        #[qinvokable]
        #[cxx_name = "requestPage"]
        fn request_page(self: Pin<&mut Self>, name: &QString);

        /// A page was asked for with `requestPage`.
        #[qsignal]
        #[cxx_name = "pageRequested"]
        fn page_requested(self: Pin<&mut Self>, name: QString);

        /// Open a window in the UI host (`ShowWindow`): `script-editor`
        /// with a scope, `history`.
        #[qinvokable]
        #[cxx_name = "showWindow"]
        fn show_window(self: Pin<&mut Self>, window: &QString, argument: &QString);

        /// Open the script editor for `scope` (`global`, `rule:<id>`) when
        /// that script does not exist yet: turning a transform on with no
        /// script opens the editor (SCR-09). Does nothing when the service
        /// cannot say. `rule_name` is the rule's name for the title, which
        /// the service cannot know for a rule not saved yet (SCR-01); empty
        /// for the global script.
        #[qinvokable]
        #[cxx_name = "openScriptIfMissing"]
        fn open_script_if_missing(self: Pin<&mut Self>, scope: &QString, rule_name: &QString);

        /// Show the picker with a sample link (PKS-06).
        #[qinvokable]
        #[cxx_name = "previewPicker"]
        fn preview_picker(self: Pin<&mut Self>);

        /// Forget every history entry (ADV-09).
        #[qinvokable]
        #[cxx_name = "clearHistory"]
        fn clear_history(self: Pin<&mut Self>);

        /// Set the section at the dotted `path` (`picker.keys`) to its
        /// defaults: "Reset to Defaults" (KEY-04).
        #[qinvokable]
        #[cxx_name = "resetSection"]
        fn reset_section(self: Pin<&mut Self>, path: &QString);

        /// The rows of the picker keys sheet in order (KEY-20, KEY-22): JSON
        /// `{actions, holdActions}`, each `[{key, title}]`.
        #[qinvokable]
        #[cxx_name = "pickerKeyActions"]
        fn picker_key_actions(self: &Self) -> QString;

        /// May picker `action` take the recorded binding (KEY-21)? JSON
        /// `{status: free | duplicate | clash | invalid, message}`.
        #[qinvokable]
        #[cxx_name = "checkPickerKey"]
        fn check_picker_key(self: &Self, action: &QString, binding: &QString) -> QString;

        /// Give `action` the binding; with `replace`, take it from what
        /// used it (KEY-02, KEY-21).
        #[qinvokable]
        #[cxx_name = "setPickerKey"]
        fn set_picker_key(self: Pin<&mut Self>, action: &QString, binding: &QString, replace: bool);

        /// May the held-modifier action take these pressed names (JSON
        /// array)? Same answer as `checkPickerKey` (KEY-21).
        #[qinvokable]
        #[cxx_name = "checkPickerModifiers"]
        fn check_picker_modifiers(self: &Self, which: &QString, names_json: &QString) -> QString;

        /// Give the held-modifier action the pressed names (KEY-01, KEY-21).
        #[qinvokable]
        #[cxx_name = "setPickerModifiers"]
        fn set_picker_modifiers(
            self: Pin<&mut Self>,
            which: &QString,
            names_json: &QString,
            replace: bool,
        );

        /// Read the global shortcuts into `shortcutsJson` (ADV-05).
        #[qinvokable]
        #[cxx_name = "loadShortcuts"]
        fn load_shortcuts(self: Pin<&mut Self>);

        /// Bind a global shortcut; an empty binding clears it (ADV-05 to
        /// ADV-07).
        #[qinvokable]
        #[cxx_name = "setShortcut"]
        fn set_shortcut(self: Pin<&mut Self>, action: &QString, binding: &QString);

        /// Open the shortcut mechanism's own dialog (KEY-40 "Change…").
        #[qinvokable]
        #[cxx_name = "configureShortcuts"]
        fn configure_shortcuts(self: Pin<&mut Self>);

        /// Read the URL expansion catalogue (DLG-EXP); `expansionLoaded`
        /// turns true.
        #[qinvokable]
        #[cxx_name = "loadExpansion"]
        fn load_expansion(self: Pin<&mut Self>);

        /// The expansion sheet's rows as JSON (DLG-EXP-01, DLG-EXP-02).
        #[qinvokable]
        #[cxx_name = "expansionRows"]
        fn expansion_rows(self: &Self) -> QString;

        /// Turn a wrapper or a short-link domain on or off.
        #[qinvokable]
        #[cxx_name = "expansionToggle"]
        fn expansion_toggle(self: Pin<&mut Self>, id: &QString, enabled: bool);

        /// Add a short-link domain (DLG-EXP-02). Returns why it cannot be
        /// added, or an empty string.
        #[qinvokable]
        #[cxx_name = "expansionAddDomain"]
        fn expansion_add_domain(self: Pin<&mut Self>, domain: &QString) -> QString;

        /// Remove a domain the user added (DLG-EXP-02).
        #[qinvokable]
        #[cxx_name = "expansionRemoveDomain"]
        fn expansion_remove_domain(self: Pin<&mut Self>, domain: &QString);

        /// Show what a fixture says instead of asking the service; every
        /// change then stays local. False when the fixture is not valid.
        #[qinvokable]
        #[cxx_name = "loadFixture"]
        fn load_fixture(self: Pin<&mut Self>, fixture_json: &QString) -> bool;
    }

    #[namespace = "rust::cxxqtlib1"]
    unsafe extern "C++" {
        include!("cxx-qt-lib/common.h");

        /// A new `SettingsBackend` with nothing read, for the tests.
        #[cxx_name = "make_unique"]
        #[allow(dead_code, reason = "constructs a backend for its tests")]
        fn new_settings() -> UniquePtr<SettingsBackend>;
    }

    impl cxx_qt::Threading for SettingsBackend {}
}

use core::pin::Pin;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use serde_json::Value;
use wye_api::Error;
use wye_api::expansion::ExpansionCatalogue;
use wye_api::shortcuts::Shortcuts;
use wye_ui_model::edits::{Edits, Step, Write};
use wye_ui_model::service::Change;
use wye_ui_model::settings::expansion::Catalogue;
use wye_ui_model::settings::fixture::Fixture;
use wye_ui_model::settings::patch;
use wye_ui_model::settings::snapshot::Snapshot;
use wye_ui_model::settings::sync::{Action, Delta};

use crate::about::link;
use crate::error_text::{self, ErrorText};
use crate::json_text::q;
use crate::service;

/// The properties' values and the window's state.
#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one field per boolean Q_PROPERTY QML binds to"
)]
pub struct SettingsBackendRust {
    config_json: QString,
    /// The `ConfigRevision` of `config_json`, as text: it outgrows QML's
    /// integers.
    config_revision: QString,
    status_json: QString,
    targets_json: QString,
    services_json: QString,
    fixture_apps_json: QString,
    error: QString,
    error_kind: QString,
    connection_error: QString,
    connection_error_kind: QString,
    loaded: bool,
    offline: bool,
    writable: bool,
    held_keys_available: bool,
    generation: i32,
    popups: i32,
    settling: i32,
    clipboard_watch_available: bool,
    expansion_loaded: bool,
    shortcuts_json: QString,
    /// Set by QML while the window is on screen: the changes the service
    /// announces are read at once then, and on the next `refresh` otherwise.
    live: bool,
    /// The service's change signals are followed (`service::watch`).
    watching: bool,
    /// What the window shows, and the changes on their way.
    pub(crate) edits: Edits,
    /// The saves and `UiState` writes that failed.
    pub(crate) failures: i32,
    /// The `SetShortcut`, `ClearHistory` and `GetDefaults` (a reset) calls
    /// still to be answered (KEY-04, KEY-50, ADV-09): Ctrl+Q waits for them like for a save.
    pub(crate) pending_changes: u32,
    /// What the service shipped for the expansion sheet (DLG-EXP).
    pub(crate) catalogue: Option<Catalogue>,
    /// The number of the last `GetShortcuts`; an older one's answer is out of
    /// date (ADV-05).
    pub(crate) shortcut_reads: u64,
    /// Fixture data for the calls a fixture stands in for.
    pub(crate) fixture_shortcuts: Option<Shortcuts>,
    pub(crate) fixture_expansion: Option<ExpansionCatalogue>,
}

/// The properties whose changes the window reads: `Status` (the default
/// browser, the file's health) and the two revisions a read compares.
const WATCHED: &[&str] = &["Status", "ConfigRevision", "InventoryRevision"];

/// `value` as JSON text in a `QString`.
fn json<T: serde::Serialize>(value: &T) -> QString {
    q(&serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned()))
}

impl qobject::SettingsBackend {
    /// What the window shows.
    pub(crate) fn snapshot(&self) -> &Snapshot {
        self.rust().edits.shown()
    }

    /// Bring the properties up to date with [`Self::snapshot`].
    pub(crate) fn publish(mut self: Pin<&mut Self>) {
        let snapshot = self.snapshot();
        let config = json(&snapshot.config);
        let revision = q(&snapshot.revision.to_string());
        let status = json(&snapshot.status);
        let targets = json(&snapshot.targets);
        let services = json(&snapshot.services);
        let (writable, held_keys) = (snapshot.writable(), snapshot.held_keys_available());
        let clipboard_watch = snapshot.clipboard_watch_available();
        self.as_mut().set_config_json(config);
        self.as_mut().set_config_revision(revision);
        self.as_mut().set_status_json(status);
        self.as_mut().set_targets_json(targets);
        self.as_mut().set_services_json(services);
        self.as_mut().set_writable(writable);
        self.as_mut().set_held_keys_available(held_keys);
        self.as_mut().set_clipboard_watch_available(clipboard_watch);
        let generation = self.generation().wrapping_add(1);
        self.set_generation(generation);
    }

    /// Make `write` after the changes before it, showing it at once (SET-06,
    /// SET-08). Returns the number `saveFinished` carries once it is answered.
    pub(crate) fn edit(mut self: Pin<&mut Self>, write: Write) -> i32 {
        let (id, step) = self.as_mut().rust_mut().get_mut().edits.edit(write);
        self.follow(step);
        id
    }

    /// Take the `answer` to the call `id`.
    fn answered(mut self: Pin<&mut Self>, id: i32, answer: Result<Option<Delta>, Error>) {
        let step = self
            .as_mut()
            .rust_mut()
            .get_mut()
            .edits
            .answered(id, answer);
        self.follow(step);
    }

    /// Do what `step` says. The change and the reason of a refusal are in place
    /// before the sheet that waits hears how it ended (RUL-20).
    fn follow(mut self: Pin<&mut Self>, step: Step) {
        if step.changed {
            self.as_mut().publish();
        }
        if let Some(error) = &step.refused {
            self.as_mut().count_failure(error);
        }
        for (id, saved) in step.ended {
            self.as_mut().save_finished(id, saved);
        }
        match step.read {
            Some(Ok(())) => {
                self.as_mut().show_connection_error(None);
                self.as_mut().set_loaded(true);
            }
            Some(Err(error)) => {
                tracing::debug!(%error, "cannot read the service");
                let text = error_text::describe(&error);
                self.as_mut().show_connection_error(Some(&text));
            }
            None => {}
        }
        service::run(self.qt_thread(), step.call, Self::answered);
    }

    /// Show why a change was refused, and count it for a quit (SET-06).
    pub(crate) fn count_failure(mut self: Pin<&mut Self>, error: &Error) {
        let rust = self.as_mut().rust_mut().get_mut();
        rust.failures = rust.failures.saturating_add(1);
        self.fail(error);
    }

    /// Show why a request failed with `error`.
    pub(crate) fn fail(self: Pin<&mut Self>, error: &Error) {
        tracing::warn!(%error, "settings request failed");
        self.show_error(&error_text::describe(error));
    }

    /// Show `text` in the message bar; empty clears it.
    pub(crate) fn show_error(mut self: Pin<&mut Self>, text: &ErrorText) {
        self.as_mut().set_error_kind(q(text.kind));
        self.set_error(q(&text.detail));
    }

    /// Show `message`, already worded, or with `kind` for QML to word.
    pub(crate) fn show_message(self: Pin<&mut Self>, kind: &'static str, message: &str) {
        self.show_error(&ErrorText {
            kind,
            detail: message.to_owned(),
        });
    }

    /// Show why the service cannot be read; `None` clears it.
    fn show_connection_error(mut self: Pin<&mut Self>, text: Option<&ErrorText>) {
        let text = text.cloned().unwrap_or_default();
        self.as_mut().set_connection_error_kind(q(text.kind));
        self.set_connection_error(q(&text.detail));
    }

    /// The patch `text` holds, or why it is none, shown in the message bar.
    pub(crate) fn parsed(self: Pin<&mut Self>, text: &QString) -> Option<Value> {
        patch::parse(&text.to_string())
            .map_err(|error| self.show_message("", &error.to_string()))
            .ok()
    }

    /// See the bridge declaration.
    pub fn apply_tracked(mut self: Pin<&mut Self>, patch_json: &QString) -> i32 {
        let Some(patch) = self.as_mut().parsed(patch_json) else {
            return -1;
        };
        let offline = *self.offline();
        let id = self.edit(Write::Config(patch));
        if offline { 0 } else { id }
    }

    /// See the bridge declaration.
    pub fn writes_idle(&self) -> bool {
        self.rust().edits.is_idle() && self.rust().pending_changes == 0
    }

    /// See the bridge declaration.
    pub fn failed_writes(&self) -> i32 {
        self.rust().failures
    }

    /// Save the result of a pure builder, or show why it failed.
    pub(crate) fn save_built(self: Pin<&mut Self>, built: Result<Value, patch::PatchError>) {
        match built {
            Ok(patch) => {
                self.edit(Write::Config(patch));
            }
            Err(error) => self.show_message("", &error.to_string()),
        }
    }

    /// See the bridge declaration.
    pub fn refresh(mut self: Pin<&mut Self>) {
        self.as_mut().watch_service();
        let call = self.as_mut().rust_mut().get_mut().edits.refresh();
        service::run(self.qt_thread(), call, Self::answered);
    }

    /// Follow the properties the window shows, once (SET-06): no polling.
    /// While the window is hidden nothing is read: showing it reads
    /// everything.
    fn watch_service(mut self: Pin<&mut Self>) {
        if *self.offline() || self.rust().watching {
            return;
        }
        self.as_mut().rust_mut().get_mut().watching = true;
        service::watch(self.qt_thread(), WATCHED, |backend, change| match change {
            _ if !*backend.live() => {}
            Change::Moved => backend.poll(),
            Change::Restarted => backend.refresh(),
        });
    }

    /// See the bridge declaration.
    pub fn poll(mut self: Pin<&mut Self>) {
        let call = self.as_mut().rust_mut().get_mut().edits.poll();
        service::run(self.qt_thread(), call, Self::answered);
    }

    /// See the bridge declaration.
    pub fn clear_error(self: Pin<&mut Self>) {
        self.show_message("", "");
    }

    /// See the bridge declaration. An unknown `action` is a mistake in a
    /// page, not something the user can act on, so it is only logged.
    pub fn act(self: Pin<&mut Self>, action: &QString) {
        if *self.offline() {
            return;
        }
        let name = action.to_string();
        let Some(action) = Action::parse(&name) else {
            tracing::warn!(name, "unknown settings action");
            return;
        };
        service::request(
            self.qt_thread(),
            move |proxy| async move { action.run(&proxy).await },
            |mut backend, result| {
                if let Err(error) = result {
                    backend.as_mut().fail(&error);
                }
                backend.poll();
            },
        );
    }

    /// See the bridge declaration.
    pub fn open_link(self: Pin<&mut Self>, url: &QString) {
        if *self.offline() {
            return;
        }
        link::open(self.qt_thread(), url.to_string(), Self::fail);
    }

    /// See the bridge declaration.
    pub fn load_fixture(mut self: Pin<&mut Self>, fixture_json: &QString) -> bool {
        let fixture = match Fixture::parse(&fixture_json.to_string()) {
            Ok(fixture) => fixture,
            Err(error) => {
                tracing::warn!(%error, "cannot read the settings fixture");
                return false;
            }
        };
        self.as_mut().set_offline(true);
        self.as_mut().show_message("", "");
        self.as_mut().show_connection_error(None);
        if let Some(apps) = &fixture.apps {
            self.as_mut().set_fixture_apps_json(json(apps));
        }
        if fixture.shortcuts.is_some() {
            self.as_mut()
                .rust_mut()
                .get_mut()
                .fixture_shortcuts
                .clone_from(&fixture.shortcuts);
        }
        if fixture.expansion.is_some() {
            self.as_mut()
                .rust_mut()
                .get_mut()
                .fixture_expansion
                .clone_from(&fixture.expansion);
        }
        let edits = &mut self.as_mut().rust_mut().get_mut().edits;
        edits.load_fixture(&fixture);
        self.as_mut().publish();
        self.set_loaded(true);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_06_a_quit_waits_for_delete_history() {
        let mut settings = qobject::new_settings();
        let mut settings = settings.pin_mut();
        assert!(settings.writes_idle());
        settings.as_mut().clear_history();
        assert!(!settings.writes_idle());
        settings
            .as_mut()
            .change_answered(Err(Error::failed("the file is busy")));
        assert!(settings.writes_idle());
        assert_eq!(settings.failed_writes(), 1);
        assert_eq!(settings.error().to_string(), "the file is busy");
    }

    #[test]
    fn key_04_set_06_a_quit_waits_for_a_reset_and_its_save() {
        let mut settings = qobject::new_settings();
        let mut settings = settings.pin_mut();
        settings.as_mut().reset_section(&q("picker.keys"));
        assert!(!settings.writes_idle(), "the defaults are on their way");
        let patch = serde_json::json!({"picker": {"keys": {"open": ["Return"]}}});
        settings.as_mut().defaults_answered(Ok(patch));
        assert_eq!(settings.rust().pending_changes, 0);
        assert!(!settings.writes_idle(), "the save is on its way");
    }

    #[test]
    fn key_04_set_06_a_quit_reports_a_failed_reset() {
        let mut settings = qobject::new_settings();
        let mut settings = settings.pin_mut();
        settings.as_mut().reset_section(&q("picker.keys"));
        settings
            .as_mut()
            .defaults_answered(Err(Error::failed("no answer")));
        assert!(settings.writes_idle());
        assert_eq!(settings.failed_writes(), 1);
    }
}
