//! The user's own `mimeapps.list` files, edited in memory and written back
//! together (DEF-02, DEF-05, DEF-07): every file is checked before any is
//! written, so a managed file fails the whole change instead of leaving it
//! half applied.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::{fs, io};

use rustix::fs::{Access, AtFlags, CWD, accessat};
use rustix::io::Errno;
use wye_core::DesktopId;

use super::{
    DEFAULTS_GROUP, DefaultBrowserError, HTML_TYPES, HTTP, HTTPS, MIMEAPPS, added, ensure_writable,
    listed_in, lookup_files, read_existing, set_keys, set_keys_in,
};
use crate::discovery::find_entry;
use crate::entry::DesktopEntry;
use crate::launch::WYE_DESKTOP_ID;
use crate::xdg::XdgDirs;
use crate::{atomic, loop_guard};

/// One of the user's files: what it holds on disk and what it should hold.
#[derive(Debug, Clone)]
struct UserFile {
    path: PathBuf,
    before: Option<String>,
    after: String,
}

impl UserFile {
    /// Checks that this file still matches the expected text or absence and is writable.
    ///
    /// # Errors
    ///
    /// The file is managed, changed since it was read, or cannot be inspected.
    fn check(&self, expected: Option<&str>) -> Result<(), DefaultBrowserError> {
        ensure_writable(&self.path)?;
        if read_existing(&self.path)?.as_deref() != expected {
            return Err(self.io_error(io::Error::other(
                "the file changed during registration; try again",
            )));
        }
        Ok(())
    }

    /// Returns an update failure at this file's path for the supplied error.
    fn io_error(&self, source: io::Error) -> DefaultBrowserError {
        DefaultBrowserError::update(&self.path, source)
    }

    /// Reverts this replacement if it still contains the data we wrote.
    ///
    /// # Errors
    ///
    /// The file changed again or could not be restored.
    fn rollback(&self) -> Result<(), DefaultBrowserError> {
        let staged = self
            .before
            .as_ref()
            .map(|before| atomic::stage(&self.path, before.as_bytes(), Some(&self.path)))
            .transpose()
            .map_err(|error| self.io_error(error))?;
        self.check(Some(&self.after))?;
        match staged {
            Some(staged) => atomic::replace_if_unchanged(staged, &self.path, Some(&self.after)),
            None => atomic::remove_if_unchanged(&self.path, self.after.as_bytes()),
        }
        .map_err(|error| self.io_error(error))
    }
}

/// `$XDG_CONFIG_HOME/mimeapps.list`, present or not, and the
/// `<desktop>-mimeapps.list` files next to it that exist.
#[derive(Debug, Clone)]
pub(super) struct Draft {
    main: PathBuf,
    files: Vec<UserFile>,
    active: usize,
}

/// Synced MIME files ready to replace the snapshots held by a draft.
pub(super) struct PreparedDraft<'a>(Vec<(&'a UserFile, tempfile::NamedTempFile)>);

/// Extracts the desktop name from the MIME list filename, if it is specific
/// to one desktop.
pub(super) fn list_desktop(path: &Path) -> Option<&str> {
    path.file_name()?
        .to_str()?
        .strip_suffix("-mimeapps.list")
        .filter(|name| !name.is_empty())
}

/// True when links can be handed to `id`: installed, not `wye`, and not an
/// app that forwards links to the default browser, which would be Wye again
/// (DEF-06).
pub(super) fn usable(xdg: &XdgDirs, id: &DesktopId, wye: &DesktopId) -> bool {
    id != wye && find_entry(xdg, id).is_some_and(|entry| !loop_guard::forwards_links(&entry))
}

impl Draft {
    /// The user's files as they are on disk.
    ///
    /// # Errors
    ///
    /// [`DefaultBrowserError::Io`] when one cannot be read.
    pub(super) fn read(xdg: &XdgDirs) -> Result<Self, DefaultBrowserError> {
        let main = xdg.config_home.join(MIMEAPPS);
        let desktops = xdg.current_desktops.iter().map(|desktop| {
            xdg.config_home
                .join(format!("{}-{MIMEAPPS}", desktop.to_lowercase()))
        });
        let mut files = Vec::new();
        for path in std::iter::once(main.clone()).chain(desktops) {
            let text = read_existing(&path)?;
            if text.is_none() && path != main {
                continue;
            }
            if files.iter().any(|file: &UserFile| file.path == path) {
                continue;
            }
            files.push(UserFile {
                path,
                after: text.clone().unwrap_or_default(),
                before: text,
            });
        }
        Ok(Self {
            main,
            active: files.len(),
            files,
        })
    }

    /// Includes existing user MIME lists in the XDG directories, including
    /// the legacy location under the data home (DEF-05, DEF-07).
    ///
    /// # Errors
    ///
    /// Underlying directory or file read errors.
    pub(super) fn with_inactive(mut self, xdg: &XdgDirs) -> Result<Self, DefaultBrowserError> {
        for dir in [&xdg.config_home, &xdg.data_home.join("applications")] {
            self.add_lists(dir)?;
        }
        Ok(self)
    }

    /// Adds MIME lists from `dir`, skipping paths already in the draft.
    ///
    /// # Errors
    ///
    /// The directory or one of its MIME lists cannot be read.
    fn add_lists(&mut self, dir: &Path) -> Result<(), DefaultBrowserError> {
        let io_error = |source| DefaultBrowserError::Io {
            path: dir.to_owned(),
            source,
        };
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error(error)),
        };
        for entry in entries {
            let path = entry.map_err(io_error)?.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let desktop = list_desktop(&path);
            if (desktop.is_none() && name != MIMEAPPS)
                || self.files.iter().any(|file| file.path == path)
            {
                continue;
            }
            if let Some(before) = read_existing(&path)? {
                self.files.push(UserFile {
                    path,
                    after: before.clone(),
                    before: Some(before),
                });
            }
        }
        Ok(())
    }

    /// Applies the edit to each file's text, path and active-session flag,
    /// returning the updated draft.
    fn edit(self, edit: impl Fn(&str, &Path, bool) -> String) -> Self {
        let Self {
            main,
            files,
            active,
        } = self;
        let files = files
            .into_iter()
            .enumerate()
            .map(|(index, file)| UserFile {
                after: edit(&file.after, &file.path, index < active),
                ..file
            })
            .collect();
        Self {
            main,
            files,
            active,
        }
    }

    /// This draft with `id` first for each of `mimes`: in the main file, and
    /// in any `<desktop>-mimeapps.list` that sets the type, since that file
    /// would shadow it. The apps already listed stay behind `id` (DEF-02).
    /// When all the HTML types are among `mimes` and `id` is Wye, Wye is also
    /// added to their associations: `KService` only honours a default the app
    /// is associated with, and Wye's desktop entry does not claim HTML files
    /// (DEF-07), while another browser claims them itself.
    pub(super) fn headed(self, mimes: &[&str], id: &DesktopId) -> Self {
        let claims_html = HTML_TYPES.iter().all(|mime| mimes.contains(mime));
        let main = self.main.clone();
        self.edit(|text, path, active| {
            if !active {
                return text.to_owned();
            }
            let is_main = path == main;
            let keys = if is_main {
                mimes.to_vec()
            } else {
                set_keys_in(text, mimes)
            };
            if keys.is_empty() {
                return text.to_owned();
            }
            let lists: Vec<(&str, String)> = keys
                .iter()
                .map(|mime| (*mime, added::headed(text, mime, id)))
                .collect();
            let pairs: Vec<(&str, &str)> = lists
                .iter()
                .map(|(mime, list)| (*mime, list.as_str()))
                .collect();
            let text = set_keys(text, DEFAULTS_GROUP, &pairs);
            if claims_html && is_main && id.as_str() == WYE_DESKTOP_ID {
                added::associate(&text, &HTML_TYPES, id)
            } else {
                text
            }
        })
    }

    /// Returns this draft with `id` first for `mime` in the user's file at
    /// `path`. A new file is checked against an absent snapshot at staging.
    fn headed_at(mut self, mime: &str, id: &DesktopId, path: &Path) -> Self {
        if !self.files.iter().any(|file| file.path == path) {
            self.files.push(UserFile {
                path: path.to_owned(),
                before: None,
                after: String::new(),
            });
        }
        self.edit(|text, file_path, _| {
            if file_path == path {
                set_keys(
                    text,
                    DEFAULTS_GROUP,
                    &[(mime, &added::headed(text, mime, id))],
                )
            } else {
                text.to_owned()
            }
        })
    }

    /// The system path supplying the effective default for this type in the
    /// session. Call only when resolve found an inherited handler for `mime`.
    pub(super) fn inherited_path(
        &self,
        xdg: &XdgDirs,
        mime: &str,
        accept: impl Fn(&DesktopId) -> bool,
    ) -> PathBuf {
        lookup_files(xdg)
            .into_iter()
            .find(|path| {
                !self.files.iter().any(|file| file.path == *path)
                    && fs::read_to_string(path)
                        .is_ok_and(|text| listed_in(&text, mime, &accept).is_some())
            })
            .unwrap_or_else(|| self.main.clone())
    }

    /// Takes `wye` out of the HTML defaults and associations in this draft.
    /// Full release also edits web defaults and requires that each affected
    /// user list can be updated. HTML-only release skips managed lists.
    ///
    /// # Errors
    ///
    /// An affected user file could not be inspected.
    pub(super) fn released(
        self,
        xdg: &XdgDirs,
        wye: &DesktopId,
        full: bool,
    ) -> Result<Self, DefaultBrowserError> {
        let eligible = |mime: &str, id: &DesktopId| self.handler(xdg, mime, id).is_some();
        let files = self
            .files
            .iter()
            .map(|file| {
                let text = if full {
                    added::hand_over(&file.after, wye, &[HTTP, HTTPS], &eligible)
                } else {
                    file.after.clone()
                };
                let text = added::hand_over(&text, wye, &HTML_TYPES, &eligible);
                let after = added::dissociate(&text, &HTML_TYPES, wye);
                if !full && after != file.after {
                    match ensure_list_writable(&file.path) {
                        Ok(()) => {}
                        Err(error @ DefaultBrowserError::Managed { .. }) => {
                            tracing::warn!(%error, "leaving a managed MIME list in place");
                            return Ok(file.clone());
                        }
                        Err(error) => return Err(error),
                    }
                }
                Ok(UserFile {
                    path: file.path.clone(),
                    before: file.before.clone(),
                    after,
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { files, ..self })
    }

    /// Reads the list at `path`, preferring the draft text to the disk contents.
    fn contents(&self, path: &Path) -> Option<Cow<'_, str>> {
        match self.files.iter().find(|file| file.path == path) {
            Some(file) => Some(Cow::Borrowed(&file.after)),
            None => fs::read_to_string(path).ok().map(Cow::Owned),
        }
    }

    /// Returns the installed, non-hidden entry for `id` if it is associated
    /// with `mime` in `xdg`. Generic lists can override its declared types.
    pub(super) fn handler(
        &self,
        xdg: &XdgDirs,
        mime: &str,
        id: &DesktopId,
    ) -> Option<DesktopEntry> {
        let entry = find_entry(xdg, id)?;
        let associated = self
            .association(xdg, mime, id)
            .unwrap_or_else(|| entry.mime_types.iter().any(|declared| declared == mime));
        associated.then_some(entry)
    }

    /// Returns the highest-priority explicit association for `id` and
    /// `mime` in the generic lists under `xdg`.
    fn association(&self, xdg: &XdgDirs, mime: &str, id: &DesktopId) -> Option<bool> {
        lookup_files(xdg)
            .iter()
            .filter(|path| path.file_name().is_some_and(|name| name == MIMEAPPS))
            .find_map(|path| added::association(&self.contents(path)?, mime, id))
    }

    /// The first ID `accept` allows for `mime`, reading the user's files as
    /// drafted and every other file from disk. Includes the source path
    /// when one of the user's files names it.
    pub(super) fn resolve(
        &self,
        xdg: &XdgDirs,
        mime: &str,
        accept: impl Fn(&DesktopId) -> bool,
    ) -> Option<(DesktopId, Option<&Path>)> {
        lookup_files(xdg).iter().find_map(|path| {
            match self.files.iter().find(|file| file.path == *path) {
                Some(file) => {
                    listed_in(&file.after, mime, &accept).map(|id| (id, Some(file.path.as_path())))
                }
                None => {
                    listed_in(&fs::read_to_string(path).ok()?, mime, &accept).map(|id| (id, None))
                }
            }
        })
    }

    /// True when writing would change a file.
    pub(super) fn changes(&self) -> bool {
        self.changed().next().is_some()
    }

    /// The files writing would replace.
    fn changed(&self) -> impl Iterator<Item = &UserFile> {
        self.files
            .iter()
            .filter(|file| file.before.as_deref().unwrap_or_default() != file.after)
    }

    /// Checks that every file to change can be.
    ///
    /// # Errors
    ///
    /// [`DefaultBrowserError::Managed`] when one is a symlink or read-only,
    /// [`DefaultBrowserError::Io`] when one cannot be looked at.
    pub(super) fn check(&self) -> Result<(), DefaultBrowserError> {
        self.changed()
            .try_for_each(|file| file.check(file.before.as_deref()))
    }

    /// Stages and commits every changed file from this draft. A later error
    /// triggers rollback of earlier replacements that still hold our edits.
    ///
    /// # Errors
    ///
    /// As [`Draft::check`], or a staging, commit, or rollback failure.
    pub(super) fn write(&self) -> Result<(), DefaultBrowserError> {
        self.prepare()?.commit()
    }

    /// Revalidates the draft and stages a synced replacement for each changed file.
    ///
    /// # Errors
    ///
    /// A snapshot changed, is managed, or its temporary replacement cannot be prepared.
    pub(super) fn prepare(&self) -> Result<PreparedDraft<'_>, DefaultBrowserError> {
        self.check()?;
        self.changed()
            .map(|file| {
                atomic::stage(&file.path, file.after.as_bytes(), Some(&file.path))
                    .map(|temp| (file, temp))
                    .map_err(|error| file.io_error(error))
            })
            .collect::<Result<_, _>>()
            .map(PreparedDraft)
    }
}

/// Plans MIME hand-back against the original and cleaned lists (DEF-05,
/// DEF-06, DEF-07). The generic lookup, the running `XDG_CURRENT_DESKTOP`
/// order, each desktop with its own MIME list, and orders advertised by
/// installed login sessions are checked. A list for one desktop supplies no evidence of
/// its ordering relative to another desktop.
///
/// I1. Unset removes Wye as the effective web and HTML handler. It keeps
/// the first eligible inherited choice unless a legacy record restores the
/// old web default. If a web type would still be on Wye or have no default,
/// the eligible remembered browser takes priority over other listed choices.
/// An unclaimed HTML type can remain unassigned.
/// I2. Every checked lookup order keeps its original non-Wye handlers, including
/// forwarders. Where cleanup exposes a forwarder for a web type Wye held,
/// the first usable handler behind it is the hand-back target.
/// I3. If the required hand-back can be made through the writable user
/// lists while preserving those choices, the planner finds a write. It tries
/// repairs on their own before adding writes to preserve shadowed choices.
/// Full Unset also requires removal of Wye's managed user registrations.
///
/// HTML opt-out repairs only HTML and leaves managed registrations in
/// place. Make Default with HTML off uses that cleanup, then takes over
/// web handlers as usual (DEF-02).
pub(super) struct ReleasePlan<'a> {
    pub(super) files: &'a Draft,
    pub(super) bare: &'a Draft,
    pub(super) sessions: &'a [XdgDirs],
    pub(super) wye: &'a DesktopId,
}

/// A session's effective handler for one MIME type after hand-back.
pub(super) struct Target<'a> {
    pub(super) session: &'a XdgDirs,
    pub(super) handler: DesktopId,
    pub(super) write: bool,
    pub(super) preferred: Option<&'a Path>,
}

impl<'a> Target<'a> {
    /// Preserves the current `handler` in `session`.
    pub(super) fn keep(session: &'a XdgDirs, handler: DesktopId) -> Self {
        Self {
            session,
            handler,
            write: false,
            preferred: None,
        }
    }
}

impl ReleasePlan<'_> {
    /// Resolves `mime` in `session` against the associations in `draft`.
    /// For an uninstalled Wye, the web types and explicitly associated HTML
    /// types still count so their registrations can be handed back.
    pub(super) fn winner<'d>(
        &self,
        draft: &'d Draft,
        session: &XdgDirs,
        mime: &str,
    ) -> Option<(DesktopId, Option<&'d Path>)> {
        draft.resolve(session, mime, |id| self.eligible(draft, session, mime, id))
    }

    /// Checks `id` for `mime` in `draft` and `session` using the hand-back
    /// rules for installed handlers and uninstalled Wye registrations.
    pub(super) fn eligible(
        &self,
        draft: &Draft,
        session: &XdgDirs,
        mime: &str,
        id: &DesktopId,
    ) -> bool {
        draft.handler(session, mime, id).is_some()
            || (id == self.wye
                && find_entry(session, id).is_none()
                && (!HTML_TYPES.contains(&mime)
                    || draft.association(session, mime, id) == Some(true)))
    }

    /// Returns a draft that satisfies all `targets` for `mime`, or no draft
    /// when the writable fallback lists cannot satisfy them. Each required
    /// target needs a placement on its own: adding other heads can only
    /// shadow a placement, or provide the required head directly.
    ///
    /// # Errors
    ///
    /// A candidate list cannot be inspected or the only suitable list is managed.
    pub(super) fn solve(
        &self,
        draft: Draft,
        mime: &str,
        targets: &[Target<'_>],
    ) -> Result<Option<Draft>, DefaultBrowserError> {
        for target in targets.iter().filter(|target| target.write) {
            match self.try_targets(
                draft.clone(),
                mime,
                std::slice::from_ref(target),
                &[],
                false,
            ) {
                Ok(None) => return Ok(None),
                Err(error @ DefaultBrowserError::Managed { .. }) => return Err(error),
                Err(error) => tracing::debug!(%error, "checking candidate in the joint hand-back"),
                Ok(Some(_)) => {}
            }
        }
        let first = self.try_targets(draft.clone(), mime, targets, &[], false);
        match first {
            Ok(None) | Err(DefaultBrowserError::Managed { .. }) => {
                match self.try_targets(draft, mime, targets, &[], true)? {
                    Some(solution) => Ok(Some(solution)),
                    None => first,
                }
            }
            Ok(Some(_)) | Err(_) => first,
        }
    }

    /// Tries each placement for an unmet target in `draft`, backtracking if
    /// the remaining `targets` for `mime` cannot be met. Each `assigned` path
    /// already has its final head. When `protect` is enabled, a write may
    /// reinstate a choice shadowed by a fallback earlier in the search.
    ///
    /// # Errors
    ///
    /// Reading a candidate fails, or a suitable candidate is managed.
    fn try_targets(
        &self,
        draft: Draft,
        mime: &str,
        targets: &[Target<'_>],
        assigned: &[PathBuf],
        protect: bool,
    ) -> Result<Option<Draft>, DefaultBrowserError> {
        let unmet = |target: &Target<'_>| {
            self.winner(&draft, target.session, mime)
                .is_none_or(|(id, _)| id != target.handler)
        };
        let mut pending = targets.iter().filter(|target| unmet(target));
        let Some(target) = pending
            .clone()
            .find(|target| target.write)
            .or_else(|| pending.next())
        else {
            return Ok(Some(draft));
        };
        if !target.write && (!protect || target.handler == *self.wye) {
            return Ok(None);
        }
        let winner = self.winner(&draft, target.session, mime);
        let mut managed = None;
        for path in fallback_paths(
            target.session,
            target.preferred,
            winner.and_then(|(_, path)| path),
        ) {
            if assigned.contains(&path) {
                continue;
            }
            let candidate = draft.clone().headed_at(mime, &target.handler, &path);
            if self
                .winner(&candidate, target.session, mime)
                .is_none_or(|(id, _)| id != target.handler)
            {
                continue;
            }
            match ensure_list_writable(&path).and_then(|()| {
                let paths = [assigned, &[path]].concat();
                self.try_targets(candidate, mime, targets, &paths, protect)
            }) {
                Ok(Some(solution)) => return Ok(Some(solution)),
                Ok(None) => {}
                Err(error @ DefaultBrowserError::Managed { .. }) => {
                    managed = managed.or(Some(error));
                }
                Err(error) => return Err(error),
            }
        }
        managed.map_or(Ok(None), Err)
    }
}

/// Returns the session's writable-layer candidates, preferring the original
/// desktop list or recovered winner, then the config home generic list.
fn fallback_paths(
    session: &XdgDirs,
    preferred: Option<&Path>,
    winner: Option<&Path>,
) -> impl Iterator<Item = PathBuf> {
    let main = session.config_home.join(MIMEAPPS);
    let data = session.data_home.join("applications");
    let first = [preferred, winner.filter(|path| Some(*path) != preferred)];
    let mut paths: Vec<_> = first.into_iter().flatten().map(Path::to_owned).collect();
    if !paths.contains(&main) {
        paths.push(main);
    }
    for path in lookup_files(session) {
        if (path.parent() == Some(&session.config_home) || path.parent() == Some(data.as_path()))
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    paths.into_iter()
}

/// Checks whether a fallback can be staged at `path`, including creation
/// of missing parent directories. The write still revalidates the snapshot.
///
/// # Errors
///
/// The file or staging directory is managed or inaccessible.
fn ensure_list_writable(path: &Path) -> Result<(), DefaultBrowserError> {
    ensure_writable(path)?;
    for dir in path.ancestors().skip(1) {
        match accessat(
            CWD,
            dir,
            Access::WRITE_OK | Access::EXEC_OK,
            AtFlags::EACCESS,
        ) {
            Ok(()) => return Ok(()),
            Err(Errno::NOENT) => {}
            Err(Errno::ACCESS | Errno::PERM | Errno::ROFS) => {
                return Err(DefaultBrowserError::Managed {
                    path: path.to_owned(),
                });
            }
            Err(error) => return Err(DefaultBrowserError::update(dir, error.into())),
        }
    }
    Ok(())
}

impl PreparedDraft<'_> {
    /// Installs the prepared files after revalidating their snapshots.
    /// Rolls back earlier writes if a later commit fails.
    ///
    /// # Errors
    ///
    /// The affected file changed or a replacement or rollback failed.
    pub(super) fn commit(self) -> Result<(), DefaultBrowserError> {
        self.commit_then(|| Ok(()))
    }

    /// Installs the staged files, then runs the final transaction step.
    /// Rolls back earlier writes if installation or the final step fails.
    ///
    /// # Errors
    ///
    /// A file failed to commit, a later step failed, or rollback failed.
    pub(super) fn commit_then<E: From<DefaultBrowserError> + std::fmt::Display>(
        self,
        finish: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        let mut written = Vec::new();
        let result = self
            .0
            .into_iter()
            .try_for_each(|(file, temp)| {
                file.check(file.before.as_deref())?;
                atomic::replace_if_unchanged(temp, &file.path, file.before.as_deref())
                    .map_err(|error| file.io_error(error))?;
                written.push(file);
                Ok(())
            })
            .map_err(E::from)
            .and_then(|()| finish());
        let Err(error) = result else {
            return Ok(());
        };
        let failures: Vec<_> = written
            .into_iter()
            .rev()
            .filter_map(|file| file.rollback().err())
            .map(|error| error.to_string())
            .collect();
        if failures.is_empty() {
            Err(error)
        } else {
            Err(DefaultBrowserError::Rollback {
                error: error.to_string(),
                failures: failures.join(", "),
            }
            .into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Fixture;

    /// DEF-02: preserves an association written after planning the update.
    #[test]
    fn def_02_a_new_association_after_planning_survives() {
        let fx = Fixture::new();
        let file = fx.write("home/.config/mimeapps.list", "[Added Associations]\n");
        let draft = Draft::read(&fx.xdg)
            .unwrap()
            .headed(&[HTTP, HTTPS], &DesktopId::new(WYE_DESKTOP_ID).unwrap());
        let staged = draft.prepare().unwrap();
        let next = "[Added Associations]\nimage/png=kate.desktop;\n";
        fs::write(&file, next).unwrap();
        assert!(staged.commit().is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), next);
    }

    /// DEF-02: does not replace a new file even when it is empty.
    #[test]
    fn def_02_a_new_empty_file_after_planning_is_still_a_conflict() {
        let fx = Fixture::new();
        let draft = Draft::read(&fx.xdg)
            .unwrap()
            .headed(&[HTTP, HTTPS], &DesktopId::new(WYE_DESKTOP_ID).unwrap());
        let staged = draft.prepare().unwrap();
        let file = fx.write("home/.config/mimeapps.list", "");
        assert!(staged.commit().is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "");
    }

    /// DEF-02: rolls back the first publication when the second fails.
    #[test]
    fn def_02_failure_after_the_first_commit_rolls_it_back() {
        let fx = Fixture::new();
        let main = fx.xdg.config_home.join(MIMEAPPS);
        let text = "[Default Applications]\nx-scheme-handler/http=firefox.desktop\n";
        let other = fx.write("home/.config/gnome-mimeapps.list", text);
        let draft = Draft::read(&fx.xdg)
            .unwrap()
            .headed(&[HTTP, HTTPS], &DesktopId::new(WYE_DESKTOP_ID).unwrap());
        let staged = draft.prepare().unwrap();
        assert_eq!(staged.0.len(), 2);
        fs::remove_file(staged.0[1].1.path()).unwrap();

        assert!(staged.commit().is_err());
        assert!(!main.exists());
        assert_eq!(fs::read_to_string(other).unwrap(), text);
    }
}
