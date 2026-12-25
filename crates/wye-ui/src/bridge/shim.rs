//! The C++ shim in `cpp/wye_shim.{h,cpp}` (design B): the application
//! object, xdg-activation tokens and the self-test's window snapshots. The
//! picker declares the shim's blur itself (`super::picker`).
//!
//! Only [`super::window_effects`], [`super::app`], `crate::about::link` and
//! `crate::qt_app` call it.

#[cxx_qt::bridge]
pub mod ffi {
    unsafe extern "C++" {
        include!("wye-ui/cpp/wye_shim.h");
        include!("cxx-qt-lib/qstring.h");
        include!(<QtCore/QObject>);
        include!(<QtGui/QWindow>);
        include!(<QtWidgets/QApplication>);

        type QString = cxx_qt_lib::QString;
        type QObject = cxx_qt::QObject;
        /// A top-level window; QML's `Window` is one.
        type QWindow;
        /// The application object; created once, before any QML.
        type QApplication;

        /// Create the application with the process arguments.
        #[namespace = "wye"]
        #[cxx_name = "applicationNew"]
        fn application_new(
            args: &[String],
            desktop_file_name: &QString,
            display_name: &QString,
        ) -> UniquePtr<QApplication>;

        /// Run the event loop until `exit`.
        #[namespace = "wye"]
        #[cxx_name = "applicationExec"]
        fn application_exec() -> i32;

        /// Request an activation token; `receiver` gets the signal
        /// `activationTokenReady(int, QString)` with `serial`. False when not
        /// on Wayland.
        #[namespace = "wye"]
        #[cxx_name = "requestActivationToken"]
        fn request_activation_token(
            window: Pin<&mut QWindow>,
            app_id: &QString,
            serial: i32,
            receiver: Pin<&mut QObject>,
        ) -> bool;

        /// Request an activation token for a link clicked in the focused
        /// window; `answer` gets it, or is dropped when not on Wayland.
        #[namespace = "wye"]
        #[cxx_name = "requestLinkToken"]
        fn request_link_token(answer: Box<LinkToken>);

        /// Save every visible Quick window as `<prefix>.png` (the first) or
        /// `<prefix>-w<M>.png`; the files written.
        #[namespace = "wye"]
        #[cxx_name = "saveWindowSnapshots"]
        fn save_window_snapshots(prefix: &QString) -> Vec<String>;
    }

    extern "Rust" {
        #[namespace = "wye"]
        type LinkToken;

        /// Hand over the token, empty when the compositor refused one.
        #[namespace = "wye"]
        fn answer(self: &LinkToken, token: &QString);
    }
}

use crate::about::link::LinkToken;
