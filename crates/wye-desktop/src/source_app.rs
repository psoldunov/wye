//! Detecting the app a link came from ([13-linux-platform.md], "Source-app
//! detection details").
//!
//! [13-linux-platform.md]: ../../../docs/spec/13-linux-platform.md

use std::fs;
use std::path::{Path, PathBuf};

use wye_core::{DesktopId, SourceApp};

use crate::discovery::Inventory;
use crate::launch::WYE_DESKTOP_ID;
use crate::loop_guard::OPENERS;

mod exec_match;
mod sandbox;

use exec_match::{ExecMatcher, ProcessProgram};

/// Processes between the source app and Wye besides the openers
/// ([`OPENERS`]): launch helpers and shells.
const SKIPPED: &[&str] = &[
    "gio-launch-desktop",
    "exo-helper-2",
    "sh",
    "bash",
    "dash",
    "zsh",
    "fish",
    "env",
    "nohup",
    "xdg-settings",
];

/// Flatpak apps open links through the `OpenURI` portal; its caller is lost.
const PORTAL: &str = "xdg-desktop-portal";

/// The kernel truncates `comm` to 15 bytes.
const COMM_LEN: usize = 15;

/// How many ancestors to inspect before giving up.
const MAX_HOPS: usize = 64;

/// Walks the parent chain starting at `start_pid` (normally Wye's parent)
/// under `proc_root` (normally `/proc`), skipping openers, launch helpers and
/// shells.
/// Stops at PID 1 or `systemd`. When the first remaining process is
/// `xdg-desktop-portal`, or nothing could be read, the chain names no app.
///
/// The chain comes up empty when the helper that started Wye (`gio open`,
/// say) has already exited and Wye was reparented to `systemd --user`. Wye
/// still sits in the cgroup it was started in, so the app unit in
/// `<proc_root>/self/cgroup` is used then, unless that unit is Wye's own
/// (a launcher that started Wye in a scope of its own). Otherwise the
/// source is unknown.
///
/// The desktop ID of the app comes from, in order: its systemd scope,
/// `GIO_LAUNCHED_DESKTOP_FILE` when GIO set it for this very process, the
/// Flatpak sandbox it runs in, its Snap unit, any other
/// `GIO_LAUNCHED_DESKTOP_FILE`.
/// [`detect_in`] adds matching its program against desktop entries.
#[must_use]
pub fn detect(proc_root: &Path, start_pid: u32) -> SourceApp {
    detect_using(proc_root, start_pid, None)
}

/// Like [`detect`], and when none of those name the app, the program it runs
/// is matched against the `Exec` of the desktop entries in `inventory`: the
/// executable and `argv[0]`, by resolved path and then by file name
/// (13-linux-platform.md, step 3). The index of their programs is only built
/// when nothing else names the app: it reads the whole `$PATH`, and a link is
/// waiting.
#[must_use]
pub fn detect_in(proc_root: &Path, start_pid: u32, inventory: &Inventory) -> SourceApp {
    detect_using(proc_root, start_pid, Some(&in_inventory(inventory)))
}

/// [`detect_in`] for a link another process delivered over D-Bus, walking
/// from that caller's PID. The cgroup of the running process says nothing
/// about the caller, so it is never used. `None` when the chain ends at
/// `xdg-desktop-portal`, which hides the app.
#[must_use]
pub fn detect_caller_in(
    proc_root: &Path,
    caller_pid: u32,
    inventory: &Inventory,
) -> Option<SourceApp> {
    match walk_parents(proc_root, caller_pid, Some(&in_inventory(inventory))) {
        Chain::App(source) => Some(source),
        Chain::Portal => None,
        Chain::Nothing => Some(SourceApp::default()),
    }
}

/// Finds the desktop entry that runs a program.
type FindProgram<'a> = dyn Fn(&ProcessProgram) -> Option<DesktopId> + 'a;

/// A [`FindProgram`] over `inventory` that builds its index when first asked.
fn in_inventory(inventory: &Inventory) -> impl Fn(&ProcessProgram) -> Option<DesktopId> + '_ {
    |process| ExecMatcher::from_inventory(inventory).find(process)
}

/// Detection for a process Wye started from: the parent chain from
/// `start_pid`, then Wye's own app unit.
fn detect_using(proc_root: &Path, start_pid: u32, find: Option<&FindProgram<'_>>) -> SourceApp {
    match walk_parents(proc_root, start_pid, find) {
        Chain::App(source) => source,
        Chain::Portal | Chain::Nothing => own_scope(proc_root).unwrap_or_default(),
    }
}

/// What a parent chain leads to.
enum Chain {
    /// The first process that is no helper.
    App(SourceApp),
    /// `xdg-desktop-portal`.
    Portal,
    /// PID 1, `systemd`, or a process that cannot be read.
    Nothing,
}

/// Follows the parent chain from `start_pid` under `proc_root` to the app a
/// link came from, naming it with `find` when its own details do not.
fn walk_parents(proc_root: &Path, start_pid: u32, find: Option<&FindProgram<'_>>) -> Chain {
    let mut pid = start_pid;
    for _ in 0..MAX_HOPS {
        if pid <= 1 {
            break;
        }
        let Some(comm) = read_comm(proc_root, pid) else {
            break;
        };
        if comm_names(&comm, PORTAL) {
            return Chain::Portal;
        }
        if comm_names(&comm, "systemd") {
            break;
        }
        if SKIPPED
            .iter()
            .chain(OPENERS)
            .any(|name| comm_names(&comm, name))
        {
            match parent_pid(proc_root, pid) {
                Some(parent) => {
                    pid = parent;
                    continue;
                }
                None => break,
            }
        }
        return Chain::App(describe(proc_root, pid, comm, find));
    }
    Chain::Nothing
}

/// The app unit Wye itself runs in, unless it is Wye's own or an opener's
/// (`app-Hyprland-wye@1.service`, or a scope named after `xdg-open`): those
/// units belong to what forwarded the link, not to the app it came from.
fn own_scope(proc_root: &Path) -> Option<SourceApp> {
    let text = fs::read_to_string(proc_root.join("self").join("cgroup")).ok()?;
    let desktop_id = desktop_id_from_cgroup(&text)?;
    if desktop_id.as_str() == WYE_DESKTOP_ID || OPENERS.contains(&desktop_id.app_id()) {
        return None;
    }
    Some(SourceApp {
        desktop_id: Some(desktop_id),
        executable: None,
    })
}

/// Parses a systemd unit named after the desktop-launcher convention:
/// `app[-<launcher>]-<ApplicationID>-<RANDOM>.scope` or
/// `app[-<launcher>]-<ApplicationID>[@<RANDOM>].service`, where `-` inside
/// the application ID is escaped as `\x2d`.
///
/// Units that do not escape `-` are handled best effort: the first segment
/// is taken as the launcher and the rest as the ID.
#[must_use]
pub fn parse_app_unit(unit: &str) -> Option<DesktopId> {
    let body = if let Some(scope) = unit.strip_suffix(".scope") {
        scope.rsplit_once('-')?.0
    } else {
        let service = unit.strip_suffix(".service")?;
        service.split_once('@').map_or(service, |(name, _)| name)
    };
    let rest = body.strip_prefix("app-")?;
    let app_id = rest
        .split_once('-')
        .map_or(rest, |(_launcher, app_id)| app_id);
    DesktopId::new(unescape_unit(app_id)?).ok()
}

/// The source app for one process: its desktop ID and its executable's file
/// name. The ID is tried from the systemd scope, the entry GIO launched as
/// this process, the Flatpak sandbox, the Snap unit, any other GIO entry and,
/// with `find`, the program's desktop entry. Other GIO entries come after the
/// sandbox because a process inherits them: an app started in a terminal
/// carries the terminal's.
fn describe(proc_root: &Path, pid: u32, comm: String, find: Option<&FindProgram<'_>>) -> SourceApp {
    let dir = pid_dir(proc_root, pid);
    let cgroup = fs::read_to_string(dir.join("cgroup")).unwrap_or_default();
    let exe_path = fs::read_link(dir.join("exe")).ok();
    let desktop_id = desktop_id_from_cgroup(&cgroup)
        .or_else(|| match gio_entry(&dir.join("environ"), pid) {
            Some((id, true)) => Some(id),
            other => sandbox::flatpak_desktop_id(&dir)
                .or_else(|| sandbox::snap_desktop_id(&cgroup))
                .or(other.map(|(id, _)| id)),
        })
        .or_else(|| {
            find?(&ProcessProgram {
                exe: exe_path.clone(),
                argv: read_argv(&dir.join("cmdline")),
            })
        });
    let executable = exe_path
        .and_then(|target| {
            let name = target.file_name()?.to_string_lossy().into_owned();
            Some(name.trim_end_matches(" (deleted)").to_owned())
        })
        .filter(|name| !name.is_empty())
        .or(Some(comm));
    SourceApp {
        desktop_id,
        executable,
    }
}

/// The desktop ID of the innermost `app-…` unit in `<proc_root>/<pid>/cgroup`:
/// the unit a launcher put the process in. `None` when the process is gone,
/// or sits in no app unit (a timer, a login session).
#[must_use]
pub fn app_unit(proc_root: &Path, pid: u32) -> Option<DesktopId> {
    let cgroup = fs::read_to_string(pid_dir(proc_root, pid).join("cgroup")).ok()?;
    desktop_id_from_cgroup(&cgroup)
}

/// The unified-hierarchy (`0::`) cgroup path's innermost `app-…` unit.
fn desktop_id_from_cgroup(text: &str) -> Option<DesktopId> {
    cgroup_units(text)
        .filter(|unit| unit.starts_with("app-"))
        .find_map(parse_app_unit)
}

/// The units of the unified-hierarchy (`0::`) cgroup path, innermost first.
fn cgroup_units(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .find_map(|line| line.strip_prefix("0::"))
        .unwrap_or_default()
        .rsplit('/')
}

/// The file `path` (`/proc/<pid>/cmdline`) split at NUL; empty when it
/// cannot be read.
fn read_argv(path: &Path) -> Vec<String> {
    fs::read(path)
        .map(|bytes| {
            bytes
                .split(|byte| *byte == 0)
                .filter(|arg| !arg.is_empty())
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The desktop ID in `GIO_LAUNCHED_DESKTOP_FILE` of the environment file
/// `path`, and whether `GIO_LAUNCHED_DESKTOP_FILE_PID` says GIO launched that
/// entry as process `pid`; otherwise the variable may be inherited.
fn gio_entry(path: &Path, pid: u32) -> Option<(DesktopId, bool)> {
    let environ = fs::read(path).ok()?;
    let value = |name: &[u8]| {
        environ
            .split(|byte| *byte == 0)
            .find_map(|var| var.strip_prefix(name)?.strip_prefix(b"="))
            .map(String::from_utf8_lossy)
    };
    let file = PathBuf::from(value(b"GIO_LAUNCHED_DESKTOP_FILE")?.into_owned());
    let id = DesktopId::new(file.file_name()?.to_string_lossy().into_owned()).ok()?;
    let own = value(b"GIO_LAUNCHED_DESKTOP_FILE_PID").is_some_and(|own| own == pid.to_string());
    Some((id, own))
}

/// The kernel's command name of process `pid`.
fn read_comm(proc_root: &Path, pid: u32) -> Option<String> {
    let comm = fs::read_to_string(pid_dir(proc_root, pid).join("comm")).ok()?;
    Some(comm.trim_end_matches('\n').to_owned())
}

/// The parent PID from `stat`: the fourth field, counted after the last `)`
/// because the command name in parentheses may contain spaces and `)`.
fn parent_pid(proc_root: &Path, pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(pid_dir(proc_root, pid).join("stat")).ok()?;
    let (_, after_name) = stat.rsplit_once(')')?;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

/// The directory of process `pid` under `proc_root`.
fn pid_dir(proc_root: &Path, pid: u32) -> PathBuf {
    proc_root.join(pid.to_string())
}

/// True when `comm` is `program` as the kernel would record it: the name cut
/// to 15 bytes, or its NixOS-wrapped form. `makeWrapper` and
/// `makeBinaryWrapper` run the real program as `.NAME-wrapped`, so
/// `xdg-desktop-portal` shows up as `.xdg-desktop-po` and `kde-open` as
/// `.kde-open-wrapp`.
#[must_use]
pub fn comm_names(comm: &str, program: &str) -> bool {
    comm == truncate_comm(program) || comm == truncate_comm(&format!(".{program}-wrapped"))
}

/// A program name as the kernel's `comm` shows it.
fn truncate_comm(name: &str) -> &str {
    name.get(..COMM_LEN).unwrap_or(name)
}

/// Decodes systemd's `\xNN` unit-name escapes.
fn unescape_unit(escaped: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(escaped.len());
    let mut rest = escaped.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'\\' && tail.first() == Some(&b'x') {
            let digits = tail.get(1..3)?;
            if !digits.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            bytes.push(u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?);
            rest = tail.get(3..)?;
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests;
