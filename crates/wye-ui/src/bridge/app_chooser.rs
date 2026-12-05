//! `AppChooserBackend`: the Rust side of the app chooser sheet
//! (17-dialogs.md, DLG-APP). The sheet (`qml/components/WyeAppChooser.qml`)
//! creates one; it reads `GetApps(true)`, filters it for the search
//! (DLG-APP-01) and lists the sections (DLG-APP-02) as JSON rows. The
//! choosing itself is QML's: `targetFor` and `browseTarget` turn a row or a
//! file into the target JSON (TGT-06, DLG-APP-04).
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
        #[qproperty(bool, loaded)]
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

        /// The target for a file picked with "Browse…" (DLG-APP-04), as
        /// JSON; empty for a path that names nothing.
        #[qinvokable]
        #[cxx_name = "browseTarget"]
        fn browse_target(self: &Self, path: &QString) -> QString;

        /// The `TargetInfo` (JSON) the app `id` becomes when chosen, to name
        /// it before the service lists it (TGT-06); empty for an unknown ID.
        #[qinvokable]
        #[cxx_name = "chosenInfo"]
        fn chosen_info(self: &Self, id: &QString) -> QString;

        /// The same for a file picked with "Browse…" (DLG-APP-04); empty for
        /// a path that names nothing, and for a `.desktop` file a target
        /// cannot name.
        #[qinvokable]
        #[cxx_name = "browseInfo"]
        fn browse_info(self: &Self, path: &QString) -> QString;
    }

    impl cxx_qt::Threading for AppChooserBackend {}
}

use core::pin::Pin;
use std::ffi::OsStr;
use std::path::Path;

use cxx_qt::{CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use wye_api::apps::AppList;
use wye_api::targets::TargetInfo;
use wye_core::DesktopId;
use wye_desktop::{XdgDirs, find_entry};

use crate::service;
use crate::settings::{chooser, snapshot};

/// The properties' values and the list being searched.
#[derive(Default)]
pub struct AppChooserBackendRust {
    rows: QString,
    error: QString,
    loaded: bool,
    list: AppList,
    search: String,
    recent: bool,
}

fn q(text: &str) -> QString {
    QString::from(text)
}

fn info_json(info: &TargetInfo) -> QString {
    serde_json::to_string(info).map_or_else(|_| QString::default(), |text| q(&text))
}

/// Whether the target made of the file at `path`, picked with "Browse…",
/// means that very file (DLG-APP-04). An executable is kept by its path, so
/// it does. A `.desktop` file is kept by its file name alone, as a desktop ID
/// the applications directories of `xdg` resolve: only the file that ID
/// resolves to, or a link to it, counts. Any other file of that name would
/// select the installed app in its place.
fn names_itself(path: &str, xdg: &XdgDirs) -> bool {
    let path = Path::new(path.trim());
    let Some(name) = path.file_name().map(OsStr::to_string_lossy) else {
        return false;
    };
    if !name.ends_with(DesktopId::SUFFIX) {
        return true;
    }
    DesktopId::new(name.as_ref())
        .ok()
        .and_then(|id| find_entry(xdg, &id))
        .is_some_and(|entry| {
            matches!(
                (path.canonicalize(), entry.path.canonicalize()),
                (Ok(picked), Ok(installed)) if picked == installed
            )
        })
}

impl qobject::AppChooserBackend {
    /// Show the rows of the current search.
    fn publish(mut self: Pin<&mut Self>) {
        let rust = self.rust();
        let rows = chooser::rows(&rust.list, &rust.search, rust.recent);
        let text = serde_json::to_string(&rows).unwrap_or_else(|_| "[]".to_owned());
        self.as_mut().set_rows(q(&text));
    }

    fn use_list(mut self: Pin<&mut Self>, list: AppList) {
        self.as_mut().rust_mut().get_mut().list = list;
        self.as_mut().set_error(QString::default());
        self.as_mut().set_loaded(true);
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
                    backend.as_mut().set_error(q(&error.to_string()));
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

    /// See the bridge declaration.
    pub fn browse_info(&self, path: &QString) -> QString {
        let path = path.to_string();
        if !XdgDirs::from_env().is_ok_and(|xdg| names_itself(&path, &xdg)) {
            return QString::default();
        }
        chooser::browse_info(&path, &self.rust().list)
            .map_or_else(QString::default, |info| info_json(&info))
    }

    /// See the bridge declaration.
    #[allow(
        clippy::unused_self,
        reason = "a QML invokable belongs to the object although the answer does not depend on its state"
    )]
    pub fn browse_target(&self, path: &QString) -> QString {
        chooser::browse_target(&path.to_string())
            .map_or_else(QString::default, |target| q(&target.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    /// A desktop entry that loads.
    const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Foo\nExec=foo\n";

    #[test]
    fn dlg_app_04_browse_takes_a_desktop_file_only_when_its_id_resolves_to_it() {
        let root = tempfile::tempdir().expect("tempdir");
        let root = root.path();
        let installed = root.join("data/applications/foo.desktop");
        let namesake = root.join("Downloads/foo.desktop");
        let link = root.join("Desktop/foo.desktop");
        for path in [&installed, &namesake, &link] {
            fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        }
        fs::write(&installed, ENTRY).expect("installed");
        fs::write(&namesake, ENTRY).expect("namesake");
        symlink(&installed, &link).expect("link");
        let xdg = XdgDirs::from_lookup(|name| match name {
            "HOME" => Some(root.into()),
            "XDG_DATA_HOME" => Some(root.join("data").into()),
            "XDG_DATA_DIRS" => Some(root.join("system").into()),
            _ => None,
        })
        .expect("directories");
        let picked = |path: &Path| names_itself(&path.to_string_lossy(), &xdg);
        assert!(picked(&installed));
        assert!(picked(&link), "a link to the installed file");
        assert!(!picked(&namesake), "another file with an installed name");
        assert!(
            !picked(&root.join("Downloads/bar.desktop")),
            "not installed"
        );
        assert!(picked(Path::new("/opt/tool/bin/tool")), "kept by its path");
    }
}
