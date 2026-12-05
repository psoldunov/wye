//! Taking and giving back the default browser (DEF-02, DEF-05): the one
//! transaction behind `MakeDefault`, `StopBeingDefault`, the "Also open local
//! HTML files" switch (DEF-07) and `wye default`, over `mimeapps.list`,
//! Plasma's `kdeglobals` and the state file. Blocking.

use std::collections::BTreeSet;
use std::path::Path;

use wye_core::DesktopId;

use super::draft::{Draft, list_desktop, usable};
use super::{
    DefaultBrowserError, HTML_TYPES, HTTP, HTTPS, current_default, first_listed, holder, set_types,
};
use crate::discovery::find_entry;
use crate::kdeglobals;
use crate::launch::WYE_DESKTOP_ID;
use crate::loop_guard::forwards_links;
use crate::state::{DefaultBrowserLists, State, StateError, StateLock};
use crate::xdg::XdgDirs;

/// The default-browser registration as the desktop sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    /// Web links go to Wye.
    pub is_default: bool,
    /// The first known non-Wye app among HTTPS, HTTP, and Plasma, in that order.
    pub current: Option<DesktopId>,
    /// The MIME default for HTTP links.
    pub http: Option<DesktopId>,
    /// The MIME default for HTTPS links.
    pub https: Option<DesktopId>,
    /// Plasma's explicit choice, when it has one in this session.
    pub plasma: Option<PlasmaBrowser>,
}

/// What Plasma's explicit browser setting identifies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlasmaBrowser {
    /// A desktop ID, either configured directly or resolved from a command.
    App(DesktopId),
    /// An override with no identifiable desktop app.
    Unknown,
}

/// Why the default browser could not be taken or given back.
#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    /// Wye's own desktop entry cannot be found.
    #[error(
        "Wye's desktop entry ({WYE_DESKTOP_ID}) is not installed, so links sent to Wye would \
         fail; install Wye first"
    )]
    NotInstalled,
    /// No browser to give links back to was recorded.
    #[error(
        "Wye does not remember which browser was the default before it; choose one in your \
         desktop's settings"
    )]
    NoPrevious,
    /// The recorded browser is no longer installed.
    #[error(
        "{0}, the default browser before Wye, is no longer installed; choose another in your \
         desktop's settings"
    )]
    PreviousGone(DesktopId),
    /// The recorded browser would send links back to Wye (DEF-06).
    #[error(
        "{0}, the default browser before Wye, sends links back to the default browser; choose \
         another in your desktop's settings"
    )]
    PreviousForwards(DesktopId),
    /// A desktop file could not be changed.
    #[error(transparent)]
    Files(#[from] DefaultBrowserError),
    /// Plasma's own setting, which names another app or Wye, could not be
    /// changed.
    #[error(
        "cannot change Plasma's default browser ({key} in the [General] group of kdeglobals): {0}",
        key = kdeglobals::BROWSER_KEY
    )]
    Plasma(DefaultBrowserError),
    /// The state file, which records how to undo the change, cannot be used.
    #[error(transparent)]
    State(#[from] StateError),
}

/// Explains how to change the managed MIME file at `path` to take or give
/// back the default browser, according to `making_default` (DEF-02, DEF-05).
#[must_use]
pub fn managed_mimeapps_message(path: &Path, making_default: bool) -> String {
    let browser = if making_default {
        WYE_DESKTOP_ID
    } else {
        "your preferred browser"
    };
    let instructions = if making_default {
        format!(
            "Set {browser} as the handler for x-scheme-handler/http and x-scheme-handler/https there."
        )
    } else {
        format!(
            "Set {browser} as the handler for x-scheme-handler/http and x-scheme-handler/https wherever Wye handles them there. Remove Wye from the text/html and application/xhtml+xml defaults and Added Associations if listed."
        )
    };
    format!(
        "{} is managed by another tool (for example home-manager's xdg.mimeApps), so \
         Wye cannot change it. {instructions}",
        path.display()
    )
}

/// What [`stop_being_default`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Released {
    /// Wye handled nothing, so nothing changed. `current` is the default
    /// browser.
    NotDefault { current: Option<DesktopId> },
    /// Wye's registrations are gone; `browser` handles `https` links now.
    Restored { browser: Option<DesktopId> },
}

/// Who handles web links (DEF-03, ONB-10): Wye is the default when
/// `mimeapps.list` hands both `http` and `https` to `wye` (apps removed since
/// do not count) and, on KDE, Plasma's own setting (DEF-02) names nothing
/// else. Returns each handler in `xdg` separately. A Plasma command is
/// attributed to a desktop app only when the derived ID is installed.
#[must_use]
pub fn registration(xdg: &XdgDirs, wye: &DesktopId) -> Registration {
    let http = holder(xdg, HTTP, wye);
    let https = holder(xdg, HTTPS, wye);
    let plasma = kdeglobals::is_kde(xdg)
        .then(|| kdeglobals::browser(xdg))
        .flatten()
        .and_then(|value| {
            named_app(&value)
                .filter(|id| id == wye || find_entry(xdg, id).is_some())
                .map(PlasmaBrowser::App)
                .or_else(|| value.starts_with('!').then_some(PlasmaBrowser::Unknown))
        });
    let plasma_app = match &plasma {
        Some(PlasmaBrowser::App(id)) => Some(id),
        _ => None,
    };
    let current = [https.as_ref(), http.as_ref(), plasma_app]
        .into_iter()
        .flatten()
        .find(|id| *id != wye)
        .cloned();
    Registration {
        is_default: http.as_ref() == Some(wye)
            && https.as_ref() == Some(wye)
            && (plasma.is_none() || plasma_app == Some(wye)),
        current,
        http,
        https,
        plasma,
    }
}

/// The app a `BrowserApplication` `value` names: the desktop entry, or for
/// the `!command` form the program the command starts (`!/usr/bin/firefox -P`
/// is `firefox.desktop`). `None` when neither gives a desktop ID.
fn named_app(value: &str) -> Option<DesktopId> {
    let Some(command) = value.strip_prefix('!') else {
        return DesktopId::new(value).ok();
    };
    let program = command.split_whitespace().next()?;
    DesktopId::new(program.rsplit('/').next()?).ok()
}

/// True when `mimeapps.list` hands `http` or `https` links to `wye`.
#[must_use]
pub fn holds_web(xdg: &XdgDirs, wye: &DesktopId) -> bool {
    [HTTP, HTTPS]
        .into_iter()
        .any(|mime| holder(xdg, mime, wye).as_ref() == Some(wye))
}

/// True when `id` may be remembered as the browser to give links back to:
/// not `wye`, and not an app that forwards links to the default browser,
/// which would be Wye again (DEF-06).
#[must_use]
pub fn rememberable(xdg: &XdgDirs, id: &DesktopId, wye: &DesktopId) -> bool {
    id != wye && find_entry(xdg, id).is_none_or(|entry| !forwards_links(&entry))
}

/// Wye's desktop ID.
///
/// # Errors
///
/// [`ChangeError::NotInstalled`] when the built-in ID is invalid (a bug).
fn wye_id() -> Result<DesktopId, ChangeError> {
    DesktopId::new(WYE_DESKTOP_ID).map_err(|_| ChangeError::NotInstalled)
}

/// DEF-02: Wye handles `http` and `https` (and HTML files when
/// `include_html`, DEF-07) in `mimeapps.list`, and in Plasma's own setting on
/// KDE. What it replaces is saved to the state file at `state_path` first,
/// under that file's lock, so a change that fails or is cut short can still
/// be undone (DEF-05); the record is put back when a managed file or Plasma's
/// setting stops the change before `mimeapps.list` is written. The app the
/// user chose to keep (ONB-11) is forgotten only once Wye is registered. With
/// `include_html` off, HTML files Wye still claims from an earlier "on" go
/// back (DEF-07). When a managed `kdeglobals` names no browser, KDE apps
/// follow `mimeapps.list`.
///
/// # Errors
///
/// [`ChangeError::NotInstalled`] without Wye's desktop entry,
/// [`ChangeError::State`] when the state file cannot be read or written,
/// [`ChangeError::Plasma`] when `kdeglobals` names another app and cannot be
/// changed, [`ChangeError::Files`] when `mimeapps.list` cannot be changed.
pub fn make_default(
    xdg: &XdgDirs,
    state_path: &Path,
    include_html: bool,
) -> Result<(), ChangeError> {
    make_default_with(xdg, state_path, || Ok(include_html))
}

/// Registers Wye in the XDG session, reading the HTML preference through
/// the supplied callback under the shared lock for the state file (DEF-07,
/// SET-06). Returns after saving the undo record and applying the registration.
///
/// # Errors
///
/// The settings callback, state access, or desktop registration may fail.
pub fn make_default_with<E: From<ChangeError>>(
    xdg: &XdgDirs,
    state_path: &Path,
    include_html: impl FnOnce() -> Result<bool, E>,
) -> Result<(), E> {
    let wye = wye_id()?;
    if find_entry(xdg, &wye).is_none() {
        return Err(ChangeError::NotInstalled.into());
    }
    let lock = StateLock::acquire(state_path).map_err(ChangeError::from)?;
    let include_html = include_html()?;
    make_default_locked(xdg, &lock, &wye, include_html)?;
    Ok(())
}

/// Registers Wye in the XDG session with the supplied HTML preference while
/// holding the state-file lock, saving the previous browser before writing.
///
/// # Errors
///
/// The registration cannot be planned, written, or saved to state.
fn make_default_locked(
    xdg: &XdgDirs,
    lock: &StateLock,
    wye: &DesktopId,
    include_html: bool,
) -> Result<(), ChangeError> {
    let before = lock.load()?;
    let previous = current_default(xdg).filter(|id| rememberable(xdg, id, wye));
    let web = State {
        previous_default_browser: previous
            .clone()
            .or_else(|| before.previous_default_browser.clone()),
        default_browser_lists: if previous.is_some() || before.previous_default_browser.is_none() {
            DefaultBrowserLists::Preserved
        } else {
            before.default_browser_lists
        },
        ..before.clone()
    };
    let mime = if include_html {
        Draft::read(xdg)?.headed(&[HTTP, HTTPS, HTML_TYPES[0], HTML_TYPES[1]], wye)
    } else {
        let previous = web
            .previous_default_browser
            .as_ref()
            .filter(|id| usable(xdg, id, wye));
        html_release_plan(xdg, wye, previous)?.headed(&[HTTP, HTTPS], wye)
    };
    let staged = mime.prepare()?;
    let (record, plasma) = register_plasma(xdg, wye, lock, &before, &web)?;
    if let Err(error) = staged.commit() {
        let restored = match plasma {
            kdeglobals::Plan::Keep => Ok(()),
            kdeglobals::Plan::Set { previous } => {
                kdeglobals::restore_browser(xdg, wye, previous.as_deref())
            }
        };
        match restored {
            Err(undo) => {
                return Err(ChangeError::Plasma(DefaultBrowserError::Io {
                    path: kdeglobals::path(xdg),
                    source: std::io::Error::other(format!(
                        "{error}; Plasma's browser could not be rolled back: {undo}"
                    )),
                }));
            }
            Ok(()) if matches!(error, DefaultBrowserError::Managed { .. }) => lock.save(&before)?,
            Ok(()) => {}
        }
        return Err(ChangeError::Files(error));
    }
    lock.save(&State {
        kept_default: None,
        ..record
    })?;
    Ok(())
}

/// Records the browser `wye` replaces in `xdg` before applying the Plasma
/// plan. Saves under `lock`, starting from the `web` record. When the observed
/// key changes, restores `before` and retries with the new setting once.
/// Returns the saved record and the plan that was applied.
///
/// # Errors
///
/// A conflicting managed or repeatedly changing Plasma setting, or a failure
/// reading or writing Plasma or state files.
fn register_plasma(
    xdg: &XdgDirs,
    wye: &DesktopId,
    lock: &StateLock,
    before: &State,
    web: &State,
) -> Result<(State, kdeglobals::Plan), ChangeError> {
    for _ in 0..2 {
        let plan = kdeglobals::preview(xdg, wye).map_err(ChangeError::Plasma)?;
        let record = State {
            previous_kdeglobals_browser: match &plan {
                kdeglobals::Plan::Set { previous } => previous.clone(),
                kdeglobals::Plan::Keep => before.previous_kdeglobals_browser.clone(),
            },
            ..web.clone()
        };
        lock.save(&record)?;
        match kdeglobals::apply(xdg, wye, &plan) {
            Ok(true) => return Ok((record, plan)),
            Ok(false) => lock.save(before)?,
            Err(error) => {
                lock.save(before)?;
                return Err(ChangeError::Plasma(error));
            }
        }
    }
    Err(ChangeError::Plasma(DefaultBrowserError::Io {
        path: kdeglobals::path(xdg),
        source: std::io::Error::other("the browser setting changed while Wye was taking over"),
    }))
}

/// DEF-07: Applies the HTML preference in the XDG session under the state
/// lock. Enabling registers only when Wye handles HTTPS. Disabling releases
/// the HTML types in every user list, even if another browser took HTTPS.
/// Returns whether Wye handled HTTPS or an HTML registration was removed.
///
/// # Errors
///
/// The state file cannot be locked or a MIME file cannot be read or written.
pub fn follow_html(
    xdg: &XdgDirs,
    state_path: &Path,
    include_html: bool,
) -> Result<bool, ChangeError> {
    let wye = wye_id()?;
    let lock = StateLock::acquire(state_path)?;
    let holds_https = holder(xdg, HTTPS, &wye).as_ref() == Some(&wye);
    if include_html {
        if holds_https {
            set_types(xdg, &wye, &HTML_TYPES)?;
        }
        Ok(holds_https)
    } else {
        let previous = lock
            .load()
            .inspect_err(|error| tracing::warn!(%error, "no browser to give HTML files back to"))
            .ok()
            .and_then(|state| state.previous_default_browser)
            .filter(|id| usable(xdg, id, &wye));
        Ok(release_html(xdg, &wye, previous.as_ref())? || holds_https)
    }
}

/// DEF-07: applies the HTML cleanup draft in the XDG session with an
/// optional saved handler. Returns whether a user MIME list was changed.
///
/// # Errors
///
/// A MIME list cannot be read or updated.
pub(super) fn release_html(
    xdg: &XdgDirs,
    wye: &DesktopId,
    to: Option<&DesktopId>,
) -> Result<bool, DefaultBrowserError> {
    let plan = html_release_plan(xdg, wye, to)?;
    let changed = plan.changes();
    plan.write()?;
    Ok(changed)
}

/// Plans HTML cleanup for the XDG session and other user desktop lists. The
/// optional saved handler fills an affected default only if no usable
/// inherited handler can take that MIME type.
///
/// # Errors
///
/// A user MIME list or directory cannot be read.
fn html_release_plan(
    xdg: &XdgDirs,
    wye: &DesktopId,
    to: Option<&DesktopId>,
) -> Result<Draft, DefaultBrowserError> {
    let (files, inactive) = Draft::read(xdg)?.with_inactive(xdg)?;
    let bare = files.clone().released(xdg, wye, false);
    let Some(to) = to else {
        return Ok(bare);
    };
    if !bare.changes() {
        return Ok(bare);
    }
    let desktops = html_release_desktops(xdg, inactive)?;
    let sessions: Vec<_> = desktops
        .into_iter()
        .map(|desktop| XdgDirs {
            current_desktops: vec![desktop],
            ..xdg.clone()
        })
        .collect();
    let mut updated = bare.clone();
    let installed = |id: &DesktopId| id == wye || find_entry(xdg, id).is_some();
    for session in std::iter::once(xdg).chain(&sessions) {
        for mime in HTML_TYPES {
            let Some((_, Some(source))) = files
                .resolve(session, mime, installed)
                .filter(|(id, _)| id == wye)
            else {
                continue;
            };
            let has_choice = |session: &XdgDirs| {
                bare.resolve(session, mime, |id| usable(session, id, wye))
                    .is_some()
            };
            let pins_other_session = list_desktop(source).is_none()
                && std::iter::once(xdg).chain(&sessions).any(has_choice);
            if !has_choice(session) && !pins_other_session {
                updated = updated.headed_at(mime, to, Some(source));
            }
        }
    }
    Ok(updated)
}

/// Finds the desktops whose MIME choices might be shadowed by a fallback in
/// a generic user file, including desktops with only system lists in the XDG
/// paths. The inactive user lists supply their desktop names directly.
///
/// # Errors
///
/// A system MIME directory cannot be inspected.
fn html_release_desktops(
    xdg: &XdgDirs,
    inactive: Vec<(String, std::path::PathBuf)>,
) -> Result<BTreeSet<String>, DefaultBrowserError> {
    let mut desktops: BTreeSet<_> = inactive.into_iter().map(|(desktop, _)| desktop).collect();
    desktops.extend(
        xdg.current_desktops
            .iter()
            .map(|desktop| desktop.to_lowercase()),
    );
    for dir in xdg
        .config_dirs
        .iter()
        .cloned()
        .chain(xdg.applications_dirs())
    {
        let failed = |source| DefaultBrowserError::Io {
            path: dir.clone(),
            source,
        };
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(error)),
        };
        for entry in entries {
            if let Some(desktop) = list_desktop(&entry.map_err(failed)?.path()) {
                desktops.insert(desktop.to_owned());
            }
        }
    }
    Ok(desktops)
}

/// DEF-05: takes Wye out of every registration it still holds, in
/// `mimeapps.list` (web links, HTML files and their associations) and
/// `kdeglobals`, in any session, leaving what the user changed since. Plasma's
/// setting goes back first. The
/// apps listed after Wye, in the same file or a lower one, take over again;
/// the browser recorded in the state file at `state_path` is written in only
/// where a link type would otherwise stay on Wye or go without a browser, or
/// where an earlier Wye replaced the user's list. The record is dropped only
/// once the files are restored, and the browser now handling links is
/// recorded as kept: the user chose this, so it is no takeover to warn about
/// (ONB-11).
///
/// # Errors
///
/// [`ChangeError::NoPrevious`], [`ChangeError::PreviousGone`] or
/// [`ChangeError::PreviousForwards`] when a link type would be left without a
/// browser, [`ChangeError::Plasma`] when Plasma's setting names Wye and cannot
/// be restored (nothing is changed in either case),
/// [`ChangeError::State`] and
/// [`ChangeError::Files`] when a file cannot be read or written.
pub fn stop_being_default(xdg: &XdgDirs, state_path: &Path) -> Result<Released, ChangeError> {
    let wye = wye_id()?;
    let lock = StateLock::acquire(state_path)?;
    let before = lock.load()?;
    let held: Vec<&str> = [HTTP, HTTPS]
        .into_iter()
        .filter(|mime| holder(xdg, mime, &wye).as_ref() == Some(&wye))
        .collect();
    let files = release_plan(xdg, &wye, &held, &before)?;
    let plasma_held = kdeglobals::held(xdg, &wye)
        .map_err(ChangeError::Plasma)?
        .is_some();
    if held.is_empty() && !files.changes() && !plasma_held {
        return Ok(Released::NotDefault {
            current: current_default(xdg),
        });
    }
    let staged = files.prepare()?;
    if plasma_held {
        kdeglobals::restore_browser(xdg, &wye, before.previous_kdeglobals_browser.as_deref())
            .map_err(ChangeError::Plasma)?;
    }
    if let Err(error) = staged.commit() {
        if plasma_held {
            return Err(ChangeError::Files(DefaultBrowserError::Io {
                path: kdeglobals::path(xdg),
                source: std::io::Error::other(format!(
                    "Plasma's browser was released, but MIME registration failed: {error}"
                )),
            }));
        }
        return Err(error.into());
    }
    let browser = current_default(xdg);
    lock.save(&State {
        previous_default_browser: None,
        default_browser_lists: DefaultBrowserLists::Legacy,
        previous_kdeglobals_browser: None,
        kept_default: browser.clone(),
        ..before
    })?;
    Ok(Released::Restored { browser })
}

/// The draft for releasing `wye` in the active `xdg` session, where Wye
/// currently controls `held`, and in the user's inactive desktop lists.
/// `record` supplies the previous choice when a list needs a fallback.
///
/// # Errors
///
/// As [`fallback`], and [`ChangeError::Files`] when a file cannot be read.
fn release_plan(
    xdg: &XdgDirs,
    wye: &DesktopId,
    held: &[&str],
    record: &State,
) -> Result<Draft, ChangeError> {
    let (files, inactive) = Draft::read(xdg)?.with_inactive(xdg)?;
    let bare = files.clone().released(xdg, wye, true);
    let mut next = repair_session(xdg, wye, bare, held, record, None)?;
    let accept = |id: &DesktopId| id == wye || find_entry(xdg, id).is_some();
    for (desktop, path) in inactive {
        let session = XdgDirs {
            current_desktops: vec![desktop],
            ..xdg.clone()
        };
        let held: Vec<_> = [HTTP, HTTPS]
            .into_iter()
            .filter(|mime| {
                files
                    .resolve(&session, mime, accept)
                    .is_some_and(|(id, own)| id == *wye && own == Some(path.as_path()))
            })
            .collect();
        next = repair_session(&session, wye, next, &held, record, Some(&path))?;
    }
    Ok(next)
}

/// Repair any link type in `held` that cannot safely be given back after
/// removing `wye` in the `xdg` session. Use the saved `record` when needed.
/// In an inactive session, write fallbacks only to its `desktop_list`.
///
/// # Errors
///
/// As [`fallback`] when there is no suitable browser.
fn repair_session(
    xdg: &XdgDirs,
    wye: &DesktopId,
    mut draft: Draft,
    held: &[&str],
    record: &State,
    desktop_list: Option<&Path>,
) -> Result<Draft, ChangeError> {
    let previous = record.previous_default_browser.as_ref();
    let accept = |id: &DesktopId| id == wye || find_entry(xdg, id).is_some();
    let legacy = record.default_browser_lists == DefaultBrowserLists::Legacy
        && held.contains(&HTTPS)
        && previous
            .filter(|id| usable(xdg, id, wye))
            .is_some_and(|known| {
                draft
                    .resolve(xdg, HTTPS, accept)
                    .is_some_and(|(id, own)| own.is_none() && id != *known)
            });
    for mime in held {
        let winner = draft.resolve(xdg, mime, accept);
        if let Some(to) = fallback(xdg, wye, &draft, mime, previous, legacy, winner.as_ref())? {
            let path = desktop_list
                .or_else(|| winner.and_then(|(_, path)| path))
                .map(Path::to_owned);
            draft = draft.headed_at(mime, &to, path.as_deref());
        }
    }
    Ok(draft)
}

/// For `mime`, a browser in the `xdg` session to put first if `winner` from
/// the `draft` is missing, `wye`, or a forwarder. `previous` supplies a
/// fallback. A `legacy` record may restore a choice overwritten by Wye 1.1.2
/// (DEF-05).
///
/// # Errors
///
/// [`ChangeError::NoPrevious`], [`ChangeError::PreviousGone`] or
/// [`ChangeError::PreviousForwards`] when there is no suitable browser.
fn fallback(
    xdg: &XdgDirs,
    wye: &DesktopId,
    draft: &Draft,
    mime: &str,
    previous: Option<&DesktopId>,
    legacy: bool,
    winner: Option<&(DesktopId, Option<&Path>)>,
) -> Result<Option<DesktopId>, ChangeError> {
    let usable = |id: &DesktopId| usable(xdg, id, wye);
    let known = previous.filter(|id| usable(id));
    if let Some((id, own)) = winner
        && usable(id)
    {
        return Ok(known.filter(|_| legacy && own.is_none()).cloned());
    }
    let successor = winner
        .filter(|(id, _)| id != wye)
        .and_then(|_| draft.resolve(xdg, mime, usable))
        .map(|(id, _)| id);
    successor
        .or_else(|| known.cloned())
        .or_else(|| {
            [mime, HTTPS, HTTP]
                .iter()
                .find_map(|mime| first_listed(xdg, mime, usable))
        })
        .map(Some)
        .ok_or_else(|| unrestorable(xdg, wye, previous))
}

/// Why `previous` cannot take links back.
fn unrestorable(xdg: &XdgDirs, wye: &DesktopId, previous: Option<&DesktopId>) -> ChangeError {
    match previous {
        Some(id) if find_entry(xdg, id).is_none() => ChangeError::PreviousGone(id.clone()),
        Some(id) if id != wye => ChangeError::PreviousForwards(id.clone()),
        _ => ChangeError::NoPrevious,
    }
}

#[cfg(test)]
mod tests;
