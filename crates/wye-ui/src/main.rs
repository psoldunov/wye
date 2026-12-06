//! `wye-ui`: Wye's Qt/Kirigami UI host (docs design B).
//!
//! One resident process per session owns `dev.soldunov.wye.Ui`, serves
//! `PickerHost1` and `Windows1` for the service, and shows the picker,
//! Settings and the other windows in QML. It holds no routing logic: every
//! decision is the service's, reached over D-Bus.
//!
//! - [`host`]: the D-Bus interfaces and single instance (SET-04).
//! - [`route`] and [`dispatch`]: from a D-Bus call to a surface's QML.
//! - [`service`]: the tokio runtime and calls to the service.
//! - [`surface`]: the surfaces and their QML root files.
//! - [`picker`]: the picker's input handling and view, without Qt.
//! - [`settings`]: the Settings window's patches, menus and sheets, without Qt.
//! - [`bridge`]: the cxx-qt `QObject`s, one file per surface, and the C++ shim.
//! - [`qt_app`]: the application object, QML engine and event loop.
//! - [`selftest`]: `--self-test`, offscreen loading of every surface.
//!
//! Requirement IDs such as `SET-04` refer to the specification in
//! `docs/spec/`.

mod about;
mod bridge;
mod cli;
mod dispatch;
mod error_text;
mod history;
mod host;
mod live_argument;
mod onboarding;
mod outcome;
mod picker;
#[cfg(test)]
mod plain_text;
mod qt_app;
mod route;
mod rules;
mod script_editor;
mod selftest;
mod service;
mod settings;
mod surface;
#[cfg(test)]
mod test_bus;
mod tray_menu;

use std::io::Write as _;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser as _;
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

use crate::cli::Cli;
use crate::host::Claim;
use crate::qt_app::Launch;
use crate::route::UiCommand;

/// Time allowed to settle writes and acknowledge failures after SIGTERM.
/// Matches `TERM_GRACE` in the GTK host.
const TERM_GRACE: Duration = Duration::from_secs(15);

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let result = match (&cli.self_test, cli.self_test_child) {
        (Some(surface), _) => selftest::run(surface, cli.snapshots.as_deref()),
        (None, Some(surface)) => qt_app::run(&Launch::SelfTest {
            surface,
            snapshots: cli.snapshots.clone(),
        }),
        (None, None) => resident(&cli),
    };
    result.unwrap_or_else(|error| report_failure(&error))
}

/// Writes why wye-ui cannot run to stderr, whatever `RUST_LOG` filters out;
/// a closed stderr leaves nobody to tell.
/// Returns the failing exit code for `error`.
fn report_failure(error: &anyhow::Error) -> ExitCode {
    let _ = writeln!(std::io::stderr(), "wye-ui: {error:#}");
    ExitCode::FAILURE
}

/// Listens on the current runtime for `SIGTERM`, then queues a quit on
/// `dispatcher` (SET-06). The returned future resolves after [`TERM_GRACE`]
/// so the host can exit even if nobody acknowledges the write alert.
///
/// # Errors
///
/// When the signal cannot be listened for.
fn on_terminate(
    dispatcher: &dispatch::Dispatcher,
) -> std::io::Result<impl std::future::Future<Output = ()> + Send + '_> {
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        terminate.recv().await;
        if let Err(error) = dispatcher.send(route::Delivery::Quit) {
            tracing::warn!(%error, "cannot queue the quit SIGTERM asked for");
        }
        tokio::time::sleep(TERM_GRACE).await;
    })
}

/// Starts a SIGTERM watchdog on the service runtime for `dispatcher`.
///
/// # Errors
///
/// When the service runtime or SIGTERM listener cannot be started.
fn quit_on_terminate(dispatcher: &'static dispatch::Dispatcher) -> anyhow::Result<()> {
    let runtime = service::runtime()?;
    let _inside = runtime.enter();
    let deadline = on_terminate(dispatcher)?;
    runtime.spawn(async move {
        deadline.await;
        tracing::warn!("still running after SIGTERM, exiting");
        #[allow(
            clippy::exit,
            reason = "the Qt event loop sits behind an alert nobody answers; ending the process is the point"
        )]
        std::process::exit(0);
    });
    Ok(())
}

/// Take the bus name and run until quit, or hand the window to the running
/// instance and exit 0 (SET-04).
fn resident(cli: &Cli) -> anyhow::Result<ExitCode> {
    let dispatcher = dispatch::global();
    let forward = cli.window.map(|window| (window, cli.argument.as_str()));
    let claim = service::runtime()?.block_on(host::claim(
        zbus::connection::Builder::session()?,
        dispatcher,
        forward,
    ))?;
    let connection = match claim {
        Claim::Owner(connection) => connection,
        Claim::Forwarded => return Ok(ExitCode::SUCCESS),
    };
    service::set_connection(connection);
    if let Err(error) = quit_on_terminate(dispatcher) {
        tracing::warn!(%error, "cannot listen for SIGTERM");
    }
    if let Some(window) = cli.window {
        let command = UiCommand::ShowWindow {
            window,
            argument: host::live_argument(&cli.argument),
        };
        dispatcher.send(command.into_delivery())?;
    }
    qt_app::run(&Launch::Resident)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct QuitRecorder(std::sync::mpsc::Sender<tokio::time::Instant>);

    impl dispatch::Sink for QuitRecorder {
        /// Verifies the quit `delivery` before the grace period expires.
        fn deliver(&self, delivery: route::Delivery) -> Result<(), dispatch::SinkClosed> {
            assert_eq!(delivery, route::Delivery::Quit);
            self.0.send(tokio::time::Instant::now()).expect("receiver");
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn set_06_sigterm_queues_quit_before_the_watchdog_expires() {
        let dispatcher = dispatch::Dispatcher::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        dispatcher
            .attach(Box::new(QuitRecorder(sender)))
            .expect("attached");
        let deadline = on_terminate(&dispatcher).expect("listening");
        let status = std::process::Command::new("kill")
            .args(["-TERM", &std::process::id().to_string()])
            .status()
            .expect("kill");
        assert!(status.success(), "{status}");
        let started = tokio::time::Instant::now();
        deadline.await;
        assert!(receiver.try_recv().expect("quit queued") < tokio::time::Instant::now());
        assert!(started.elapsed() >= TERM_GRACE);
    }
}
