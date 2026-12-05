//! `wye default`: show, take and give back the default web browser (DEF-02,
//! DEF-05), with the same transaction as the service
//! ([`wye_desktop::default_browser`]).

use std::process::ExitCode;

use anyhow::anyhow;
use wye_core::{Config, DesktopId};
use wye_desktop::default_browser::{self, ChangeError, PlasmaBrowser, Released};
use wye_desktop::{DefaultBrowserError, find_entry};

use super::{Console, Context, wye_id};
use crate::cli::DefaultAction;
use crate::{config_file, notice};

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

/// Prints who handles links in `context` to `console`. An explicit Wye
/// desktop ID counts even when its entry is unavailable (DEF-03, DEF-05).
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
    let http = handler_name(found.http.as_ref(), &wye);
    let https = handler_name(found.https.as_ref(), &wye);
    let plasma = match &found.plasma {
        Some(PlasmaBrowser::App(id))
            if Some(id) != found.http.as_ref() || Some(id) != found.https.as_ref() =>
        {
            Some(handler_name(Some(id), &wye))
        }
        Some(PlasmaBrowser::Unknown) => Some("a configured command"),
        _ => None,
    };
    match (plasma, found.http == found.https, &found.https) {
        (Some(plasma), true, _) => {
            writeln!(
                console.out,
                "Plasma uses {plasma}. MIME defaults to {https}."
            )?;
        }
        (Some(plasma), false, _) => {
            writeln!(
                console.out,
                "Plasma uses {plasma}. MIME handlers: HTTP → {http}, HTTPS → {https}."
            )?;
        }
        (None, false, _) => {
            writeln!(console.out, "HTTP → {http}, HTTPS → {https}.")?;
        }
        (None, true, Some(id)) => writeln!(console.out, "{id} is your default browser")?,
        (None, true, None) => writeln!(console.out, "No default browser is set")?,
    }
    Ok(())
}

/// Returns the display name for `id`, using Wye's name for `wye`.
fn handler_name<'a>(id: Option<&'a DesktopId>, wye: &DesktopId) -> &'a str {
    match id {
        Some(id) if id == wye => "Wye",
        Some(id) => id.as_str(),
        None => "no browser",
    }
}

/// DEF-02: makes Wye the default in `context`, remembering what it replaces
/// (DEF-05), and writes the result to `console`.
///
/// # Errors
///
/// As [`default_browser::make_default`].
fn set(context: &Context, console: &mut Console<'_>) -> anyhow::Result<()> {
    default_browser::make_default_with(&context.xdg, &context.paths.state, || {
        html_preference(context, console)
    })
    .map_err(|error| match error.downcast::<ChangeError>() {
        Ok(error) => explain(error, true),
        Err(error) => error,
    })?;
    writeln!(console.out, "Wye is now your default browser")?;
    Ok(())
}

/// Reads the local HTML opt-in for this context and sends config warnings to
/// the console. An absent file uses the default opt-in value (DEF-07).
///
/// # Errors
///
/// The config exists but cannot be read or parsed.
fn html_preference(context: &Context, console: &mut Console<'_>) -> anyhow::Result<bool> {
    let path = &context.paths.config;
    match config_file::read(path) {
        config_file::Read::Missing => Ok(Config::default().general.open_local_html),
        config_file::Read::Parsed(loaded) => {
            for warning in loaded.warnings {
                notice::write(
                    console.err,
                    format_args!("wye: {}: {warning}", path.display()),
                );
            }
            Ok(loaded.config.general.open_local_html)
        }
        config_file::Read::Invalid(error) => Err(anyhow!(
            "fix {} before changing the default browser: {error}",
            path.display()
        )),
        config_file::Read::Unreadable(error) => Err(anyhow!(
            "cannot read {} to change the default browser: {error}",
            path.display()
        )),
    }
}

/// DEF-05: gives the default back to the browser Wye replaced in `context`
/// and writes the result to `console`.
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
    let released = default_browser::stop_being_default(&context.xdg, &context.paths.state)
        .map_err(|error| explain(error, false))?;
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

/// Converts `error` to a CLI error with managed-file guidance for the
/// requested direction, `making_default`.
fn explain(error: ChangeError, making_default: bool) -> anyhow::Error {
    match error {
        ChangeError::Files(DefaultBrowserError::Managed { path }) => {
            anyhow!(default_browser::managed_mimeapps_message(
                &path,
                making_default
            ))
        }
        ChangeError::Files(error @ DefaultBrowserError::Io { .. }) => {
            anyhow::Error::new(error).context("cannot change the default browser")
        }
        error => anyhow::Error::new(error),
    }
}

#[cfg(test)]
mod tests {
    use wye_desktop::WYE_DESKTOP_ID;

    use super::*;

    #[test]
    fn managed_error_names_the_handler() {
        let error = explain(
            ChangeError::Files(DefaultBrowserError::Managed {
                path: "/home/u/.config/mimeapps.list".into(),
            }),
            true,
        );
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
