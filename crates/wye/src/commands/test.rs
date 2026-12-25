//! `wye test`: the rule tester in command-line form (IN-08, DLG-TST-02).
//! Routes with the hooks `wye open` uses without the service
//! ([`OfflineHooks`]) and shows every step; nothing launches.

use std::process::ExitCode;

use wye_core::pipeline::Step;
use wye_core::{Hooks, LinkRequest, Modifiers, Pipeline, Resolution};
use wye_desktop::Inventory;
use wye_desktop::launch::link;
use wye_service::offline::OfflineHooks;

use super::{Console, Context, INVALID};
use crate::cli::TestArgs;
use crate::display;

/// Routes the link in `args` and prints what each step did to `console`,
/// with the configuration and scripts `context` locates. Short links are
/// expanded over the network unless `--skip-network` (DLG-TST-02). Nothing
/// is launched, recorded or notified: a failing script only shows as a step.
///
/// Returns exit code 0, or 2 for a link Wye rejects (PIPE-02).
///
/// # Errors
///
/// Fails when the output cannot be written or Wye's desktop ID is invalid.
pub fn run(
    context: &Context,
    console: &mut Console<'_>,
    args: &TestArgs,
) -> anyhow::Result<ExitCode> {
    let pipeline = Pipeline::with_shipped_data(context.config(console.err, true));
    let inventory = context.inventory()?;
    let request = LinkRequest {
        source: args.source.clone().unwrap_or_default(),
        held: args.keys.unwrap_or(Modifiers::NONE),
        screen_locked: args.locked,
        force: args.force.force(),
        ..LinkRequest::new(args.url.as_str(), args.entry.into())
    };
    let offline = OfflineHooks::new(&context.paths.config, pipeline.config());
    let hooks = if args.skip_network {
        without_network(offline.hooks())
    } else {
        offline.hooks()
    };
    match pipeline.resolve_with(&request, &inventory, hooks) {
        Ok(resolution) => {
            let report = Report {
                context,
                pipeline: &pipeline,
                inventory: &inventory,
                request: &request,
                hooks,
            };
            report.write(console, &resolution)?;
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            writeln!(console.err, "wye: {error}")?;
            Ok(ExitCode::from(INVALID))
        }
    }
}

/// `hooks` without the short-link resolver, keeping the scripts: the rule
/// tester's "Skip network" (DLG-TST-02).
fn without_network(hooks: Hooks<'_>) -> Hooks<'_> {
    hooks.transformer().map_or_else(Hooks::none, |scripts| {
        Hooks::none().with_transformer(scripts)
    })
}

/// What describing a resolution needs.
struct Report<'a> {
    context: &'a Context,
    pipeline: &'a Pipeline,
    inventory: &'a Inventory,
    request: &'a LinkRequest,
    hooks: Hooks<'a>,
}

impl Report<'_> {
    /// Prints the trace and command for `resolution` to `console` (DLG-TST-02).
    /// When the CLI would use a picker stand-in, reports that choice separately.
    ///
    /// # Errors
    ///
    /// Fails when the output cannot be written.
    fn write(&self, console: &mut Console<'_>, resolution: &Resolution) -> anyhow::Result<()> {
        let chosen = self.context.offline_choice(
            resolution,
            self.pipeline.config(),
            self.inventory,
            console.err,
        );
        let stood_in = matches!(chosen, Ok(Some(_)));
        let finished = chosen.ok().map(|choice| {
            link::finish(
                self.pipeline,
                resolution,
                self.request,
                choice,
                self.inventory,
                self.hooks,
            )
        });
        let (steps, url) = finished
            .as_ref()
            .map_or((&resolution.steps, &resolution.url), |done| {
                (&done.web.steps, &done.web.url)
            });
        writeln!(console.out, "Link: {}", resolution.original)?;
        for step in steps
            .iter()
            .filter(|step| !matches!(step, Step::PickerChoice { .. }))
        {
            writeln!(console.out, "  {step}")?;
        }
        writeln!(console.out, "Result: {url}")?;
        let target = display::target(&resolution.target, self.inventory);
        match display::options(resolution.options) {
            Some(options) => writeln!(console.out, "Opens in: {target}, {options}")?,
            None => writeln!(console.out, "Opens in: {target}")?,
        }
        let Some(finished) = finished else {
            writeln!(
                console.out,
                "Without the Wye service no picker can be shown, and no web browser is installed."
            )?;
            return Ok(());
        };
        if stood_in {
            writeln!(
                console.out,
                "Without the Wye service no picker can be shown; wye open would use {}.",
                display::target(&finished.web.target, self.inventory)
            )?;
        }
        match finished.command() {
            Ok(command) => writeln!(console.out, "Command: {}", display::command(&command))?,
            Err(error) => writeln!(console.out, "Command: none ({error})")?,
        }
        Ok(())
    }
}
