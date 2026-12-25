//! `wye debug probe`: the service's session probes ([`session::probes`]) run
//! once in-process, as for a link (KEY-06, PICK-02, source-app step 4).
//!
//! No service is needed: this process serves its own `KWin1` object on its
//! own connection, and the `KWin` script answers to that connection's
//! unique name.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use wye_api::context::Modifier;
use wye_api::names::OBJECT_PATH;
use wye_api::picker::Placement;

use super::modifiers::{HeldKeys, load_held_keys};
use super::session::{self, PROBE_DEADLINE};
use super::{FocusedApp, Platform};
use crate::bus::KWin1;
use crate::context::ServiceContext;

/// One probe's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probed<T> {
    /// What answered; `None` when this session has no way to ask.
    pub mechanism: Option<&'static str>,
    /// The answer; `None` when unknown.
    pub value: Option<T>,
    /// How long it took.
    pub elapsed: Duration,
}

/// Everything the service would see for a link arriving now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionProbe {
    /// `advanced.held-keys`.
    pub held_keys: HeldKeys,
    /// Held modifiers.
    pub modifiers: Probed<Vec<Modifier>>,
    /// Pointer and the output under it.
    pub pointer: Probed<Placement>,
    /// The focused window's app.
    pub focus: Probed<FocusedApp>,
    /// On GNOME, why the Shell extension's helper did not answer this
    /// process; `None` when it did, and elsewhere.
    pub shell_helper: Option<String>,
}

/// Run every probe once on the session bus, in the order a link needs them:
/// modifiers first (the user may release the key), then the pointer, then
/// the focused app. `config` is the configuration file whose
/// `advanced.held-keys` the modifier probe obeys; returns what each probe saw.
///
/// The `KWin1` object is served through the connection builder, before the
/// probes' self-checks make `KWin` call it (R2-SERVICE-O01).
///
/// # Errors
///
/// When the session bus is unreachable or the `KWin1` object cannot be
/// served.
pub async fn run(config: Option<&Path>) -> anyhow::Result<SessionProbe> {
    let ctx = ServiceContext::new(Platform::unavailable());
    let connection = zbus::connection::Builder::session()
        .context("cannot connect to the session bus")?
        .serve_at(OBJECT_PATH, KWin1::new(ctx.clone()))
        .context("cannot serve the KWin callback")?
        .build()
        .await
        .context("cannot connect to the session bus")?;
    let reports = ctx.platform().kwin_reports.clone();
    let probes = Box::pin(session::probes(&connection, &reports, |_| {})).await;
    let shell_helper = match probes.shell_helper() {
        Some(helper) => helper
            .check(PROBE_DEADLINE)
            .await
            .err()
            .map(|error| error.to_string()),
        None => None,
    };
    let platform = probes.apply(&ctx.platform());
    let held_keys = match config {
        Some(config) => load_held_keys(config).await,
        None => HeldKeys::default(),
    };

    let started = Instant::now();
    let (mechanism, value) = match held_keys {
        HeldKeys::Auto => {
            let value = platform.modifiers.held().await;
            (platform.modifiers.mechanism(), value)
        }
        HeldKeys::Off => (None, None),
    };
    let modifiers = Probed {
        mechanism,
        value,
        elapsed: started.elapsed(),
    };
    let started = Instant::now();
    let pointer = Probed {
        value: platform.pointer.pointer().await,
        mechanism: platform.pointer.mechanism(),
        elapsed: started.elapsed(),
    };
    let started = Instant::now();
    let focus = Probed {
        value: platform.focus.focused().await,
        mechanism: platform.focus.mechanism(),
        elapsed: started.elapsed(),
    };
    Ok(SessionProbe {
        held_keys,
        modifiers,
        pointer,
        focus,
        shell_helper,
    })
}
