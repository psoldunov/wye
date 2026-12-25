//! Starting the target (PIPE-15, LAUNCH-01 to LAUNCH-07) and the
//! notifications around it (PIPE-02, LAUNCH-07).

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;
use wye_api::Error;
use wye_core::{Rejected, Target};
use wye_desktop::launch::scope::ScopeApp;
use wye_desktop::launch::{Activation, EARLY_FAILURE};

use super::route::{Alternative, Plan, plan_for};
use super::{Result, with_snapshot};
use crate::context::ServiceContext;
use crate::platform::Notification;

/// Prefix of the notification action that opens an alternative.
const OPEN_ACTION: &str = "open:";

/// How many launch-failure notifications keep their buttons working
/// (LAUNCH-07). The server does not say when one closes, so the oldest is
/// forgotten instead.
const MAX_FAILED: usize = 8;

/// The launch failures with active alternative buttons (LAUNCH-07), oldest first.
#[derive(Debug, Default)]
pub(super) struct Failures(Mutex<VecDeque<(u32, FailedLaunch)>>);

/// The web link, targets and activation data behind a failure notification.
#[derive(Debug)]
struct FailedLaunch {
    web_url: String,
    alternatives: Vec<Target>,
    activation: Activation,
}

impl Failures {
    /// The remembered failures, for the caller alone.
    fn lock(&self) -> MutexGuard<'_, VecDeque<(u32, FailedLaunch)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps the failure behind `notification`, evicting the oldest when full.
    fn remember(&self, notification: u32, failure: FailedLaunch) {
        let mut failed = self.lock();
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
        let mut failed = self.lock();
        let at = failed.iter().position(|(id, _)| *id == notification)?;
        let target = failed[at].1.alternatives.get(index)?.clone();
        failed.remove(at).map(|(_, failure)| (failure, target))
    }
}

/// Start `plan`'s command on `ctx` with `activation` (LAUNCH-03), then move it into a
/// scope of its own (LAUNCH-06; failure is logged, never fatal). A failure
/// to start is reported with a notification offering other targets
/// (LAUNCH-07) and returned as `Failed`; one that starts and exits with a
/// failure at once gets the same notification later, without holding up the
/// caller. A link whose app started is recorded in History (PIPE-16),
/// even if an early exit is reported later.
///
/// # Errors
///
/// `Failed` when the command cannot be built or started.
pub(crate) async fn open(ctx: &ServiceContext, plan: Plan, activation: &Activation) -> Result<()> {
    let command = match &plan.command {
        Ok(command) => command,
        Err(error) => {
            let reason = error.to_string();
            return failed(ctx, plan, reason, activation).await;
        }
    };
    let platform = ctx.platform();
    let (failure, outcome) = oneshot::channel();
    match platform
        .launcher
        .launch_watched(command, activation, failure)
        .await
    {
        Ok(pid) => {
            report_early_failure(ctx.clone(), plan.clone(), activation.clone(), outcome);
            let app = plan
                .target
                .desktop_id()
                .map_or(ScopeApp::Program(&command.program), ScopeApp::Desktop);
            if let Err(error) = platform.scope.adopt(pid, app, &plan.name).await {
                tracing::info!(%error, pid, "launched app stays in Wye's own unit");
            }
            tracing::info!(target = %plan.target, url = %plan.target_url, pid, "opened");
            if let Some(entry) = plan.history {
                crate::api::history::record_entry(ctx, entry).await;
            }
            Ok(())
        }
        Err(error) => failed(ctx, plan, error.to_string(), activation).await,
    }
}

/// Waits in the background for `outcome` and, when the launch of `plan` with
/// `activation` turns out to have failed at once, notifies through `ctx` as
/// for a failed start (LAUNCH-07). An app that keeps running never answers,
/// so the wait ends on its own.
fn report_early_failure(
    ctx: ServiceContext,
    plan: Plan,
    activation: Activation,
    outcome: oneshot::Receiver<String>,
) {
    tokio::spawn(async move {
        let Ok(Ok(reason)) = tokio::time::timeout(EARLY_FAILURE * 2, outcome).await else {
            return;
        };
        if let Err(error) = failed(&ctx, plan, reason, &activation).await {
            tracing::debug!(%error, "the early failure was reported");
        }
    });
}

/// LAUNCH-07: notify through `ctx` that `plan` failed for `reason`, with a
/// button per alternative, and remember what each button opens and the
/// `activation` to open it with. A start without a link (TRAY-20) shows only
/// the reason.
///
/// # Errors
///
/// Always `Failed`, naming the launch that failed, whether or not the
/// notification could be shown.
async fn failed(
    ctx: &ServiceContext,
    plan: Plan,
    reason: String,
    activation: &Activation,
) -> Result<()> {
    tracing::warn!(target = %plan.target, %reason, "launch failed");
    let body = if plan.target_url.is_empty() {
        reason.clone()
    } else {
        format!("{reason}\n{}", plan.target_url)
    };
    let notification = Notification {
        summary: format!("Couldn't open {}", plan.name),
        body,
        actions: actions(&plan.alternatives),
    };
    match ctx.platform().notifier.notify(&notification).await {
        Ok(id) if !plan.alternatives.is_empty() => ctx.link().failures.remember(
            id,
            FailedLaunch {
                web_url: plan.web_url,
                alternatives: plan
                    .alternatives
                    .iter()
                    .map(|alt| alt.target.clone())
                    .collect(),
                activation: activation.clone(),
            },
        ),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "cannot show the launch failure"),
    }
    Err(Error::failed(format!(
        "cannot open {}: {reason}",
        plan.name
    )))
}

/// The notification buttons for the offered `alternatives` (LAUNCH-07).
fn actions(alternatives: &[Alternative]) -> Vec<(String, String)> {
    alternatives
        .iter()
        .enumerate()
        .map(|(index, alternative)| {
            (
                format!("{OPEN_ACTION}{index}"),
                format!("Open in {}", alternative.name),
            )
        })
        .collect()
}

/// PIPE-02: tell the user why the link went nowhere.
pub(crate) async fn notify_rejected(ctx: &ServiceContext, url: &str, rejected: &Rejected) {
    let notification = Notification {
        summary: "Wye can't open this link".to_owned(),
        body: format!("{rejected}\n{url}"),
        ..Notification::default()
    };
    if let Err(error) = ctx.platform().notifier.notify(&notification).await {
        tracing::warn!(%error, %rejected, "cannot show the rejected link");
    }
}

/// LAUNCH-07: open the alternative whose button was pressed on a
/// launch-failure notification, until the notifier of `ctx` goes away.
pub(super) async fn answer_failure_buttons(ctx: ServiceContext) {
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
            .strip_prefix(OPEN_ACTION)
            .and_then(|index| index.parse::<usize>().ok())
        else {
            continue;
        };
        let Some((failure, target)) = ctx.link().failures.take_alternative(press.id, index) else {
            continue;
        };
        let web_url = failure.web_url;
        let opened = match with_snapshot(&ctx, move |snapshot| {
            plan_for(snapshot, &target, &web_url)
        })
        .await
        {
            Ok(plan) => open(&ctx, plan, &failure.activation).await,
            Err(error) => Err(error),
        };
        if let Err(error) = opened {
            tracing::warn!(%error, "cannot open the alternative");
        }
    }
}

#[cfg(test)]
mod tests {
    use wye_core::DesktopId;

    use super::*;

    /// LAUNCH-07: unknown buttons leave valid alternatives usable once.
    #[test]
    fn launch_07_an_unknown_button_keeps_the_failure() {
        let state = Failures::default();
        let target = Target::App(DesktopId::new("firefox.desktop").expect("an ID"));
        state.remember(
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
}
