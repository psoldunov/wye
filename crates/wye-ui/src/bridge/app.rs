//! `App`: the one object `qml/Main.qml` creates. It receives what the D-Bus
//! interfaces ask for (`crate::host`) as `routed` signals on the Qt thread,
//! and tells QML where each surface's root file is.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        type App = super::AppRust;

        /// Start receiving routes; anything asked for before is delivered
        /// now, in order. False when another `App` is already attached.
        #[qinvokable]
        fn attach(self: Pin<&mut Self>) -> bool;

        /// The `qrc:` URL of a surface's root file, empty for an unknown
        /// surface name.
        #[qinvokable]
        #[cxx_name = "surfaceUrl"]
        fn surface_url(self: &Self, surface: &QString) -> QString;

        /// `--self-test --snapshots`: save every visible window as
        /// `<prefix>.png` (then `<prefix>-w2.png` …), print each file's path
        /// on stdout and return how many were saved, or -1 when a window
        /// could not be grabbed or written.
        #[qinvokable]
        #[cxx_name = "saveSnapshots"]
        fn save_snapshots(self: &Self, prefix: &QString) -> i32;

        /// The surface took the delivery `routed` is carrying. QML calls it
        /// from that signal's handler; without it the caller is told the
        /// window could not be shown.
        #[qinvokable]
        fn acknowledge(self: Pin<&mut Self>);

        /// Whether the delivery `routed` is carrying has run out meanwhile:
        /// its caller gave up or the service's deadline passed (PICK-23,
        /// ADV-12). QML asks after a slow step, such as loading a surface's
        /// file for the first time, and shows nothing when it did. Always
        /// false outside that signal's handler.
        #[qinvokable]
        #[cxx_name = "deliveryExpired"]
        fn delivery_expired(self: &Self) -> bool;

        /// Ask the service to quit, once every window's writes are answered
        /// (KEY-50). No other call of this host reaches it afterwards.
        #[qinvokable]
        #[cxx_name = "quitService"]
        fn quit_service(self: Pin<&mut Self>);

        /// The service answered `quitService`, or could not.
        #[qsignal]
        #[cxx_name = "serviceQuit"]
        fn service_quit(self: Pin<&mut Self>);

        /// Deliver `action` to `surface`. `key` is the picker request id or
        /// the window name; `argument` is JSON or the window argument (see
        /// `wye_ui_model::route`).
        #[qsignal]
        fn routed(
            self: Pin<&mut Self>,
            surface: QString,
            action: QString,
            key: QString,
            argument: QString,
        );

        /// `Windows1.Quit` was called.
        #[qsignal]
        #[cxx_name = "quitRequested"]
        fn quit_requested(self: Pin<&mut Self>);
    }

    impl cxx_qt::Threading for App {}
}

use core::pin::Pin;
use std::io::Write as _;

use cxx_qt::{CxxQtThread, CxxQtType as _, Threading as _};
use cxx_qt_lib::QString;
use wye_ui_model::route::{Delivery, Route};

use crate::bridge::shim::ffi;
use crate::dispatch::{self, Sink, SinkClosed};
use crate::outcome;
use crate::service;
use crate::surface::Surface;

/// Routes arrive through [`AppSink`].
#[derive(Default)]
pub struct AppRust {
    /// Whether QML took the delivery being emitted.
    acknowledged: bool,
    /// The route being emitted, while `routed` runs.
    emitting: Option<Route<Surface>>,
}

impl qobject::App {
    /// See the bridge declaration.
    pub fn attach(self: Pin<&mut Self>) -> bool {
        let sink = AppSink(self.qt_thread());
        match dispatch::global().attach(Box::new(sink)) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!("cannot attach the UI: {error}");
                false
            }
        }
    }

    /// See the bridge declaration.
    pub fn acknowledge(self: Pin<&mut Self>) {
        self.rust_mut().get_mut().acknowledged = true;
    }

    /// See the bridge declaration.
    pub fn quit_service(self: Pin<&mut Self>) {
        service::quit_service(self.qt_thread(), qobject::App::service_quit);
    }

    /// See the bridge declaration.
    pub fn delivery_expired(&self) -> bool {
        self.rust()
            .emitting
            .as_ref()
            .is_some_and(|route| outcome::global().expired(route))
    }

    /// See the bridge declaration.
    #[allow(
        clippy::unused_self,
        reason = "a Q_INVOKABLE is a method; the table it reads is static"
    )]
    pub fn surface_url(&self, surface: &QString) -> QString {
        Surface::from_name(&surface.to_string())
            .map(|surface| QString::from(surface.url().as_str()))
            .unwrap_or_default()
    }

    /// See the bridge declaration.
    #[allow(
        clippy::unused_self,
        reason = "a Q_INVOKABLE is a method; the windows are the application's"
    )]
    pub fn save_snapshots(&self, prefix: &QString) -> i32 {
        let saved = ffi::save_window_snapshots(prefix);
        let mut out = std::io::stdout().lock();
        for path in saved.iter().filter(|path| !path.is_empty()) {
            if let Err(error) = writeln!(out, "{path}") {
                tracing::warn!("cannot print a snapshot path: {error}");
            }
        }
        if saved.iter().any(String::is_empty) {
            return -1;
        }
        i32::try_from(saved.len()).unwrap_or(i32::MAX)
    }
}

/// Queues each delivery onto the Qt thread as a signal of the `App`.
struct AppSink(CxxQtThread<qobject::App>);

impl Sink for AppSink {
    fn deliver(&self, delivery: Delivery<Surface>) -> Result<(), SinkClosed> {
        self.0
            .queue(move |app| emit(app, delivery))
            .map_err(|_| SinkClosed)
    }
}

/// Emits `delivery` as a signal of `app` and, for a route, reports whether
/// QML's handler acknowledged it before the signal returned. A route whose
/// caller stopped waiting is dropped instead.
fn emit(mut app: Pin<&mut qobject::App>, delivery: Delivery<Surface>) {
    match delivery {
        Delivery::Route(route) => {
            if outcome::global().expired(&route) {
                tracing::warn!(
                    surface = route.surface.name(),
                    "a request arrived too late; dropped"
                );
                outcome::global().report(&route, false);
                return;
            }
            app.as_mut().rust_mut().get_mut().acknowledged = false;
            app.as_mut().rust_mut().get_mut().emitting = Some(route.clone());
            app.as_mut().routed(
                QString::from(route.surface.name()),
                QString::from(route.action.as_str()),
                QString::from(route.key.as_str()),
                QString::from(route.argument.as_str()),
            );
            app.as_mut().rust_mut().get_mut().emitting = None;
            outcome::global().report(&route, app.rust().acknowledged);
        }
        Delivery::Quit => app.quit_requested(),
    }
}
