//! `wye default`: show, take and give back the default web browser (DEF-02,
//! DEF-05), with the same transaction as the service
//! ([`wye_desktop::default_browser`]).

use std::process::ExitCode;

use anyhow::anyhow;
use wye_desktop::default_browser::{self, ChangeError, Released};
use wye_desktop::{DefaultBrowserError, WYE_DESKTOP_ID, current_default, find_entry};

use super::{Console, Context, wye_id};
use crate::cli::DefaultAction;

/// Runs `wye default` with `action`, writing to `console`.
///
/// # Errors
///
/// When the default browser cannot be read, taken or given back, or the
/// output cannot be written.
pub fn run(
    context: &Context,
    console: &mut Console<'_>,
    action: DefaultAction,
) -> anyhow::Result<ExitCode> {
    match action {
        DefaultAction::Status => status(context, console),
        DefaultAction::Set => set(context, console),
        DefaultAction::Unset => unset(context, console),
    }?;
    Ok(ExitCode::SUCCESS)
}

/// Prints who handles web links. A listed Wye counts even when its entry is
/// not visible to this process (DEF-03, DEF-05).
///
/// # Errors
///
/// When Wye's ID is invalid or the output cannot be written.
fn status(context: &Context, console: &mut Console<'_>) -> anyhow::Result<()> {
    let wye = wye_id()?;
    let found = default_browser::registration(&context.xdg, &wye);
    if found.is_default {
        writeln!(console.out, "Wye is your default browser")?;
        return Ok(());
    }
    if default_browser::holds_web(&context.xdg, &wye) {
        match found.current {
            Some(id) => writeln!(
                console.out,
                "Wye handles only some web links; {id} handles the others"
            )?,
            None => writeln!(console.out, "Wye handles only some web links")?,
        }
        return Ok(());
    }
    match current_default(&context.xdg) {
        Some(id) => writeln!(console.out, "{id} is your default browser")?,
        None => writeln!(console.out, "No default browser is set")?,
    }
    Ok(())
}

/// DEF-02: makes Wye the default, remembering what it replaces (DEF-05).
///
/// # Errors
///
/// As [`default_browser::make_default`].
fn set(context: &Context, console: &mut Console<'_>) -> anyhow::Result<()> {
    let include_html = context.config(console.err, true).general.open_local_html;
    default_browser::make_default(&context.xdg, &context.paths.state, include_html)
        .map_err(explain)?;
    writeln!(console.out, "Wye is now your default browser")?;
    Ok(())
}

/// DEF-05: gives the default back to the browser Wye replaced.
///
/// When Wye holds no registration any more (the user picked another browser
/// since, and no HTML or Plasma setting names Wye), nothing is changed, the
/// remembered browser is kept, and the command succeeds (exit 0) after saying
/// so: the default is already not Wye, which is what `unset` asks for.
///
/// # Errors
///
/// As [`default_browser::stop_being_default`].
fn unset(context: &Context, console: &mut Console<'_>) -> anyhow::Result<()> {
    let released =
        default_browser::stop_being_default(&context.xdg, &context.paths.state).map_err(explain)?;
    match released {
        Released::NotDefault { current: Some(id) } => writeln!(
            console.out,
            "Wye is not your default browser ({id} is); nothing changed"
        )?,
        Released::NotDefault { current: None } => writeln!(
            console.out,
            "Wye is not your default browser; nothing changed"
        )?,
        Released::Restored { browser: Some(id) } => match find_entry(&context.xdg, &id) {
            Some(entry) => writeln!(
                console.out,
                "{} ({id}) is your default browser again",
                entry.name
            )?,
            None => writeln!(console.out, "{id} is your default browser again")?,
        },
        Released::Restored { browser: None } => {
            writeln!(console.out, "Wye is no longer your default browser")?;
        }
    }
    Ok(())
}

/// The message for a default browser that could not be changed; a managed
/// file gets the fix: the tool that owns it has to name Wye as the handler.
fn explain(error: ChangeError) -> anyhow::Error {
    match error {
        ChangeError::Files(DefaultBrowserError::Managed { path }) => anyhow!(
            "{} is managed by another tool (for example home-manager's xdg.mimeApps), \
             so Wye cannot change it. Set {WYE_DESKTOP_ID} as the handler for \
             x-scheme-handler/http and x-scheme-handler/https there.",
            path.display()
        ),
        ChangeError::Files(error @ DefaultBrowserError::Io { .. }) => {
            anyhow::Error::new(error).context("cannot change the default browser")
        }
        error => anyhow::Error::new(error),
    }
}

#[cfg(test)]
mod tests {
    use wye_core::DesktopId;

    use super::*;

    #[test]
    fn managed_error_names_the_handler() {
        let error = explain(ChangeError::Files(DefaultBrowserError::Managed {
            path: "/home/u/.config/mimeapps.list".into(),
        }));
        let message = error.to_string();
        assert!(message.contains("/home/u/.config/mimeapps.list"));
        assert!(message.contains(WYE_DESKTOP_ID));
        assert!(message.contains("x-scheme-handler/https"));
    }

    #[test]
    fn wye_id_is_valid() {
        assert_eq!(wye_id().unwrap(), DesktopId::new(WYE_DESKTOP_ID).unwrap());
    }
}
