//! `AppChooserBackend`: the Rust side of the app chooser sheet
//! (17-dialogs.md, DLG-APP). The sheet (`qml/components/WyeAppChooser.qml`)
//! creates one; it reads `GetApps(true)`, filters it for the search
//! (DLG-APP-01) and lists the sections (DLG-APP-02) as JSON rows. The
//! choosing itself is QML's: `targetFor` turns a row into the target JSON
//! and `browseFinished` reports the file lookup (TGT-06, DLG-APP-04).
//!
//! Used from `qml/components/`.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(QString, rows)]
        #[qproperty(QString, error)]
        #[qproperty(QString, error_kind, cxx_name = "errorKind")]
        type AppChooserBackend = super::AppChooserBackendRust;

        /// Read the installed apps and the recent sources from the service.
        #[qinvokable]
        fn reload(self: Pin<&mut Self>);

        /// Use `appsJson` (a `GetApps` reply) instead of the service: the
        /// self-test's stand-in. False when it is not valid.
        #[qinvokable]
        #[cxx_name = "loadJson"]
        fn load_json(self: Pin<&mut Self>, apps_json: &QString) -> bool;

        /// List the rows for `search`; with `recent`, Recent Sources first
        /// (choosing source apps).
        #[qinvokable]
        fn filter(self: Pin<&mut Self>, search: &QString, recent: bool);

        /// The target the app `id` becomes when chosen (TGT-06), as JSON;
        /// empty for an unknown ID.
        #[qinvokable]
        #[cxx_name = "targetFor"]
        fn target_for(self: &Self, id: &QString) -> QString;

        /// The `TargetInfo` (JSON) the app `id` becomes when chosen, to name
        /// it before the service lists it (TGT-06); empty for an unknown ID.
        #[qinvokable]
        #[cxx_name = "chosenInfo"]
        fn chosen_info(self: &Self, id: &QString) -> QString;

        /// Look up the selected `path` off the GUI thread (DLG-APP-04).
        /// When `source` is set, use the executable name for RUL-16.
        #[qinvokable]
        #[cxx_name = "startBrowse"]
        fn start_browse(self: Pin<&mut Self>, path: &QString, source: bool);

        /// Drop any pending browse completion for this chooser.
        #[qinvokable]
        #[cxx_name = "cancelBrowse"]
        fn cancel_browse(self: Pin<&mut Self>);

        /// Deliver the latest browse result as `text`: JSON target info,
        /// JSON with a refusal reason, or empty when the path names nothing.
        #[qsignal]
        #[cxx_name = "browseFinished"]
        fn browse_finished(self: Pin<&mut Self>, text: QString);
    }

    impl cxx_qt::Threading for AppChooserBackend {}
}

use core::pin::Pin;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use serde_json::json;
use wye_api::apps::AppList;
use wye_api::targets::TargetInfo;
use wye_ui_model::settings::chooser::{self, Refusal};
use wye_ui_model::settings::snapshot;

use crate::error_text::{self, ErrorText};
use crate::json_text::{json_text, q};
use crate::service;
use crate::settings::icon::ICONS;

/// The properties' values and the list being searched.
#[derive(Default)]
pub struct AppChooserBackendRust {
    rows: QString,
    error: QString,
    error_kind: QString,
    list: AppList,
    search: String,
    recent: bool,
    browse_serial: u64,
}

impl AppChooserBackendRust {
    /// Invalidate outstanding browse requests and return the new serial.
    fn next_browse(&mut self) -> u64 {
        self.browse_serial = self.browse_serial.wrapping_add(1);
        self.browse_serial
    }

    /// Whether a completion with `serial` still belongs to the current browse.
    fn is_current_browse(&self, serial: u64) -> bool {
        self.browse_serial == serial
    }

    /// What a completion with `serial` publishes: `build`'s product while
    /// `serial` is the current browse, `None` once a newer browse or a
    /// cancel superseded it (DLG-APP-04).
    fn published<T>(&self, serial: u64, build: impl FnOnce() -> T) -> Option<T> {
        self.is_current_browse(serial).then(build)
    }
}

fn info_json(info: &TargetInfo) -> QString {
    serde_json::to_string(info).map_or_else(|_| QString::default(), |text| q(&text))
}

impl qobject::AppChooserBackend {
    /// Show `text` in the message bar; empty clears it.
    fn show_error(mut self: Pin<&mut Self>, text: &ErrorText) {
        self.as_mut().set_error_kind(q(text.kind));
        self.set_error(q(&text.detail));
    }

    /// Show the rows of the current search.
    fn publish(mut self: Pin<&mut Self>) {
        let rust = self.rust();
        let rows = chooser::rows(&rust.list, &rust.search, rust.recent, ICONS);
        self.as_mut().set_rows(q(&json_text(&rows)));
    }

    /// Search `list` from now on, with no error shown.
    fn use_list(mut self: Pin<&mut Self>, list: AppList) {
        self.as_mut().rust_mut().get_mut().list = list;
        self.as_mut().show_error(&ErrorText::default());
        self.publish();
    }

    /// See the bridge declaration.
    pub fn reload(self: Pin<&mut Self>) {
        service::request(
            self.qt_thread(),
            |proxy| async move { proxy.get_apps(true).await },
            |mut backend, result| match result.and_then(|text| snapshot::decode_apps(&text)) {
                Ok(list) => backend.as_mut().use_list(list),
                Err(error) => {
                    tracing::warn!(%error, "cannot list the installed apps");
                    backend.show_error(&error_text::describe(&error));
                }
            },
        );
    }

    /// See the bridge declaration.
    pub fn load_json(mut self: Pin<&mut Self>, apps_json: &QString) -> bool {
        match snapshot::decode_apps(&apps_json.to_string()) {
            Ok(list) => {
                self.as_mut().use_list(list);
                true
            }
            Err(error) => {
                tracing::warn!(%error, "cannot read the apps fixture");
                false
            }
        }
    }

    /// See the bridge declaration.
    pub fn filter(mut self: Pin<&mut Self>, search: &QString, recent: bool) {
        let rust = self.as_mut().rust_mut().get_mut();
        rust.search = search.to_string();
        rust.recent = recent;
        self.publish();
    }

    /// See the bridge declaration.
    pub fn target_for(&self, id: &QString) -> QString {
        let id = id.to_string();
        self.rust()
            .list
            .apps
            .iter()
            .find(|app| app.id == id)
            .map(chooser::target_for)
            .map_or_else(QString::default, |target| q(&target.to_string()))
    }

    /// See the bridge declaration.
    pub fn chosen_info(&self, id: &QString) -> QString {
        let id = id.to_string();
        self.rust()
            .list
            .apps
            .iter()
            .find(|app| app.id == id)
            .map(chooser::chosen_info)
            .map_or_else(QString::default, |info| info_json(&info))
    }

    /// Look up the selected `path` off the GUI thread and signal its result.
    /// Set `source` to match a source app by its executable name (RUL-16).
    pub fn start_browse(mut self: Pin<&mut Self>, path: &QString, source: bool) {
        let serial = self.as_mut().rust_mut().get_mut().next_browse();
        let runtime = match service::runtime() {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::warn!(%error, "cannot start the app browse lookup");
                self.show_error(&ErrorText::plain(error.to_string()));
                return;
            }
        };
        let thread = self.qt_thread();
        let path = path.to_string();
        let list = self.rust().list.clone();
        runtime.spawn_blocking(move || {
            let result = chooser::browse_info(&path, &list, source);
            if let Err(error) = thread.queue(move |backend| {
                let text = backend.rust().published(serial, || browse_text(result));
                if let Some(text) = text {
                    backend.browse_finished(text);
                }
            }) {
                tracing::debug!(%error, "dropped an app browse result");
            }
        });
    }

    /// Invalidate the current browse when its chooser closes or restarts it.
    pub fn cancel_browse(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().get_mut().next_browse();
    }
}

/// Serialize a browse `result` for the chooser's completion signal.
fn browse_text(result: Option<Result<TargetInfo, Refusal>>) -> QString {
    let refused = |reason: &str| q(&json!({ "refused": reason }).to_string());
    match result {
        None => QString::default(),
        Some(Ok(info)) => info_json(&info),
        Some(Err(Refusal::NotInstalled)) => refused("not-installed"),
        Some(Err(Refusal::NotExecutable)) => refused("not-executable"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dlg_app_04_superseded_browse_results_are_discarded() {
        let mut chooser = AppChooserBackendRust::default();
        let first = chooser.next_browse();
        let second = chooser.next_browse();
        assert_eq!(chooser.published(second, || "second"), Some("second"));
        assert_eq!(chooser.published(first, || "first"), None, "finished last");
        chooser.next_browse();
        assert_eq!(chooser.published(second, || "second"), None, "cancelled");
    }
}
