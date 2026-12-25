//! The subcommands and what they share.

mod browsers;
mod clipboard;
mod config;
mod debug;
mod default;
mod extension;
mod open;
mod service;
mod test;
mod window;

use std::io::Write;
use std::process::ExitCode;

use anyhow::Context as _;
use wye_core::{Chosen, Config, DesktopId, OpenOptions, Resolution};
use wye_desktop::{Inventory, State, WYE_DESKTOP_ID, stand_in};
use wye_service::run::Environment;

use crate::cli::Command;
use crate::config_file;
use crate::notice;

/// Exit code for a rejected link, invalid input or an invalid
/// configuration. Runtime failures use [`ExitCode::FAILURE`] (1).
pub const INVALID: u8 = 2;

/// Where the commands write: results to `out`, problems to `err`.
pub struct Console<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
}

/// Runs `command`, writing to `console`, and returns its exit code. Only
/// the commands that read files here need a home directory up front: `open`
/// asks for one only when it has to route a link itself, and the rest only
/// talk to the service.
///
/// # Errors
///
/// Returns runtime failures; `main` prints them and exits with 1.
pub fn run(command: Command, console: &mut Console<'_>) -> anyhow::Result<ExitCode> {
    match command {
        Command::Open(args) => open::run(console, &args),
        Command::Test(args) => test::run(&Context::from_env()?, console, &args),
        Command::Browsers => browsers::run(&Context::from_env()?, console),
        Command::Default { action } => {
            default::run(&Context::from_env()?, console, action.unwrap_or_default())
        }
        Command::Config { action } => {
            config::run(&Context::from_env()?, console, action.unwrap_or_default())
        }
        Command::Service { activate } => service::run(console, activate),
        Command::Clipboard { alternative } => Ok(clipboard::run(console, alternative)),
        Command::Menu => Ok(window::menu(console)),
        Command::Settings { page } => Ok(window::settings(console, page.as_deref())),
        Command::Debug { action } => Ok(debug::run(console, &action)),
        Command::Extension { action } => Ok(extension::run(&Context::from_env()?, console, action)),
    }
}

/// The environment every command works in.
pub struct Context {
    /// Wye's files and the XDG directories.
    pub paths: Environment,
}

impl Context {
    /// The context of this process's environment.
    ///
    /// # Errors
    ///
    /// There is no home directory.
    fn from_env() -> anyhow::Result<Self> {
        let paths = Environment::from_env().context("cannot find your home directory")?;
        Ok(Self { paths })
    }

    /// The configuration, reporting problems to `err` best effort
    /// (warnings only when `warn` is set).
    pub fn config(&self, err: &mut dyn Write, warn: bool) -> Config {
        config_file::load(&self.paths.config, err, warn)
    }

    /// The state, or the empty state when it cannot be read: routing must
    /// not fail over it. The problem is reported to `err` best effort.
    pub fn state_or_default(&self, err: &mut dyn Write) -> State {
        State::load(&self.paths.state).unwrap_or_else(|error| {
            notice::write(err, format_args!("wye: {error:#}"));
            State::default()
        })
    }

    /// Chooses the CLI stand-in (PIPE-13) when `resolution` needs a picker,
    /// using `config`, `inventory`, and the saved default. State errors go to `err`.
    ///
    /// # Errors
    ///
    /// No browser is available for a link that needs a stand-in.
    fn offline_choice(
        &self,
        resolution: &Resolution,
        config: &Config,
        inventory: &Inventory,
        err: &mut dyn Write,
    ) -> anyhow::Result<Option<Chosen>> {
        if !stand_in::needed(resolution) {
            return Ok(None);
        }
        let state = self.state_or_default(err);
        let target = stand_in::choose(config, inventory, state.previous_default_browser.as_ref())
            .context("no picker could be shown and no web browser is installed")?;
        Ok(Some(Chosen {
            target,
            options: OpenOptions::default(),
        }))
    }

    /// Every installed app except Wye itself.
    pub fn inventory(&self) -> anyhow::Result<Inventory> {
        Ok(Inventory::scan(&self.paths.xdg, &wye_id()?))
    }
}

/// Wye's own desktop ID (DEF-06).
pub fn wye_id() -> anyhow::Result<DesktopId> {
    DesktopId::new(WYE_DESKTOP_ID).context("Wye's desktop ID is invalid")
}
