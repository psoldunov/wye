//! Starting the target (PIPE-15, LAUNCH-01 to LAUNCH-07) and the
//! notifications around it (PIPE-02, LAUNCH-07).

use tokio::sync::oneshot;
use wye_api::Error;
use wye_core::Rejected;
use wye_desktop::launch::{ACTIVATION_ENV, EARLY_FAILURE};

use super::incoming::Activation;
use super::route::{Alternative, Plan};
use super::{FailedLaunch, Result};
use crate::context::ServiceContext;
use crate::platform::{LaunchCommand, Notification};

/// Prefix of the notification action that opens an alternative.
pub(crate) const OPEN_ACTION: &str = "open:";

/// Start `plan`'s command on `ctx` with `activation` (LAUNCH-03), then move it into a
/// scope of its own (LAUNCH-06; failure is logged, never fatal). A failure
/// to start is reported with a notification offering other targets
/// (LAUNCH-07) and returned as `Failed`; one that starts and exits with a
/// failure at once gets the same notification later, without holding up the
/// caller. A link whose app started is recorded in History (PIPE-16).
///
/// # Errors
///
/// `Failed` when the command cannot be built or started.
pub(crate) async fn open(ctx: &ServiceContext, plan: Plan, activation: &Activation) -> Result<()> {
    let command = match &plan.command {
        Ok(command) => platform_command(&plan, command, activation),
        Err(error) => return failed(ctx, plan.clone(), error.to_string(), activation).await,
    };
    let platform = ctx.platform();
    let (failure, outcome) = oneshot::channel();
    match platform.launcher.launch_watched(&command, failure).await {
        Ok(pid) => {
            report_early_failure(ctx.clone(), plan.clone(), activation.clone(), outcome);
            if let Err(error) = platform.scope.adopt(pid, &command).await {
                tracing::info!(%error, pid, "launched app stays in Wye's own unit");
            }
            tracing::info!(target = %plan.target, url = %plan.target_url, pid, "opened");
            // shortcut: an early failure keeps its History entry; remove it in `report_early_failure` if that misleads.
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

/// Converts `plan` and its desktop `command` into a launcher request.
/// Applies `activation` except for variables the builder removes (LAUNCH-03, LAUNCH-04).
fn platform_command(
    plan: &Plan,
    command: &wye_desktop::LaunchCommand,
    activation: &Activation,
) -> LaunchCommand {
    let [token_name, startup_name] = ACTIVATION_ENV;
    let tokens = [
        (token_name, activation.token.clone()),
        (startup_name, activation.startup_id.clone()),
    ];
    let env = tokens
        .into_iter()
        .filter(|(name, _)| !command.remove_env.contains(name))
        .chain(command.remove_env.iter().map(|name| (*name, None)))
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
    LaunchCommand {
        argv: std::iter::once(command.program.clone())
            .chain(command.args.iter().cloned())
            .collect(),
        env,
        desktop_id: plan.target.desktop_id().map(|id| id.as_str().to_owned()),
        name: plan.name.clone(),
    }
}

/// LAUNCH-07: notify with a button per alternative, remember what each
/// button opens, and fail the call. A start without a link (TRAY-20) shows only the reason.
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
        ..Notification::default()
    };
    match ctx.platform().notifier.notify(&notification).await {
        Ok(id) if !plan.alternatives.is_empty() => ctx.link().remember_failure(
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

#[cfg(test)]
mod tests {
    use wye_core::{DesktopId, Target};

    use super::*;

    /// Returns a Firefox launch plan with the desktop builder's removals
    /// and one additional startup variable when `background` is set.
    fn plan(background: bool) -> Plan {
        Plan {
            target: Target::App(DesktopId::new("firefox.desktop").expect("id")),
            name: "Firefox".into(),
            web_url: "https://example.com/".into(),
            target_url: "https://example.com/".into(),
            command: Ok(wye_desktop::LaunchCommand {
                program: "firefox".into(),
                args: vec!["https://example.com/".into()],
                remove_env: if background {
                    [ACTIVATION_ENV.as_slice(), &["ADDITIONAL_STARTUP_TOKEN"]].concat()
                } else {
                    Vec::new()
                },
            }),
            alternatives: Vec::new(),
            history: None,
        }
    }

    fn activation() -> Activation {
        Activation {
            token: Some("token".into()),
            startup_id: Some("startup".into()),
        }
    }

    #[test]
    fn the_activation_token_travels_with_the_launch() {
        let plan = plan(false);
        let command = platform_command(
            &plan,
            plan.command.as_ref().expect("command"),
            &activation(),
        );
        assert_eq!(command.argv, ["firefox", "https://example.com/"]);
        assert_eq!(
            command.env,
            [
                ("XDG_ACTIVATION_TOKEN".to_owned(), Some("token".to_owned())),
                ("DESKTOP_STARTUP_ID".to_owned(), Some("startup".to_owned())),
            ]
        );
        assert_eq!(command.desktop_id.as_deref(), Some("firefox.desktop"));
    }

    /// LAUNCH-04: a background launch carries through all requested environment removals.
    #[test]
    fn launch04_a_background_launch_passes_through_all_environment_removals() {
        let plan = plan(true);
        let command = platform_command(
            &plan,
            plan.command.as_ref().expect("command"),
            &activation(),
        );
        assert!(command.env.iter().all(|(_, value)| value.is_none()));
        assert!(
            command
                .env
                .contains(&("ADDITIONAL_STARTUP_TOKEN".into(), None))
        );
    }

    #[test]
    fn each_alternative_gets_a_button() {
        let alternatives = [Alternative {
            target: Target::Picker,
            name: "Chromium".into(),
        }];
        assert_eq!(
            actions(&alternatives),
            [("open:0".to_owned(), "Open in Chromium".to_owned())]
        );
    }
}
