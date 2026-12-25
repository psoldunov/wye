//! Finishing a resolved link and preparing the target's command (PIPE-14, PIPE-15, LAUNCH-02).

use url::Url;
use wye_core::{Chosen, Finished, Hooks, LinkRequest, Pipeline, Resolution};

use super::{LaunchCommand, LaunchError, LaunchRequest, build_command};
use crate::Inventory;

/// The finished web link and the URL handed to its target.
pub struct FinishedLink<'a> {
    pub web: Finished,
    pub target_url: String,
    inventory: &'a Inventory,
}

impl FinishedLink<'_> {
    /// Builds the command for this link and its final options on demand.
    ///
    /// # Errors
    ///
    /// Returns why the target cannot be launched.
    pub fn command(&self) -> Result<LaunchCommand, LaunchError> {
        build_command(
            self.inventory,
            &LaunchRequest {
                target: &self.web.target,
                url: &self.target_url,
                background: self.web.options.background,
                new_window: self.web.options.new_window,
            },
        )
    }
}

/// Finishes `resolution` for `request` and optional picker `choice` using `hooks`.
/// Translates the resulting web link for its target and keeps `inventory` for command building.
#[must_use]
pub fn finish<'a>(
    pipeline: &Pipeline,
    resolution: &Resolution,
    request: &LinkRequest,
    choice: Option<Chosen>,
    inventory: &'a Inventory,
    hooks: Hooks<'_>,
) -> FinishedLink<'a> {
    let web = pipeline.finish(resolution, request, choice, hooks);
    let target_url = pipeline.launch_url(&web.url, &web.target);
    FinishedLink {
        web,
        target_url,
        inventory,
    }
}

/// Prepares the target URL and command for a direct launch against `inventory`.
/// Translates the web URL in `request` using `pipeline` without resolving it again.
/// Keeps stored strings that cannot be parsed, including the empty link for TRAY-20.
pub fn prepare_direct(
    pipeline: &Pipeline,
    inventory: &Inventory,
    request: LaunchRequest<'_>,
) -> (String, Result<LaunchCommand, LaunchError>) {
    let target_url = Url::parse(request.url).map_or_else(
        |_| request.url.to_owned(),
        |url| pipeline.launch_url(&url, request.target),
    );
    let command = build_command(
        inventory,
        &LaunchRequest {
            url: &target_url,
            ..request
        },
    );
    (target_url, command)
}
