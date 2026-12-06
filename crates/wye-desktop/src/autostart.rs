//! Launch at login (GEN-01): an XDG autostart entry,
//! `$XDG_CONFIG_HOME/autostart/dev.soldunov.wye.desktop`, that starts
//! `wye service --activate` with the session ([Desktop Application
//! Autostart Specification]).
//!
//! The caller passes the absolute path of the `wye` executable: the entry
//! must not depend on `$PATH`, which the session manager that reads it may
//! not share. Customized, symlinked, and read-only entries are left alone
//! ([`AutostartError::Managed`]).
//!
//! [Desktop Application Autostart Specification]: https://specifications.freedesktop.org/autostart-spec/latest/

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::atomic;
use crate::exec::ExecTemplate;
use crate::keyfile;
use crate::launch::WYE_DESKTOP_ID;
use crate::xdg::XdgDirs;

const AUTOSTART_DIR: &str = "autostart";
/// The arguments after the executable path.
const SERVICE_ARGS: &str = "service --activate";
/// The key included in current generated entries.
const GENERATED_KEY: &str = "X-Wye-Generated";

/// The entry could not be written or removed.
#[derive(Debug, thiserror::Error)]
pub enum AutostartError {
    /// The entry is customized, a symlink, or read-only.
    #[error("{path} is managed elsewhere (customized, a symlink, or read-only); change it there")]
    Managed { path: PathBuf },
    #[error("cannot update {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// Where the autostart entry lives.
#[must_use]
pub fn entry_path(xdg: &XdgDirs) -> PathBuf {
    xdg.config_home.join(AUTOSTART_DIR).join(WYE_DESKTOP_ID)
}

/// The text of the autostart entry that starts `wye` (an absolute path).
#[must_use]
pub fn entry_text(wye: &Path) -> String {
    let exec = format!("{} {SERVICE_ARGS}", quote_exec(&wye.to_string_lossy()));
    marked_text(&exec)
}

/// The current generated entry running the already-quoted `exec` command.
fn marked_text(exec: &str) -> String {
    format!("{}{GENERATED_KEY}=true\n", unmarked_text(exec))
}

/// The entry that runs `exec`, without the [`GENERATED_KEY`] line: what Wye
/// wrote before it marked its entries.
fn unmarked_text(exec: &str) -> String {
    let app_id = WYE_DESKTOP_ID.trim_end_matches(".desktop");
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Wye\n\
         Comment=Sends every link to the right browser\n\
         Exec={exec}\n\
         Icon={app_id}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

/// Turns autostart on in `xdg` by writing an entry starting `wye`.
/// An existing generated entry is replaced atomically if its text differs.
///
/// # Errors
///
/// Returns [`AutostartError::Managed`] for a customized, symlinked, or
/// read-only entry, and [`AutostartError::Io`] when reading or writing fails.
pub fn enable(xdg: &XdgDirs, wye: &Path) -> Result<(), AutostartError> {
    let path = entry_path(xdg);
    let text = entry_text(wye);
    let before = owned_entry(&path)?;
    if before.as_deref() == Some(text.as_str()) {
        return Ok(());
    }
    atomic::write_if_unchanged(&path, &text, before.as_deref())
        .map_err(|source| AutostartError::Io { path, source })
}

/// Turns autostart off in `xdg`; returns whether a generated entry was removed.
///
/// # Errors
///
/// Returns [`AutostartError::Managed`] for a customized, symlinked, or
/// read-only entry, and [`AutostartError::Io`] when reading or removing fails.
pub fn disable(xdg: &XdgDirs) -> Result<bool, AutostartError> {
    let path = entry_path(xdg);
    let Some(before) = owned_entry(&path)? else {
        return Ok(false);
    };
    atomic::remove_if_unchanged(&path, before.as_bytes())
        .map(|()| true)
        .map_err(|source| AutostartError::Io { path, source })
}

/// Removes the generated entry in `xdg` if Wye still owns it, for login
/// start managed elsewhere (GEN-01). Returns whether an entry was removed.
///
/// # Errors
///
/// Returns [`AutostartError::Io`] when reading or removing fails.
pub fn remove_own(xdg: &XdgDirs) -> Result<bool, AutostartError> {
    match disable(xdg) {
        Err(AutostartError::Managed { .. }) => Ok(false),
        result => result,
    }
}

/// Whether `text` matches a current or legacy generated template byte for byte,
/// starting an absolute executable without extra arguments.
fn written_by_wye(text: &str) -> bool {
    let Some(exec) = text.lines().find_map(|line| line.strip_prefix("Exec=")) else {
        return false;
    };
    let Ok(command) = ExecTemplate::parse(&keyfile::unescape(exec)) else {
        return false;
    };
    let words = command.words();
    let [program, _, _] = words.as_slice() else {
        return false;
    };
    if !Path::new(program).is_absolute() {
        return false;
    }
    let generated = format!("{} {SERVICE_ARGS}", quote_exec(program));
    text == marked_text(&generated) || text == unmarked_text(&generated)
}

/// Reads the generated entry at `path`, returning `None` if absent.
///
/// # Errors
///
/// Returns [`AutostartError::Managed`] for an entry Wye does not own and
/// [`AutostartError::Io`] when inspecting or reading it fails.
fn owned_entry(path: &Path) -> Result<Option<String>, AutostartError> {
    let managed = || AutostartError::Managed {
        path: path.to_path_buf(),
    };
    let io_error = |source| AutostartError::Io {
        path: path.to_path_buf(),
        source,
    };
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !meta.permissions().readonly() => {}
        Ok(_) => return Err(managed()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io_error(source)),
    }
    let text = fs::read_to_string(path).map_err(io_error)?;
    if !written_by_wye(&text) {
        return Err(managed());
    }
    Ok(Some(text))
}

/// Quotes one `Exec` argument as the Desktop Entry Specification asks: an
/// argument with a reserved character goes in double quotes with `"`, `` ` ``,
/// `$` and `\` backslash-escaped, `%` is doubled, and every backslash is
/// doubled once more for the key file's own string escapes.
fn quote_exec(arg: &str) -> String {
    const RESERVED: &str = " \t\n\"'\\><~|&;$*?#()`";
    let argument = arg.replace('%', "%%");
    if !argument.chars().any(|c| RESERVED.contains(c)) {
        return argument;
    }
    let mut quoted = String::from("\"");
    for c in argument.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted.replace('\\', "\\\\")
}

#[cfg(test)]
mod tests;
