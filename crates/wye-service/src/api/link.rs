//! Routing links: `OpenLink` and `org.freedesktop.Application.Open` (IN-01,
//! IN-05, IN-07, PIPE-01, PIPE-02, PIPE-12, PIPE-15, LAUNCH-03, LAUNCH-06,
//! LAUNCH-07, PKS-05, PKS-07).
//!
//! `Open` starts source-app detection at the caller's PID; `OpenLink` takes
//! the context keys in [`wye_api::context`]. The pipeline runs on a blocking
//! thread because reading the apps (and later expansion and scripts) block.
//! A link that needs the picker goes to [`to_picker`], the one place the
//! picker broker plugs in.

mod environment;
pub(crate) mod hooks;
mod incoming;
mod launch;
mod route;
mod source;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::task::JoinHandle;
use wye_api::Error;
use wye_core::config::HeldKeys;
use wye_core::{LinkRequest, Modifiers, SourceApp, Target};
use wye_desktop::{WYE_DESKTOP_ID, source_app};

pub use environment::Environment;
pub(crate) use environment::Snapshot;
pub(crate) use incoming::{Activation, Incoming};
pub(crate) use route::{PickerNeeded, Plan, plan_for, plan_start, plan_with};

use self::route::Routed;
use super::picker::PendingLink;
use super::{Caller, Dict, Result};
use crate::context::{ServiceContext, blocking};
use crate::platform::{Platform, session};

/// How many launch-failure notifications keep their buttons working
/// (LAUNCH-07). The server does not say when one closes, so the oldest is
/// forgotten instead.
const MAX_FAILED: usize = 8;

/// How long a link or a tray click waits for the session probes of a service
/// that is still starting.
const PROBES_PATIENCE: std::time::Duration = std::time::Duration::from_millis(300);

/// How long a link waits for them when the lock state decides where it goes:
/// past the deadline every probe has (PIPE-12).
const LOCK_PATIENCE: std::time::Duration = session::PROBE_DEADLINE.saturating_add(PROBES_PATIENCE);

/// How long the link held for the unlock (PKS-07) waits for the GNOME Shell
/// picker, which the Shell switches off while the screen is locked.
const SHELL_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// What this topic keeps between calls.
#[derive(Debug, Default)]
pub struct State {
    /// How many links have arrived: the next one's place in line (PICK-27).
    arrivals: AtomicU64,
    /// The link waiting for the screen to unlock (PKS-07); a newer one
    /// replaces it.
    held: Mutex<Option<PendingLink>>,
    /// What each launch-failure notification's buttons open (LAUNCH-07),
    /// oldest first, at most [`MAX_FAILED`].
    failed: Mutex<VecDeque<(u32, FailedLaunch)>>,
}

/// A failed launch whose notification offers other targets.
#[derive(Debug, Clone)]
pub(crate) struct FailedLaunch {
    pub web_url: String,
    pub alternatives: Vec<Target>,
    pub activation: Activation,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    pub(crate) fn new(_platform: &Platform) -> Self {
        Self::default()
    }

    pub(crate) fn remember_failure(&self, notification: u32, failure: FailedLaunch) {
        let mut failed = lock(&self.failed);
        failed.retain(|(id, _)| *id != notification);
        if failed.len() == MAX_FAILED {
            failed.pop_front();
        }
        failed.push_back((notification, failure));
    }

    /// Forget the failure behind `notification` and return it with the
    /// alternative at `index` (LAUNCH-07). A notification or index Wye did
    /// not offer takes nothing, so the real buttons keep working.
    fn take_alternative(&self, notification: u32, index: usize) -> Option<(FailedLaunch, Target)> {
        let mut failed = lock(&self.failed);
        let (at, target) = failed.iter().enumerate().find_map(|(at, (id, failure))| {
            (*id == notification)
                .then(|| failure.alternatives.get(index).cloned())
                .flatten()
                .map(|target| (at, target))
        })?;
        failed.remove(at).map(|(_, failure)| (failure, target))
    }

    /// The place in line of a link that just arrived (PICK-27).
    fn arrive(&self) -> u64 {
        self.arrivals.fetch_add(1, Ordering::Relaxed)
    }

    /// PKS-07: keep `link` for the unlock in place of an older one; a link
    /// that arrived before the held one is dropped (PICK-27).
    fn hold(&self, link: PendingLink) {
        let mut held = lock(&self.held);
        if link.arrived_before(held.as_ref()) {
            tracing::info!("a newer link already waits for the unlock; dropping this one");
        } else if held.replace(link).is_some() {
            tracing::info!("a newer link replaces the one held for the unlock");
        }
    }

    /// The held link, no longer held.
    fn release(&self) -> Option<PendingLink> {
        lock(&self.held).take()
    }
}

/// `dev.soldunov.wye1.OpenLink`: route `url` with the `context` the `caller`
/// sent.
///
/// # Remarks
///
/// A `source-pid` is walked only without a desktop ID, which is as good as
/// detection gets; its caller is the `wye open` handler (PIPE-01, DEF-08).
///
/// # Errors
///
/// `InvalidArgs` for a malformed context value, and what routing the link
/// fails with.
pub async fn open_link(
    ctx: &ServiceContext,
    caller: &Caller,
    url: &str,
    context: &Dict,
) -> Result<()> {
    let arrival = ctx.link().arrive();
    let incoming = Incoming::from_context(context)?;
    let known = incoming.source.clone().unwrap_or_default();
    let hint = match incoming.source_pid {
        Some(pid) if known.desktop_id.is_none() => SourceHint::Pid {
            pid,
            fallback: known,
            handler: caller_pid(ctx, caller).await,
        },
        _ => SourceHint::Known(known),
    };
    open_one(ctx, url, &incoming, hint, arrival).await
}

/// `org.freedesktop.Application.Open`: each URI enters the pipeline as a
/// handler link (IN-01). Every link is tried; the first error is returned.
pub async fn open_uris(
    ctx: &ServiceContext,
    caller: &Caller,
    uris: &[String],
    platform_data: &Dict,
) -> Result<()> {
    let arrivals: Vec<u64> = uris.iter().map(|_| ctx.link().arrive()).collect();
    let incoming = Incoming::from_platform_data(platform_data);
    let hint = caller_hint(ctx, caller).await;
    let mut first_error = None;
    for (uri, arrival) in uris.iter().zip(arrivals) {
        if let Err(error) = open_one(ctx, uri, &incoming, hint.clone(), arrival).await {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Background work of this topic, started with the service: release held
/// links on unlock, answer launch-failure buttons, and the picker broker's
/// own tasks.
pub(crate) fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    [
        tokio::spawn(release_on_unlock(ctx.clone())),
        tokio::spawn(answer_failure_buttons(ctx.clone())),
    ]
    .into_iter()
    .chain(super::picker::spawn_tasks(ctx))
    .collect()
}

/// What is known about a link's source before the apps are read.
#[derive(Debug, Clone)]
enum SourceHint {
    /// The caller said.
    Known(SourceApp),
    /// Detect it from `pid` up (PIPE-01; step 3 uses the apps), else use
    /// `fallback`. When the chain names no app and `fallback` is unknown, the
    /// focused window stands in only if `handler`, the process that called
    /// Wye, runs in Wye's own app unit: a launcher such as KIO on Plasma 6
    /// started `wye open` as a unit of its own
    /// (`app-dev.soldunov.wye@<uuid>.service`), so its parent is
    /// `systemd --user` and says nothing about the app (DEF-08). Any other
    /// chain without an app (a timer, `systemd-run`) stays unknown.
    Pid {
        pid: u32,
        fallback: SourceApp,
        handler: Option<u32>,
    },
}

/// Route one link and act on the decision (PIPE-01 to PIPE-15): `url` as the
/// caller sent it, with what `incoming` says about it, its source app found
/// from `hint`, and `arrival` its place in line (PICK-27).
///
/// This may be the link that started the service through bus activation
/// (DEF-04), so the session probes get [`probes_patience`] before the focus,
/// pointer, held keys or lock state are read. The held-key probe starts first,
/// alongside source detection (which may ask `KWin`), so a quickly released
/// Shift is still seen (BRW-03, RUL-27, ADV-11). Expansion failures are
/// notified without holding the link up (DLG-EXP-04, PIPE-03).
///
/// # Errors
///
/// When the configuration cannot be read, the link is rejected (PIPE-02) or
/// the target cannot be started.
async fn open_one(
    ctx: &ServiceContext,
    url: &str,
    incoming: &Incoming,
    hint: SourceHint,
    arrival: u64,
) -> Result<()> {
    let environment = ctx.environment()?;
    let snapshot = super::config::snapshot(ctx).await?;
    ctx.probes_settled(probes_patience(snapshot.pipeline.config()))
        .await;
    let probe = needs_probe(snapshot.pipeline.config(), incoming);
    let (held, detection) = tokio::join!(
        held_now(ctx, incoming, probe),
        detect_source(ctx, &environment, snapshot, hint)
    );
    let (snapshot, source) = detection?;
    let request = LinkRequest {
        source,
        held,
        screen_locked: *ctx.platform().lock.locked().borrow(),
        force: incoming.force,
        ..LinkRequest::new(url, incoming.entry)
    };
    let notify_expansion = snapshot
        .pipeline
        .config()
        .advanced
        .expansion
        .notify_on_failure;
    let hooks = hooks::LinkHooks::new(ctx, snapshot.pipeline.config());
    let routed = blocking(move || route::route(&snapshot, &request, hooks.hooks())).await?;
    let routed = routed.map(|(routed, steps)| {
        let ctx = ctx.clone();
        tokio::spawn(async move {
            super::expansion::notify_failures(&ctx, notify_expansion, &steps).await;
        });
        routed
    });
    act(ctx, url, incoming, routed, arrival).await
}

/// How long a link waits for session probes still being detected: focus,
/// pointer and held keys are worth [`PROBES_PATIENCE`]; with PKS-05 on, the
/// screen is not taken as unlocked until the lock probe had its whole
/// deadline.
fn probes_patience(config: &wye_core::Config) -> std::time::Duration {
    if config.picker.skip_when_locked {
        LOCK_PATIENCE
    } else {
        PROBES_PATIENCE
    }
}

/// Whether the held keys are worth probing for this link: none were given,
/// `advanced.held-keys` is `auto` (ADV-11, from the cached configuration),
/// and a binding reads them (BRW-03, RUL-27).
fn needs_probe(config: &wye_core::Config, incoming: &Incoming) -> bool {
    incoming.held.is_none()
        && config.advanced.held_keys == HeldKeys::Auto
        && crate::platform::modifiers::bindings_need_modifiers(config, incoming.entry)
}

/// The held modifiers of a link: the caller's from `incoming`, else probed
/// when `probe`, else none.
async fn held_now(ctx: &ServiceContext, incoming: &Incoming, probe: bool) -> Modifiers {
    match incoming.held {
        Some(held) => held,
        None if probe => probe_modifiers(&ctx.platform()).await,
        None => Modifiers::NONE,
    }
}

/// The modifiers held now (KEY-06), for the tray (TRAY-20), after giving
/// probes still being detected [`PROBES_PATIENCE`].
pub(crate) async fn held_modifiers(ctx: &ServiceContext) -> Modifiers {
    ctx.probes_settled(PROBES_PATIENCE).await;
    probe_modifiers(&ctx.platform()).await
}

/// The link's source app (PIPE-01): from `hint`, reading `/proc` on a
/// blocking thread, else the focused window (13-linux-platform, step 4):
/// when the caller is the portal, which hides the app, or when the handler
/// runs in Wye's own app unit and its chain names no app (see
/// [`SourceHint::Pid`]; DEF-08). Hands `snapshot` back.
async fn detect_source(
    ctx: &ServiceContext,
    environment: &Environment,
    snapshot: Snapshot,
    hint: SourceHint,
) -> Result<(Snapshot, SourceApp)> {
    let proc_root = environment.proc_root.clone();
    let (snapshot, detected) = blocking(move || {
        let detected = from_hint(&proc_root, hint, &snapshot.inventory);
        (snapshot, detected)
    })
    .await?;
    let source = match detected {
        Some(source) => source,
        None => source::from_focus(ctx.platform().focus.as_ref()).await,
    };
    Ok((snapshot, source))
}

/// The source `hint` names or detects, reading processes under `proc_root`
/// against the apps in `inventory`; `None` when the focused window has to be
/// asked.
///
/// That is the case only when the hint has no fallback (what the caller said
/// wins over focus), and either the caller is the portal, which hides the
/// app, or the chain names no app and the handler runs in Wye's own app unit.
/// A launcher that starts `wye open` in a unit of its own (KIO on Plasma 6
/// runs it as a transient `app-dev.soldunov.wye@<uuid>.service`) leaves its
/// parent at `systemd --user`, so the walk finds nothing even though the app
/// that was clicked still has focus (PIPE-01, DEF-08). A chain that names no
/// app for another reason (a timer, `systemd-run`, a caller that has exited)
/// stays unknown: focus would credit an unrelated app.
fn from_hint(
    proc_root: &std::path::Path,
    hint: SourceHint,
    inventory: &wye_desktop::Inventory,
) -> Option<SourceApp> {
    match hint {
        SourceHint::Known(source) => Some(source),
        SourceHint::Pid {
            pid,
            fallback,
            handler,
        } => {
            let Some(found) = source::from_pid(proc_root, pid, inventory) else {
                return (!fallback.is_unknown()).then_some(fallback);
            };
            if !found.is_unknown() {
                Some(found)
            } else if fallback.is_unknown() && in_wyes_unit(proc_root, handler) {
                None
            } else {
                Some(fallback)
            }
        }
    }
}

/// Whether process `pid` runs in Wye's own app unit.
fn in_wyes_unit(proc_root: &std::path::Path, pid: Option<u32>) -> bool {
    pid.and_then(|pid| source_app::app_unit(proc_root, pid))
        .is_some_and(|id| id.as_str() == WYE_DESKTOP_ID)
}

/// Carry out where the link at `url`, which arrived as `incoming`, was
/// `routed`. A link that needs the picker, held ones included, goes to the
/// picker broker with its `arrival` (PICK-27); the broker looks at the lock
/// state of that moment (PKS-07).
///
/// # Errors
///
/// `InvalidArgs` for a rejected link, `Failed` when the target cannot be
/// started or the picker request cannot be made.
async fn act(
    ctx: &ServiceContext,
    url: &str,
    incoming: &Incoming,
    routed: std::result::Result<Routed, wye_core::Rejected>,
    arrival: u64,
) -> Result<()> {
    match routed {
        Err(rejected) => {
            launch::notify_rejected(ctx, url, &rejected).await;
            Err(Error::invalid_args(rejected.to_string()))
        }
        Ok(Routed::Launch(plan)) => launch::open(ctx, plan, &incoming.activation).await,
        Ok(Routed::Picker(needed) | Routed::Hold(needed)) => {
            let link = PendingLink {
                needed,
                activation: incoming.activation.clone(),
                arrival,
            };
            to_picker(ctx, link).await
        }
    }
}

/// Where a link that needs the picker goes (PIPE-13): the picker broker,
/// which falls back to the stand-in when the UI host cannot be reached.
///
/// # Errors
///
/// What [`super::picker::show_link`] fails with.
async fn to_picker(ctx: &ServiceContext, link: PendingLink) -> Result<()> {
    super::picker::show_link(ctx, link).await
}

/// PKS-07: keep `link` until the screen unlocks, then show the picker. The
/// picker broker decides which links wait.
pub(crate) fn hold_for_unlock(ctx: &ServiceContext, link: PendingLink) {
    ctx.link().hold(link);
}

/// Start `plan` (for topics that route links of their own).
pub(crate) async fn open_plan(
    ctx: &ServiceContext,
    plan: Plan,
    activation: &Activation,
) -> Result<()> {
    launch::open(ctx, plan, activation).await
}

/// Load a [`Snapshot`] on a blocking thread and run `work` with it.
pub(crate) async fn with_snapshot<T: Send + 'static>(
    ctx: &ServiceContext,
    work: impl FnOnce(&Snapshot) -> T + Send + 'static,
) -> Result<T> {
    let snapshot = super::config::snapshot(ctx).await?;
    blocking(move || work(&snapshot)).await
}

/// The modifiers `platform` says are held now, when the session can tell
/// (KEY-06); none otherwise.
async fn probe_modifiers(platform: &Platform) -> Modifiers {
    platform
        .modifiers
        .held()
        .await
        .map(|held| {
            let held: Vec<_> = held.into_iter().map(super::wire::modifier).collect();
            Modifiers::from_slice(&held)
        })
        .unwrap_or_default()
}

/// Where to detect the source of a link `caller` handed over (IN-01).
async fn caller_hint(ctx: &ServiceContext, caller: &Caller) -> SourceHint {
    caller_pid(ctx, caller).await.map_or_else(
        || SourceHint::Known(SourceApp::default()),
        |pid| SourceHint::Pid {
            pid,
            fallback: SourceApp::default(),
            // A chain that names no app stays unknown here.
            handler: None,
        },
    )
}

/// The process ID of the D-Bus peer that sent the call.
async fn caller_pid(ctx: &ServiceContext, caller: &Caller) -> Option<u32> {
    match (ctx.connection(), caller.sender.as_deref()) {
        (Some(connection), Some(sender)) => source::caller_pid(connection, sender).await,
        _ => None,
    }
}

/// PKS-07: show the held link's picker once the screen unlocks. The state at
/// the start counts too: a link may have been held, and the screen unlocked,
/// before this task subscribed. GNOME Shell turns its extensions on again
/// after the unlock, so its picker gets a moment to come back (ADV-12).
async fn release_on_unlock(ctx: ServiceContext) {
    let mut locked = ctx.platform().lock.locked();
    loop {
        let unlocked = !*locked.borrow_and_update();
        if let Some(held) = unlocked.then(|| ctx.link().release()).flatten() {
            tracing::info!("screen unlocked; opening the held link");
            super::picker::host::wait_for_shell(&ctx, SHELL_GRACE).await;
            if let Err(error) = to_picker(&ctx, held).await {
                tracing::warn!(%error, "cannot open the held link");
            }
        }
        if locked.changed().await.is_err() {
            return;
        }
    }
}

/// LAUNCH-07: open the alternative whose button was pressed on a
/// launch-failure notification, until the notifier of `ctx` goes away.
async fn answer_failure_buttons(ctx: ServiceContext) {
    let mut presses = ctx.platform().notifier.actions();
    loop {
        let press = match presses.recv().await {
            Ok(press) => press,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(missed, "missed notification buttons");
                continue;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        };
        let Some(index) = press
            .action
            .strip_prefix(launch::OPEN_ACTION)
            .and_then(|index| index.parse::<usize>().ok())
        else {
            continue;
        };
        let Some((failure, target)) = ctx.link().take_alternative(press.id, index) else {
            continue;
        };
        let url = failure.web_url;
        let opened =
            match with_snapshot(&ctx, move |snapshot| plan_for(snapshot, &target, &url)).await {
                Ok(plan) => launch::open(&ctx, plan, &failure.activation).await,
                Err(error) => Err(error),
            };
        if let Err(error) = opened {
            tracing::warn!(%error, "cannot open the alternative");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use wye_core::DesktopId;
    use wye_desktop::Inventory;

    use super::*;

    fn no_apps() -> Inventory {
        Inventory::from_apps(Vec::new(), Vec::new())
    }

    fn notion() -> SourceApp {
        SourceApp {
            desktop_id: DesktopId::new("notion.desktop").ok(),
            executable: None,
        }
    }

    /// A fake process under `root` with the given cgroup.
    fn process(root: &Path, pid: u32, comm: &str, parent: u32, cgroup: &str) {
        let dir = root.join(pid.to_string());
        fs::create_dir_all(&dir).expect("dir");
        fs::write(dir.join("comm"), format!("{comm}\n")).expect("comm");
        fs::write(
            dir.join("status"),
            format!("Name:\t{comm}\nPPid:\t{parent}\n"),
        )
        .expect("status");
        fs::write(dir.join("stat"), format!("{pid} ({comm}) S {parent} 0 0\n")).expect("stat");
        fs::write(dir.join("cgroup"), format!("0::{cgroup}\n")).expect("cgroup");
        fs::write(dir.join("environ"), "").expect("environ");
    }

    const SLICE: &str = "/user.slice/user-1000.slice/user@1000.service/app.slice";

    /// KIO on Plasma 6 starts `wye open` (pid 4000) in a transient unit of
    /// Wye's own, so its parent is `systemd --user` (pid 3006), whose chain
    /// names no app (PIPE-01, DEF-08, 13-linux-platform step 4).
    fn started_by_systemd(handler_cgroup: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("temp dir");
        process(
            root.path(),
            3006,
            "systemd",
            1,
            "/user.slice/user@1000.service/init.scope",
        );
        process(root.path(), 4000, "wye", 3006, handler_cgroup);
        root
    }

    fn wyes_unit() -> String {
        format!("{SLICE}/app-dev.soldunov.wye@0123abcd.service")
    }

    fn pid_hint(fallback: SourceApp, handler: Option<u32>) -> SourceHint {
        SourceHint::Pid {
            pid: 3006,
            fallback,
            handler,
        }
    }

    #[test]
    fn a_handler_in_wyes_own_unit_with_no_app_in_the_chain_asks_the_focused_window() {
        let root = started_by_systemd(&wyes_unit());
        let hint = pid_hint(SourceApp::default(), Some(4000));
        assert_eq!(from_hint(root.path(), hint, &no_apps()), None);
    }

    #[test]
    fn a_handler_in_a_scope_of_wyes_own_asks_the_focused_window_too() {
        let root = started_by_systemd(&format!("{SLICE}/app-gnome-dev.soldunov.wye-777.scope"));
        let hint = pid_hint(SourceApp::default(), Some(4000));
        assert_eq!(from_hint(root.path(), hint, &no_apps()), None);
    }

    #[test]
    fn a_handler_in_a_timer_unit_stays_unknown() {
        let root = started_by_systemd(&format!("{SLICE}/backup.service"));
        let hint = pid_hint(SourceApp::default(), Some(4000));
        assert_eq!(
            from_hint(root.path(), hint, &no_apps()),
            Some(SourceApp::default())
        );
    }

    #[test]
    fn a_handler_that_is_gone_or_not_given_stays_unknown() {
        let root = started_by_systemd(&wyes_unit());
        assert_eq!(
            from_hint(
                root.path(),
                pid_hint(SourceApp::default(), None),
                &no_apps()
            ),
            Some(SourceApp::default())
        );
        assert_eq!(
            from_hint(
                root.path(),
                pid_hint(SourceApp::default(), Some(9999)),
                &no_apps()
            ),
            Some(SourceApp::default())
        );
    }

    #[test]
    fn a_known_fallback_stands_in_for_a_chain_that_names_no_app() {
        let root = started_by_systemd(&wyes_unit());
        let hint = pid_hint(notion(), Some(4000));
        assert_eq!(from_hint(root.path(), hint, &no_apps()), Some(notion()));
    }

    #[test]
    fn an_app_found_in_the_chain_wins_over_the_fallback() {
        let root = tempfile::tempdir().expect("temp dir");
        process(
            root.path(),
            100,
            "chat",
            1,
            &format!("{SLICE}/app-org.example.Chat-1.scope"),
        );
        let hint = SourceHint::Pid {
            pid: 100,
            fallback: notion(),
            handler: Some(100),
        };
        let source = from_hint(root.path(), hint, &no_apps()).expect("an app");
        assert_eq!(
            source.desktop_id,
            DesktopId::new("org.example.Chat.desktop").ok()
        );
    }

    #[test]
    fn pipe_01_a_fallback_wins_over_focus_when_the_portal_hides_the_app() {
        let root = tempfile::tempdir().expect("temp dir");
        process(
            root.path(),
            3006,
            "xdg-desktop-por",
            1,
            "/user.slice/xdg-desktop-portal.service",
        );
        assert_eq!(
            from_hint(root.path(), pid_hint(notion(), None), &no_apps()),
            Some(notion())
        );
        assert_eq!(
            from_hint(
                root.path(),
                pid_hint(SourceApp::default(), None),
                &no_apps()
            ),
            None
        );
    }

    /// LAUNCH-07: unknown buttons leave valid alternatives usable once.
    #[test]
    fn launch_07_an_unknown_button_keeps_the_failure() {
        let state = State::default();
        let target = Target::App(DesktopId::new("firefox.desktop").expect("an ID"));
        state.remember_failure(
            7,
            FailedLaunch {
                web_url: "https://example.com/".into(),
                alternatives: vec![target.clone()],
                activation: Activation::default(),
            },
        );
        assert!(state.take_alternative(7, 9).is_none());
        let (_, taken) = state.take_alternative(7, 0).expect("still remembered");
        assert_eq!(taken, target);
        assert!(state.take_alternative(7, 0).is_none(), "taken once");
    }

    #[test]
    fn a_known_source_is_used_as_it_is() {
        let root = started_by_systemd(&wyes_unit());
        let hint = SourceHint::Known(SourceApp::default());
        assert_eq!(
            from_hint(root.path(), hint, &no_apps()),
            Some(SourceApp::default())
        );
    }
}
