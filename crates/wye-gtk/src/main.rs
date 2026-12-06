//! `wye-gtk`: Wye's GTK 4 / libadwaita window host for GNOME sessions.
//!
//! One resident process per session owns `dev.soldunov.wye.Gtk`, serves
//! `dev.soldunov.wye.Windows1` and `dev.soldunov.wye.PickerHost1` for the
//! service, and shows Settings, the other windows, the picker and the
//! tray-menu popup with libadwaita. It holds no routing logic: every
//! decision is the service's, reached over D-Bus. The KDE counterpart is
//! `wye-ui` (crates/wye-ui); in GNOME Shell the picker and the tray are the
//! Shell extension's (frontends/gnome-shell), and this host's picker serves
//! window managers and wlroots compositors (ADV-12).
//!
//! - [`host`]: the D-Bus interfaces and single instance (SET-04).
//! - [`route`] (wye-ui's, shared from source) and [`delivery`]: from a D-Bus
//!   call to a surface, and the answer back.
//! - [`service`]: the tokio runtime and calls to the service, delivered on
//!   the GTK main context.
//! - [`app`]: the application, resources and the surface registry.
//! - [`settings`], [`about`], [`history`], [`onboarding`],
//!   [`script_editor`]: the windows.
//! - [`picker`], [`tray_menu`]: the picker and the tray-menu popup, in an
//!   [`overlay`] (a layer-shell surface where the compositor has one).
//! - [`widgets`]: the shared building blocks (BLK-01 to BLK-18).
//! - [`selftest`]: `--self-test` and `--snapshots`.
//!
//! Requirement IDs such as `SET-04` refer to the specification in
//! `docs/spec/`.

mod about;
mod app;
mod cli;
mod delivery;
mod error_text;
mod history;
mod host;
mod links;
// Compiled from wye-ui's Qt-free model (one source for both frontends); crates/wye-ui owns it.
#[path = "../../wye-ui/src/live_argument.rs"]
mod live_argument;
mod onboarding;
mod overlay;
mod picker;
// Compiled from wye-ui's Qt-free model (one source for both frontends); crates/wye-ui owns it.
// The routing table is the same on both hosts; its docs name Qt's side.
#[path = "../../wye-ui/src/route.rs"]
mod route;
mod rules;
mod script_editor;
mod selftest;
mod service;
mod settings;
mod surface;
// Compiled from wye-ui's Qt-free model (one source for both frontends); crates/wye-ui owns it.
#[cfg(test)]
#[path = "../../wye-ui/src/test_bus.rs"]
mod test_bus;
mod tray_menu;
mod widgets;

use std::process::ExitCode;

use anyhow::Context as _;
use clap::Parser as _;
use tracing_subscriber::EnvFilter;

use crate::cli::Cli;
use crate::host::Claim;
use crate::live_argument::live_argument;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let options = selftest::Options {
        snapshots: cli.snapshots.clone(),
        scheme: cli.scheme,
        scale: cli.scale,
    };
    let result = match (&cli.self_test, cli.self_test_child) {
        (Some(surface), _) => selftest::run(*surface, &options),
        (None, Some(surface)) => selftest::child::run(surface, options.snapshots, options.scheme),
        (None, None) => resident(&cli),
    };
    result.unwrap_or_else(|error| {
        eprintln!("wye-gtk: {error:#}");
        ExitCode::FAILURE
    })
}

/// Take the bus name and run until quit, or hand the window `cli` names to
/// the running instance and exit 0 (SET-04). The D-Bus runtime lives as long
/// as the application and stops with it.
///
/// The display is opened before the name is taken: a host that cannot draw
/// never owns it, so `ShowPicker` fails and the service opens the link through
/// its stand-in (PIPE-13) instead of the call waiting in a process about to
/// exit. Without a display a named window is still handed to a host that has
/// one.
///
/// # Errors
///
/// When there is no session bus, there is no display and no other host takes
/// the window, the window cannot be handed over, or the application cannot
/// start.
fn resident(cli: &Cli) -> anyhow::Result<ExitCode> {
    let forward = cli.window.map(|window| (window, cli.argument.as_str()));
    if let Err(no_display) = app::open_display() {
        let Some((window, argument)) = forward else {
            return Err(no_display);
        };
        let session = zbus::connection::Builder::session()?;
        service::new_runtime()?
            .block_on(host::forward(session, window, argument))
            .with_context(|| format!("{no_display:#}, and no other wye-gtk took the window"))?;
        return Ok(ExitCode::SUCCESS);
    }
    let runtime = service::new_runtime()?;
    let session = zbus::connection::Builder::session()?;
    let (outbox, inbox) = delivery::channel();
    let claim = runtime.block_on(host::claim(session, &outbox, forward))?;
    let Claim::Owner(connection) = claim else {
        return Ok(ExitCode::SUCCESS);
    };
    quit_on_terminate(&runtime, outbox);
    let launch = app::Launch::Resident {
        window: cli
            .window
            .map(|window| (window, live_argument(&cli.argument))),
        inbox,
    };
    let status = service::with_bus(runtime.handle().clone(), connection, || app::run(launch));
    runtime.shutdown_background();
    status
}

/// Turn `SIGTERM` into a stop queued on `outbox`, listened for on `runtime`
/// ([`host::on_terminate`]). A host still running [`host::TERM_GRACE`] later,
/// behind a question nobody answers, quits without the answer.
fn quit_on_terminate(runtime: &tokio::runtime::Runtime, outbox: delivery::Outbox) {
    let _inside = runtime.enter();
    match host::on_terminate(outbox) {
        Ok(asked) => {
            runtime.spawn(async move {
                if let Err(error) = asked.await {
                    tracing::warn!(%error, "cannot quit on SIGTERM");
                }
                tokio::time::sleep(host::TERM_GRACE).await;
                tracing::warn!("still running after SIGTERM; quitting without an answer");
                gtk::glib::idle_add_once(app::quit_now);
            });
        }
        Err(error) => tracing::warn!(%error, "cannot listen for SIGTERM"),
    }
}
