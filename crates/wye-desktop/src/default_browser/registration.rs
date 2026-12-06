//! Taking and giving back the default browser (DEF-02, DEF-05): the one
//! transaction behind `MakeDefault`, `StopBeingDefault`, the "Also open local
//! HTML files" switch (DEF-07) and `wye default`, over `mimeapps.list`,
//! Plasma's `kdeglobals` and the state file. Blocking.

use std::path::Path;

use wye_core::DesktopId;

use self::sessions::release_sessions;
use super::draft::{Draft, ReleasePlan, Target, list_desktop, usable};
use super::resolver::Resolver;
use super::{DefaultBrowserError, HTML_TYPES, HTTP, HTTPS, MIMEAPPS, current_default, holder};
use crate::discovery::find_entry;
use crate::kdeglobals;
use crate::launch::WYE_DESKTOP_ID;
use crate::loop_guard::forwards_links;
use crate::state::{DefaultBrowserLists, State, StateError, StateLock};
use crate::xdg::XdgDirs;

mod sessions;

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
    /// The recorded browser lacks support for a type that needs a fresh default (DEF-05).
    #[error(
        "{0}, the default browser before Wye, is not associated with {1}; choose another in \
         your desktop's settings"
    )]
    PreviousUnsupported(DesktopId, String),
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
            Ok(()) if matches!(error, DefaultBrowserError::Rollback { .. }) => {}
            Ok(()) => lock.save(&before)?,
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
                if !matches!(error, DefaultBrowserError::Rollback { .. }) {
                    lock.save(before)?;
                }
                return Err(ChangeError::Plasma(error));
            }
        }
    }
    Err(ChangeError::Plasma(DefaultBrowserError::Io {
        path: kdeglobals::path(xdg),
        source: std::io::Error::other("the browser setting changed while Wye was taking over"),
    }))
}

/// DEF-07: Applies the HTML preference in the XDG session, returning whether
/// a MIME list changed. Enabling requires Wye to handle HTTPS. Disabling
/// releases HTML in every user list, leaving web handlers alone.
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
    let draft = if include_html {
        if holder(xdg, HTTPS, &wye).as_ref() != Some(&wye) {
            return Ok(false);
        }
        Draft::read(xdg)?.headed(&HTML_TYPES, &wye)
    } else {
        let previous = lock
            .load()
            .inspect_err(|error| tracing::warn!(%error, "no browser to give HTML files back to"))
            .ok()
            .and_then(|state| state.previous_default_browser)
            .filter(|id| usable(xdg, id, &wye));
        html_release_plan(xdg, &wye, previous.as_ref())?
    };
    let changed = draft.changes();
    draft.write()?;
    Ok(changed)
}

/// DEF-07: applies HTML cleanup in the XDG session with an optional saved
/// handler. Returns after updating the affected user lists.
///
/// # Errors
///
/// A MIME list cannot be read or updated.
#[cfg(test)]
pub(super) fn release_html(
    xdg: &XdgDirs,
    wye: &DesktopId,
    to: Option<&DesktopId>,
) -> Result<(), DefaultBrowserError> {
    html_release_plan(xdg, wye, to)?.write()
}

/// Plans HTML cleanup for the XDG session and other desktop lists. The
/// saved handler fills an affected type when it needs a fallback.
///
/// # Errors
///
/// A MIME list or directory cannot be read or inspected.
fn html_release_plan(
    xdg: &XdgDirs,
    wye: &DesktopId,
    to: Option<&DesktopId>,
) -> Result<Draft, DefaultBrowserError> {
    let files = Draft::read(xdg)?.with_inactive(xdg)?;
    let sessions = release_sessions(xdg)?;
    let bare = files.clone().released(&sessions, wye, false)?;
    let plan = ReleasePlan {
        files: &files,
        bare: &bare,
        sessions: &sessions,
        wye,
    };
    repair_html(&plan, bare.clone(), to)
}

/// Repairs opt-out gaps for each HTML type in `draft` against the real
/// sessions in `plan`, using the optional saved browser `previous`.
///
/// # Errors
///
/// A list cannot be read or inspected.
fn repair_html(
    plan: &ReleasePlan<'_>,
    draft: Draft,
    previous: Option<&DesktopId>,
) -> Result<Draft, DefaultBrowserError> {
    HTML_TYPES.iter().try_fold(draft, |draft, mime| {
        repair_html_type(plan, draft, mime, previous)
    })
}

/// Preserves existing HTML handlers for `mime` in the planned sessions.
/// Returns the draft with each safe repair to `previous` applied, if supplied.
///
/// # Errors
///
/// A list cannot be read or inspected.
fn repair_html_type(
    plan: &ReleasePlan<'_>,
    mut draft: Draft,
    mime: &str,
    previous: Option<&DesktopId>,
) -> Result<Draft, DefaultBrowserError> {
    for session in plan.sessions {
        if let Some((id, _)) = plan.winner(&draft, session, mime)
            && id == *plan.wye
        {
            tracing::warn!(%mime, desktop = ?session.current_desktops, "a managed list still assigns HTML to Wye");
        }
    }
    let Some(previous) = previous else {
        return Ok(draft);
    };
    for session in plan.sessions {
        if plan.winner(&draft, session, mime).is_some()
            || Resolver::new(&draft, session)
                .associated(mime, previous)
                .is_none()
        {
            continue;
        }
        let Some((id, Some(source))) = plan.winner(plan.files, session, mime) else {
            continue;
        };
        if id != *plan.wye {
            continue;
        }
        let mut targets: Vec<_> = plan
            .sessions
            .iter()
            .filter_map(|session| {
                let (handler, _) = plan.winner(&draft, session, mime)?;
                Some(Target::keep(session, handler))
            })
            .collect();
        targets.push(Target {
            session,
            handler: previous.clone(),
            write: true,
            preferred: Some(source),
        });
        match plan.solve(draft.clone(), mime, &targets) {
            Ok(Some(candidate)) => draft = candidate,
            Ok(None) => {}
            Err(error @ DefaultBrowserError::Managed { .. }) => {
                tracing::warn!(%error, %mime, "leaving managed HTML associations in place");
            }
            Err(error) => return Err(error),
        }
    }
    Ok(draft)
}

/// Finds the lower HTML handler for `mime` in each real session. If a
/// system list still hands it to Wye, `draft` needs a safe user override.
///
/// # Errors
///
/// A managed registration has no safe writable override.
fn unset_html(
    plan: &ReleasePlan<'_>,
    draft: Draft,
    mime: &str,
) -> Result<Draft, DefaultBrowserError> {
    let mut targets = Vec::new();
    let mut managed = None;
    for session in plan.sessions {
        let Some((handler, path)) = plan.offer(plan.bare, session, mime) else {
            continue;
        };
        if handler != *plan.wye {
            targets.push(Target::keep(session, handler));
            continue;
        }
        let resolver = Resolver::new(plan.bare, session);
        let Some((handler, _)) = resolver.winner(mime, |id, _| {
            id != plan.wye && resolver.fallback(mime, id).is_some()
        }) else {
            return Err(DefaultBrowserError::Managed { path });
        };
        let preferred = plan.bare.user_path(&path);
        managed = managed.or(Some(path));
        targets.push(Target {
            session,
            handler,
            write: true,
            preferred,
        });
    }
    match managed {
        Some(path) => plan
            .solve(draft, mime, &targets)?
            .ok_or(DefaultBrowserError::Managed { path }),
        None => Ok(draft),
    }
}

/// DEF-05: takes Wye out of every registration it still holds, in
/// `mimeapps.list` (web links, HTML files and their associations) and
/// `kdeglobals`, in any session, leaving what the user changed since. The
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
/// A previous-browser error when a link type would be left without a
/// browser, [`ChangeError::Plasma`] when Plasma's setting names Wye and cannot
/// be restored (nothing is changed in either case),
/// [`ChangeError::State`] and
/// [`ChangeError::Files`] when a file cannot be read or written.
pub fn stop_being_default(xdg: &XdgDirs, state_path: &Path) -> Result<Released, ChangeError> {
    let wye = wye_id()?;
    let lock = StateLock::acquire(state_path)?;
    let before = lock.load()?;
    let files = release_plan(xdg, &wye, &before)?;
    let plasma_held = kdeglobals::held(xdg, &wye)
        .map_err(ChangeError::Plasma)?
        .is_some();
    if !files.changes() && !plasma_held {
        return Ok(Released::NotDefault {
            current: current_default(xdg),
        });
    }
    files.prepare()?.commit_then(|| {
        kdeglobals::restore_browser(xdg, &wye, before.previous_kdeglobals_browser.as_deref())
            .map_err(ChangeError::Plasma)
    })?;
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

/// Drafts hand-back in every session, repairing only types Wye held or that
/// cleanup would expose on Wye. The record supplies the previous choice.
///
/// # Errors
///
/// A file cannot be read or a type has no suitable replacement.
fn release_plan(xdg: &XdgDirs, wye: &DesktopId, record: &State) -> Result<Draft, ChangeError> {
    let files = Draft::read(xdg)?.with_inactive(xdg)?;
    let sessions = release_sessions(xdg)?;
    let bare = files.clone().released(&sessions, wye, true)?;
    let plan = ReleasePlan {
        files: &files,
        bare: &bare,
        sessions: &sessions,
        wye,
    };
    let draft = [HTTP, HTTPS]
        .into_iter()
        .try_fold(bare.clone(), |draft, mime| {
            repair_web(&plan, draft, mime, record)
        })?;
    Ok(HTML_TYPES
        .into_iter()
        .try_fold(draft, |draft, mime| unset_html(&plan, draft, mime))?)
}

/// Gives `mime` back across all sessions in `plan` using the saved `record`.
/// Chooses handlers from the unmodified cleanup before placing fallback writes
/// into `draft`, so a write cannot influence another session's target.
///
/// # Errors
///
/// A required fallback is unavailable, or a target file cannot be updated.
fn repair_web(
    plan: &ReleasePlan<'_>,
    draft: Draft,
    mime: &str,
    record: &State,
) -> Result<Draft, ChangeError> {
    let targets: Vec<_> = plan
        .sessions
        .iter()
        .filter_map(|session| web_target(plan, session, mime, record).transpose())
        .collect::<Result<_, _>>()?;
    plan.solve(draft, mime, &targets)?.ok_or_else(|| {
        DefaultBrowserError::Io {
            path: plan.sessions[0].config_home.join(MIMEAPPS),
            source: std::io::Error::other(format!(
                "restoring {mime} here would change another desktop's default"
            )),
        }
        .into()
    })
}

/// Determines what `mime` should open after cleanup in `session`. The
/// legacy `record` can replace an inherited choice in this session only.
/// Returns no constraint when Wye never held the type and it has no default.
///
/// # Errors
///
/// No browser can take back a web type Wye held.
fn web_target<'a>(
    plan: &ReleasePlan<'a>,
    session: &'a XdgDirs,
    mime: &str,
    record: &State,
) -> Result<Option<Target<'a>>, ChangeError> {
    let original = plan.winner(plan.files, session, mime);
    if let Some((handler, _)) = &original
        && handler != plan.wye
    {
        return Ok(Some(Target::keep(session, handler.clone())));
    }
    let bare = plan.winner(plan.bare, session, mime);
    if original.is_none() && bare.is_none() {
        return Ok(None);
    }
    let handler = web_replacement(plan, session, mime, record, bare.as_ref())?;
    let write = bare.as_ref().is_none_or(|(id, _)| *id != handler);
    let preferred = original
        .and_then(|(_, path)| path)
        .filter(|path| list_desktop(path).is_some())
        .or_else(|| bare.and_then(|(_, path)| path));
    Ok(Some(Target {
        session,
        handler,
        write,
        preferred,
    }))
}

/// Chooses a browser for `mime` in `session`, starting from the cleaned
/// winner `bare` and using the saved `record` where `plan` needs a fallback.
///
/// # Errors
///
/// The lists and the saved record have no usable browser for the type.
fn web_replacement(
    plan: &ReleasePlan<'_>,
    session: &XdgDirs,
    mime: &str,
    record: &State,
    bare: Option<&(DesktopId, Option<&Path>)>,
) -> Result<DesktopId, ChangeError> {
    let previous = record.previous_default_browser.as_ref();
    let resolver = Resolver::new(plan.bare, session);
    let previous_usable = |id: &DesktopId| {
        id != plan.wye
            && resolver
                .fallback(mime, id)
                .is_some_and(|entry| !forwards_links(&entry))
    };
    let known = previous.filter(|id| previous_usable(id));
    let legacy = record.default_browser_lists == DefaultBrowserLists::Legacy
        && plan
            .winner(plan.files, session, HTTPS)
            .is_some_and(|(id, _)| id == *plan.wye)
        && known.is_some_and(|known| {
            plan.winner(plan.bare, session, HTTPS)
                .is_some_and(|(id, own)| own.is_none() && id != *known)
        });
    if let Some((handler, own)) = bare
        && usable(session, handler, plan.wye)
    {
        return Ok(known
            .filter(|_| legacy && own.is_none())
            .unwrap_or(handler)
            .clone());
    }
    let forwarder = bare.is_some_and(|(id, _)| id != plan.wye);
    let listed = || {
        resolver
            .winner(mime, |id, entry| {
                id != plan.wye && entry.is_some_and(|entry| !forwards_links(entry))
            })
            .map(|(id, _)| id)
    };
    let remembered = || known.cloned();
    let fallback = if forwarder {
        listed().or_else(remembered)
    } else {
        remembered().or_else(listed)
    };
    fallback
        .or_else(|| {
            let original = Resolver::new(plan.files, session);
            [HTTPS, HTTP].iter().find_map(|other| {
                original
                    .winner(other, |id, _| previous_usable(id))
                    .map(|(id, _)| id)
            })
        })
        .ok_or_else(|| unrestorable(session, plan.wye, previous, mime))
}

/// Explains why no browser can take `mime` back from `wye` in `xdg`,
/// distinguishing an absent, missing, forwarding or unsupported record.
fn unrestorable(
    xdg: &XdgDirs,
    wye: &DesktopId,
    previous: Option<&DesktopId>,
    mime: &str,
) -> ChangeError {
    match previous {
        Some(id) if id != wye => match find_entry(xdg, id) {
            None => ChangeError::PreviousGone(id.clone()),
            Some(entry) if forwards_links(&entry) => ChangeError::PreviousForwards(id.clone()),
            Some(_) => ChangeError::PreviousUnsupported(id.clone(), mime.to_owned()),
        },
        _ => ChangeError::NoPrevious,
    }
}

#[cfg(test)]
mod tests;
