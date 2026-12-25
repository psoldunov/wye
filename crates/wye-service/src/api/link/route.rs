//! Routing one link through the pipeline (PIPE-02 to PIPE-15), without IO
//! beyond what [`Snapshot`] already read. Runs on a blocking thread.

use wye_core::history::HistoryEntry;
use wye_core::pipeline::Step;
use wye_core::target_menu::TargetCatalog;
use wye_core::{Availability as _, Chosen, Hooks, LinkRequest, Rejected, Resolution, Target};
use wye_desktop::launch::link;
use wye_desktop::{LaunchError, LaunchRequest};

use super::environment::Snapshot;

/// How many other targets a failed launch offers (LAUNCH-07).
const MAX_ALTERNATIVES: usize = 3;

/// Where a link goes next.
#[derive(Debug)]
pub(crate) enum Routed {
    /// A concrete app, ready to launch.
    Launch(Plan),
    /// The picker has to ask (PIPE-13).
    Picker(PickerNeeded),
}

/// A link waiting for the picker's choice.
#[derive(Debug, Clone)]
pub(crate) struct PickerNeeded {
    pub request: LinkRequest,
    pub resolution: Resolution,
}

/// One launch, or why it cannot happen.
#[derive(Debug, Clone)]
pub(crate) struct Plan {
    pub target: Target,
    /// The target's display name.
    pub name: String,
    /// The web link to retry if the launch fails (LAUNCH-07).
    pub web_url: String,
    /// The link as the target receives it (LAUNCH-02).
    pub target_url: String,
    pub command: Result<wye_desktop::LaunchCommand, LaunchError>,
    /// Other targets to offer when the launch fails (LAUNCH-07).
    pub alternatives: Vec<Alternative>,
    /// What history records once the launch succeeded (PIPE-16); `None`
    /// for an alternative opened after a failed launch.
    pub history: Option<HistoryEntry>,
}

/// A target offered after a failed launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Alternative {
    pub target: Target,
    pub name: String,
}

/// PIPE-02 to PIPE-12, then PIPE-14 when no picker is involved, with
/// `hooks` (short links, PIPE-03). Also returns the resolution's steps, for
/// the expansion notification (DLG-EXP-04).
///
/// # Errors
///
/// [`Rejected`] for links Wye does not handle (PIPE-02).
pub(crate) fn route(
    snapshot: &Snapshot,
    request: &LinkRequest,
    hooks: Hooks<'_>,
) -> Result<(Routed, Vec<Step>), Rejected> {
    let resolution = snapshot
        .pipeline
        .resolve_with(request, &*snapshot.inventory, hooks)?;
    let steps = resolution.steps.clone();
    Ok((routed(snapshot, request, &resolution, hooks), steps))
}

/// Where a resolved link goes next.
fn routed(
    snapshot: &Snapshot,
    request: &LinkRequest,
    resolution: &Resolution,
    hooks: Hooks<'_>,
) -> Routed {
    if !resolution.target.is_concrete() {
        return Routed::Picker(PickerNeeded {
            request: request.clone(),
            resolution: resolution.clone(),
        });
    }
    Routed::Launch(plan_with(snapshot, resolution, request, None, hooks))
}

/// Builds the launch plan for `request` and its `resolution` against `snapshot`.
/// Applies the picker result `chosen` if present and runs the rule script
/// through `hooks` before building the command (PIPE-13 to PIPE-15).
pub(crate) fn plan_with(
    snapshot: &Snapshot,
    resolution: &Resolution,
    request: &LinkRequest,
    chosen: Option<Chosen>,
    hooks: Hooks<'_>,
) -> Plan {
    let finished = link::finish(
        &snapshot.pipeline,
        resolution,
        request,
        chosen,
        &snapshot.inventory,
        hooks,
    );
    let history = HistoryEntry::from_link(0, request, resolution, &finished.web);
    let browsers = browsers(snapshot);
    Plan {
        name: name(snapshot, &browsers, &finished.web.target),
        alternatives: alternatives(snapshot, &browsers, &finished.web.target),
        command: finished.command(),
        target: finished.web.target,
        web_url: history.url.clone(),
        target_url: finished.target_url,
        history: Some(history),
    }
}

/// A plan to reopen `web_url` in `target` without routing it again (LAUNCH-07).
pub(crate) fn plan_for(snapshot: &Snapshot, target: &Target, web_url: &str) -> Plan {
    unrouted(snapshot, target, web_url, false)
}

/// Plans a direct launch in `target`, translating `web_url` for it (LAUNCH-02).
/// An empty link starts the app alone. `new_window` requests a new window (LAUNCH-05).
fn unrouted(snapshot: &Snapshot, target: &Target, web_url: &str, new_window: bool) -> Plan {
    let (target_url, command) = link::prepare_direct(
        &snapshot.pipeline,
        &snapshot.inventory,
        LaunchRequest {
            target,
            url: web_url,
            background: false,
            new_window,
        },
    );
    let browsers = browsers(snapshot);
    Plan {
        target: target.clone(),
        name: name(snapshot, &browsers, target),
        web_url: web_url.to_owned(),
        target_url,
        command,
        alternatives: alternatives(snapshot, &browsers, target),
        history: None,
    }
}

/// A plan to start `target` without a link, in a new window when the app is
/// already running (TRAY-20): nothing to record in history, and no other
/// target to offer when it fails, since the user asked for this one.
pub(crate) fn plan_start(snapshot: &Snapshot, target: &Target) -> Plan {
    Plan {
        alternatives: Vec::new(),
        ..unrouted(snapshot, target, "", true)
    }
}

/// The browsers of `snapshot` with their profiles, built once for the names in
/// one plan.
fn browsers(snapshot: &Snapshot) -> TargetCatalog {
    snapshot.inventory.catalog(&snapshot.locale, &[])
}

/// The name of `target` in `snapshot`: its long name in `browsers` ("Work
/// (Chrome)"), so profiles of one browser are told apart (LAUNCH-07); else
/// its app's name; else the target itself.
fn name(snapshot: &Snapshot, browsers: &TargetCatalog, target: &Target) -> String {
    if let Some(info) = browsers.describe(target) {
        return info.long_name;
    }
    target
        .desktop_id()
        .and_then(|id| snapshot.inventory.get(id))
        .map_or_else(
            || target.to_string(),
            |app| app.display_name(&snapshot.locale),
        )
}

/// Available targets of `snapshot` other than `failed`, named with `browsers`:
/// primary, alternative, the shown browsers, then the browser Wye replaced.
fn alternatives(
    snapshot: &Snapshot,
    browsers: &TargetCatalog,
    failed: &Target,
) -> Vec<Alternative> {
    let config = snapshot.pipeline.config();
    let previous = snapshot
        .previous_default
        .iter()
        .map(|id| Target::App(id.clone()));
    let candidates = [&config.browsers.primary, &config.browsers.alternative]
        .into_iter()
        .cloned()
        .chain(
            config
                .browsers
                .shown
                .iter()
                .map(|entry| entry.target.clone()),
        )
        .chain(previous);
    let mut seen: Vec<Target> = vec![failed.clone()];
    let mut offered = Vec::new();
    for target in candidates {
        if offered.len() == MAX_ALTERNATIVES {
            break;
        }
        if seen.contains(&target)
            || !target.is_concrete()
            || !snapshot.inventory.is_available(&target)
        {
            continue;
        }
        seen.push(target.clone());
        offered.push(Alternative {
            name: name(snapshot, browsers, &target),
            target,
        });
    }
    offered
}
