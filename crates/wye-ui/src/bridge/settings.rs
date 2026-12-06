//! `SettingsBackend`: the Rust side of the Settings window
//! (03-settings-window.md). A QML singleton, so every page, component and
//! sheet reaches it as `SettingsBackend`.
//!
//! It holds the configuration, status, targets and services the service
//! returned (`settings::snapshot`) and publishes them to QML as JSON text
//! properties. Every control calls one invokable that turns its value into
//! a merge patch (`settings::patch`) and saves it with `UpdateConfig`
//! (SET-06): the change shows at once, and a failure reloads the truth and
//! raises `error`. A conflict reloads the revision and applies the patch
//! again (`settings::sync`). While the window is on screen it
//! follows the service's `PropertiesChanged` (`service::watch`) and reads
//! what moved, so changes made elsewhere (`wye default`, a new browser) show
//! without a restart.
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
        #[qproperty(QString, primary_name, cxx_name = "primaryName")]
        #[qproperty(QString, error)]
        #[qproperty(QString, error_kind, cxx_name = "errorKind")]
        #[qproperty(QString, connection_error, cxx_name = "connectionError")]
        #[qproperty(QString, connection_error_kind, cxx_name = "connectionErrorKind")]
        #[qproperty(bool, loaded)]
        #[qproperty(bool, offline)]
        #[qproperty(bool, writable)]
        #[qproperty(bool, held_keys_available, cxx_name = "heldKeysAvailable")]
        #[qproperty(i32, pending)]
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

        /// `applyPatch` for a caller that waits for the answer: the change
        /// shows at once, and `saveFinished` carries the number returned.
        /// 0 when the change is already in place (a fixture); -1 when
        /// `patchJson` is not a patch.
        #[qinvokable]
        #[cxx_name = "applyTracked"]
        fn apply_tracked(self: Pin<&mut Self>, patch_json: &QString) -> i32;

        /// Save a merge patch for a sheet that stays open until the answer
        /// (RUL-20). The change shows once the service holds it, so a
        /// refused one leaves the configuration, and the sheet, as they
        /// were. Returns the number `saveFinished` carries; 0 when the
        /// change is already in place (a fixture); -1 when `patchJson` is
        /// not a patch.
        #[qinvokable]
        #[cxx_name = "submitPatch"]
        fn submit_patch(self: Pin<&mut Self>, patch_json: &QString) -> i32;

        /// Whether every save and `UiState` write is answered: quitting
        /// waits for it (SET-06, SET-08).
        #[qinvokable]
        #[cxx_name = "writesIdle"]
        fn writes_idle(self: &Self) -> bool;

        /// How many saves and `UiState` writes have failed so far.
        #[qinvokable]
        #[cxx_name = "failedWrites"]
        fn failed_writes(self: &Self) -> i32;

        /// Ctrl+Q's `act("quit")` is going to the service now.
        #[qsignal]
        #[cxx_name = "quitSent"]
        fn quit_sent(self: Pin<&mut Self>);

        /// The save `submitPatch` numbered `ticket` was answered; `ok` false
        /// means refused, with the reason in `error`.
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
        /// `stop-being-default`, `rescan`, `quit` (GEN-05, BRW-06, KEY-50).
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

    impl cxx_qt::Threading for SettingsBackend {}
}

use core::pin::Pin;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use serde_json::Value;
use wye_api::Error;
use wye_api::expansion::ExpansionCatalogue;
use wye_api::shortcuts::Shortcuts;

use crate::error_text::{self, ErrorText};
use crate::service::{self, Change as ServiceChange};
use crate::settings::checked;
use crate::settings::expansion::Catalogue;
use crate::settings::fixture::Fixture;
use crate::settings::order::Order;
use crate::settings::patch;
use crate::settings::read_back::{Saved, rebased_unread, save_read_back};
use crate::settings::save::Change;
use crate::settings::snapshot::Snapshot;
use crate::settings::sync::{self, Action, Delta, Known};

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
    primary_name: QString,
    error: QString,
    error_kind: QString,
    connection_error: QString,
    connection_error_kind: QString,
    loaded: bool,
    offline: bool,
    writable: bool,
    held_keys_available: bool,
    pending: i32,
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
    pub(crate) snapshot: Snapshot,
    known: Known,
    /// The saves still to be answered, each with the number its sheet waits
    /// on (0 for none), and which read answers still count.
    order: Order<(Change, i32)>,
    /// The last number `submitPatch` handed out.
    ticket: i32,
    /// The saves and `UiState` writes that failed.
    pub(crate) failures: i32,
    /// Set while Ctrl+Q waits for the writes: `failures` when it was pressed.
    quit_after: Option<i32>,
    /// The `UpdateUiState` patches still to be answered (SET-08, BLK-09).
    pub(crate) ui_order: Order<String>,
    /// The `SetShortcut` calls still to be answered (KEY-50): Ctrl+Q waits
    /// for them like for a save.
    pub(crate) shortcut_writes: u32,
    /// What the service shipped for the expansion sheet (DLG-EXP).
    pub(crate) catalogue: Option<Catalogue>,
    /// Numbers the `GetShortcuts` reads, so an older answer never replaces the
    /// result of a newer one, a rebind's read included (ADV-05).
    pub(crate) shortcut_reads: Order<()>,
    /// Fixture data for the calls a fixture stands in for.
    pub(crate) fixture_shortcuts: Option<Shortcuts>,
    pub(crate) fixture_expansion: Option<ExpansionCatalogue>,
}

/// The `act` name for a quit the user confirmed after the wait for the writes
/// ran out (KEY-50): the service is asked at once, not after the writes still
/// out, which may never answer.
pub(crate) const QUIT_NOW: &str = "quit-now";

/// The properties whose changes the window reads: `Status` (the default
/// browser, the file's health) and the two revisions `poll` compares.
const WATCHED: &[&str] = &["Status", "ConfigRevision", "InventoryRevision"];

fn q(text: &str) -> QString {
    QString::from(text)
}

/// `value` as JSON text in a `QString`.
fn json<T: serde::Serialize>(value: &T) -> QString {
    q(&serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned()))
}

impl qobject::SettingsBackend {
    pub(crate) fn snapshot(&self) -> &Snapshot {
        &self.rust().snapshot
    }

    /// Publish `snapshot` to the properties.
    pub(crate) fn show(mut self: Pin<&mut Self>, snapshot: Snapshot) {
        let config = json(&snapshot.config);
        let revision = q(&snapshot.revision.to_string());
        let status = json(&snapshot.status);
        let targets = json(&snapshot.targets);
        let services = json(&snapshot.services);
        let primary = q(&snapshot.primary_name());
        let (writable, held_keys) = (snapshot.writable(), snapshot.held_keys_available());
        let clipboard_watch = snapshot.clipboard_watch_available();
        self.as_mut().rust_mut().get_mut().snapshot = snapshot;
        self.as_mut().set_config_json(config);
        self.as_mut().set_config_revision(revision);
        self.as_mut().set_status_json(status);
        self.as_mut().set_targets_json(targets);
        self.as_mut().set_services_json(services);
        self.as_mut().set_primary_name(primary);
        self.as_mut().set_writable(writable);
        self.as_mut().set_held_keys_available(held_keys);
        self.as_mut().set_clipboard_watch_available(clipboard_watch);
        let generation = self.generation().wrapping_add(1);
        self.set_generation(generation);
    }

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

    fn add_pending(mut self: Pin<&mut Self>, delta: i32) {
        let next = (*self.pending() + delta).max(0);
        self.as_mut().set_pending(next);
    }

    /// Read `known` and later from the service. `known` is kept, so that a
    /// read that overtakes this one fetches at least as much.
    fn reload(mut self: Pin<&mut Self>, known: Known) {
        if *self.offline() {
            return;
        }
        let rust = self.as_mut().rust_mut().get_mut();
        rust.known = known;
        let ticket = rust.order.read();
        service::request(
            self.qt_thread(),
            move |proxy| async move { sync::poll(&proxy, known).await },
            move |mut backend, result| backend.as_mut().answered(ticket, result),
        );
    }

    /// Take the `result` of the read with `ticket`, unless a newer read or a
    /// save has overtaken it (SET-06).
    fn answered(self: Pin<&mut Self>, ticket: u64, result: Result<Delta, Error>) {
        if self.rust().order.is_current(ticket) {
            self.received(result);
        }
    }

    /// Take the `result` of a read: a delta, or why the service cannot be
    /// read. A configuration read while a save is in flight is dropped, and
    /// so is the UI state while one of its writes is: either would undo the
    /// change already shown. An answer that was on its way when a fixture
    /// took over is dropped whole. A delta that changes nothing is not shown
    /// again, so a poll that found nothing new restarts no binding.
    fn received(mut self: Pin<&mut Self>, result: Result<Delta, Error>) {
        if *self.offline() {
            return;
        }
        match result {
            Ok(delta) => {
                let delta = if *self.pending() > 0 {
                    Delta {
                        config: None,
                        ..delta
                    }
                } else {
                    delta
                };
                let known = self.rust().known;
                match delta.apply(self.snapshot()) {
                    Ok(read) => {
                        let next = if self.rust().ui_order.is_idle() {
                            read
                        } else {
                            checked::keeping_ui_state(read, self.snapshot())
                        };
                        self.as_mut().rust_mut().get_mut().known = delta.known(known);
                        if next != *self.snapshot() {
                            self.as_mut().show(next);
                        }
                        self.as_mut().show_connection_error(None);
                        self.as_mut().set_loaded(true);
                    }
                    Err(error) => self
                        .as_mut()
                        .show_connection_error(Some(&error_text::describe(&error))),
                }
            }
            Err(error) => {
                tracing::debug!(%error, "cannot read the service");
                self.as_mut()
                    .show_connection_error(Some(&error_text::describe(&error)));
            }
        }
    }

    /// Show `patch` now and save it after the saves made before it (SET-06).
    /// The change is built on the configuration shown, which is the one QML
    /// built `patch` from, saves still waiting included. `ticket` is what
    /// `saveFinished` reports it as; 0 reports nothing.
    fn save_as(mut self: Pin<&mut Self>, patch: &Value, ticket: i32) {
        let before = self.snapshot().clone();
        let next = before.with_patch(patch, before.revision);
        self.as_mut().show(next);
        if !*self.offline() {
            self.enqueue(patch, before, ticket);
        }
    }

    /// [`Self::save_as`] for a change nobody waits for.
    pub(crate) fn save(self: Pin<&mut Self>, patch: &Value) {
        self.save_as(patch, 0);
    }

    /// A number for the next save somebody waits for; never 0.
    fn next_ticket(self: Pin<&mut Self>) -> i32 {
        let ticket = self.rust().ticket % i32::MAX + 1;
        self.rust_mut().get_mut().ticket = ticket;
        ticket
    }

    /// The patch `text` holds, or why it is none, shown in the message bar.
    fn parsed(self: Pin<&mut Self>, text: &QString) -> Option<Value> {
        patch::parse(&text.to_string())
            .map_err(|error| self.show_message("", &error.to_string()))
            .ok()
    }

    /// See the bridge declaration.
    pub fn apply_tracked(mut self: Pin<&mut Self>, patch_json: &QString) -> i32 {
        let Some(patch) = self.as_mut().parsed(patch_json) else {
            return -1;
        };
        let ticket = if *self.offline() {
            0
        } else {
            self.as_mut().next_ticket()
        };
        self.save_as(&patch, ticket);
        ticket
    }

    /// See the bridge declaration.
    pub fn submit_patch(mut self: Pin<&mut Self>, patch_json: &QString) -> i32 {
        let Some(patch) = self.as_mut().parsed(patch_json) else {
            return -1;
        };
        if *self.offline() {
            self.save(&patch);
            return 0;
        }
        let ticket = self.as_mut().next_ticket();
        let before = self.snapshot().clone();
        self.enqueue(&patch, before, ticket);
        ticket
    }

    /// Queue `patch`, built from `before`, behind the saves not yet answered.
    /// `ticket` is what `saveFinished` reports it as; 0 reports nothing.
    fn enqueue(mut self: Pin<&mut Self>, patch: &Value, before: Snapshot, ticket: i32) {
        self.as_mut().add_pending(1);
        let change = Change {
            patch: patch.clone(),
            base_revision: before.revision,
            base_config: before.config,
        };
        let due = self
            .as_mut()
            .rust_mut()
            .get_mut()
            .order
            .write((change, ticket));
        if let Some(due) = due {
            self.dispatch(due);
        }
    }

    /// Send `change`, the one save on its way, once the lists it replaces
    /// are seen to be unchanged ([`checked::checked_revision`]).
    /// [`Self::saved`] gets the answer and `ticket`.
    fn dispatch(self: Pin<&mut Self>, (change, ticket): (Change, i32)) {
        service::request(
            self.qt_thread(),
            move |proxy| async move {
                let base_revision = checked::checked_revision(&proxy, &change).await?;
                let change = Change {
                    base_revision,
                    ..change
                };
                save_read_back(&proxy, &change).await
            },
            move |mut backend, result| backend.as_mut().saved(ticket, result),
        );
    }

    /// The `result` of the save on its way: the configuration and revision the
    /// service holds, or why it refused. A saved one sends the next, on the new
    /// revision when no list it replaces changed ([`Change::rebased`]), or, after
    /// a write whose read was given up, when it replaces none
    /// ([`rebased_unread`]); while
    /// one waits, the window keeps showing it. A refused one takes the ones
    /// built on it along ([`checked::abandoned`]). After the last, reads what
    /// moved meanwhile, or everything after a refusal (SET-06). The sheets
    /// waiting on `ticket`, or on a dropped save, then hear the outcome
    /// (RUL-20).
    fn saved(mut self: Pin<&mut Self>, ticket: i32, result: Result<Saved, Error>) {
        self.as_mut().add_pending(-1);
        let ok = result.is_ok();
        let mut dropped = Vec::new();
        match result {
            Ok(Saved {
                config,
                revision,
                unread,
            }) => {
                let next = self.as_mut().rust_mut().get_mut().order.written();
                if let Some((change, next)) = next {
                    let change = match unread {
                        Some(written) => rebased_unread(change, written),
                        None => change.rebased(&config, revision),
                    };
                    self.as_mut().dispatch((change, next));
                } else {
                    let current = self.snapshot().clone();
                    let shown = current.with_config(&config, revision).unwrap_or(current);
                    self.as_mut().rust_mut().get_mut().known.config = revision;
                    self.as_mut().show(shown);
                }
            }
            Err(error) => {
                let rust = self.as_mut().rust_mut().get_mut();
                dropped = checked::abandoned(&mut rust.order);
                rust.known = Known::default();
                rust.failures = rust.failures.saturating_add(1);
                let count = i32::try_from(dropped.len()).unwrap_or(i32::MAX);
                self.as_mut().add_pending(-count);
                self.as_mut().fail(&error);
            }
        }
        if self.rust().order.is_idle() {
            self.as_mut().poll();
        }
        if ticket != 0 {
            self.as_mut().save_finished(ticket, ok);
        }
        for (_, ticket) in dropped {
            if ticket != 0 {
                self.as_mut().save_finished(ticket, false);
            }
        }
        self.settle_quit();
    }

    /// See the bridge declaration.
    pub fn writes_idle(&self) -> bool {
        self.rust().order.is_idle()
            && self.rust().ui_order.is_idle()
            && self.rust().shortcut_writes == 0
    }

    /// See the bridge declaration.
    pub fn failed_writes(&self) -> i32 {
        self.rust().failures
    }

    /// Ask the service to quit once the writes Ctrl+Q waited for are all
    /// answered (KEY-50, SET-06); not when one failed, so its reason stays on
    /// screen.
    pub(crate) fn settle_quit(mut self: Pin<&mut Self>) {
        let Some(before) = self.rust().quit_after else {
            return;
        };
        if !self.writes_idle() {
            return;
        }
        self.as_mut().rust_mut().get_mut().quit_after = None;
        if self.rust().failures == before {
            self.quit_service();
        }
    }

    /// Ask the service to quit, and say so (KEY-50). The user has confirmed:
    /// from now on no call of this host reaches the service by its name, since
    /// one that arrives after it left would start it again.
    fn quit_service(mut self: Pin<&mut Self>) {
        service::begin_shutdown();
        self.as_mut().quit_sent();
        service::request_final(
            self.qt_thread(),
            |proxy| async move { sync::run(&proxy, Action::Quit, Known::default()).await },
            |mut backend, result| {
                if let Err(error) = result {
                    backend.as_mut().fail(&error);
                }
            },
        );
    }

    /// Save the result of a pure builder, or show why it failed.
    pub(crate) fn save_built(mut self: Pin<&mut Self>, built: Result<Value, patch::PatchError>) {
        match built {
            Ok(patch) => self.save(&patch),
            Err(error) => self.as_mut().show_message("", &error.to_string()),
        }
    }

    /// See the bridge declaration.
    pub fn refresh(mut self: Pin<&mut Self>) {
        self.as_mut().watch_service();
        self.reload(Known::default());
    }

    /// Follow the properties the window shows, once (SET-06): no polling. A
    /// restarted service hands out new revisions, so what is known of the old
    /// one's is forgotten.
    fn watch_service(mut self: Pin<&mut Self>) {
        if *self.offline() || self.rust().watching {
            return;
        }
        self.as_mut().rust_mut().get_mut().watching = true;
        service::watch(self.qt_thread(), WATCHED, |mut backend, change| {
            if change == ServiceChange::Restarted {
                backend.as_mut().rust_mut().get_mut().known = Known::default();
            }
            if *backend.live() {
                backend.poll();
            }
        });
    }

    /// See the bridge declaration.
    pub fn poll(self: Pin<&mut Self>) {
        let known = self.rust().known;
        self.reload(known);
    }

    /// See the bridge declaration.
    pub fn clear_error(self: Pin<&mut Self>) {
        self.show_message("", "");
    }

    /// See the bridge declaration. An unknown `action` is a mistake in a
    /// page, not something the user can act on, so it is only logged. Quit
    /// waits for the writes on their way ([`Self::settle_quit`]), unless it is
    /// [`QUIT_NOW`].
    pub fn act(mut self: Pin<&mut Self>, action: &QString) {
        if action.to_string() == QUIT_NOW {
            if !*self.offline() {
                self.quit_service();
            }
            return;
        }
        let Some(action) = Action::parse(&action.to_string()) else {
            tracing::warn!(action = %action, "unknown settings action");
            return;
        };
        if *self.offline() {
            return;
        }
        if action != Action::Quit {
            self.run(action);
        } else if self.writes_idle() {
            self.quit_service();
        } else {
            let failures = self.rust().failures;
            self.as_mut().rust_mut().get_mut().quit_after = Some(failures);
        }
    }

    /// Do `action` on the machine, then read what it changed. What the action
    /// read is read again when something newer has overtaken it.
    fn run(mut self: Pin<&mut Self>, action: Action) {
        let known = self.rust().known;
        let ticket = self.as_mut().rust_mut().get_mut().order.read();
        service::request(
            self.qt_thread(),
            move |proxy| async move { sync::run(&proxy, action, known).await },
            move |mut backend, result| match result {
                Ok(Some(delta)) if backend.rust().order.is_current(ticket) => {
                    backend.as_mut().received(Ok(delta));
                }
                Ok(Some(_)) => backend.poll(),
                Ok(None) => {}
                Err(error) => {
                    backend.as_mut().fail(&error);
                    backend.poll();
                }
            },
        );
    }

    /// See the bridge declaration.
    pub fn open_link(self: Pin<&mut Self>, url: &QString) {
        if *self.offline() {
            return;
        }
        let url = url.to_string();
        service::request(
            self.qt_thread(),
            move |proxy| async move {
                proxy
                    .open_link(&url, std::collections::HashMap::new())
                    .await
            },
            |mut backend, result| {
                if let Err(error) = result {
                    backend.as_mut().fail(&error);
                }
            },
        );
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
        let next = fixture.apply(self.snapshot());
        self.as_mut().show(next);
        self.set_loaded(true);
        true
    }
}
