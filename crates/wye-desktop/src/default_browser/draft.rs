//! The user's own `mimeapps.list` files, edited in memory and written back
//! together (DEF-02, DEF-05, DEF-07): every file is checked before any is
//! written, so a managed file fails the whole change instead of leaving it
//! half applied.

use std::path::{Path, PathBuf};
use std::{fs, io};

use wye_core::DesktopId;

use super::{
    DEFAULTS_GROUP, DefaultBrowserError, HTML_TYPES, HTTP, HTTPS, MIMEAPPS, added, ensure_writable,
    listed_in, lookup_files, read_existing, set_keys, set_keys_in,
};
use crate::discovery::find_entry;
use crate::launch::WYE_DESKTOP_ID;
use crate::xdg::XdgDirs;
use crate::{atomic, loop_guard};

/// One of the user's files: what it holds on disk and what it should hold.
#[derive(Debug, Clone)]
struct UserFile {
    path: PathBuf,
    before: String,
    after: String,
}

/// `$XDG_CONFIG_HOME/mimeapps.list`, present or not, and the
/// `<desktop>-mimeapps.list` files next to it that exist.
#[derive(Debug, Clone)]
pub(super) struct Draft {
    main: PathBuf,
    files: Vec<UserFile>,
}

/// True when `id` is installed.
fn installed(xdg: &XdgDirs, id: &DesktopId) -> bool {
    find_entry(xdg, id).is_some()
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
            let before = text.unwrap_or_default();
            files.push(UserFile {
                path,
                after: before.clone(),
                before,
            });
        }
        Ok(Self { main, files })
    }

    /// Includes existing inactive desktop lists under `xdg.config_home` for
    /// DEF-05 cleanup. Returns the draft and the desktop names with their paths.
    ///
    /// # Errors
    ///
    /// Underlying directory or file read errors.
    pub(super) fn with_inactive(
        mut self,
        xdg: &XdgDirs,
    ) -> Result<(Self, Vec<(String, PathBuf)>), DefaultBrowserError> {
        let io_error = |source| DefaultBrowserError::Io {
            path: xdg.config_home.clone(),
            source,
        };
        let entries = match fs::read_dir(&xdg.config_home) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((self, Vec::new())),
            Err(error) => return Err(io_error(error)),
        };
        let mut inactive = Vec::new();
        for entry in entries {
            let path = entry.map_err(io_error)?.path();
            let desktop = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(&format!("-{MIMEAPPS}")));
            let Some(desktop) = desktop.filter(|desktop| !desktop.is_empty()) else {
                continue;
            };
            if self.files.iter().any(|file| file.path == path) {
                continue;
            }
            if let Some(before) = read_existing(&path)? {
                inactive.push((desktop.to_owned(), path.clone()));
                self.files.push(UserFile {
                    path,
                    after: before.clone(),
                    before,
                });
            }
        }
        Ok((self, inactive))
    }

    /// This draft with `edit` applied to each file's text and path.
    fn edit(self, edit: impl Fn(&str, &Path) -> String) -> Self {
        let Self { main, files } = self;
        let files = files
            .into_iter()
            .map(|file| UserFile {
                after: edit(&file.after, &file.path),
                ..file
            })
            .collect();
        Self { main, files }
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
        self.edit(|text, path| {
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

    /// Put `id` first for `mime` in the user's file at `path`, or in the
    /// main file if the current choice is inherited from outside the draft.
    pub(super) fn headed_at(self, mime: &str, id: &DesktopId, path: Option<&Path>) -> Self {
        let target = path.unwrap_or(&self.main).to_owned();
        self.edit(|text, path| {
            if path == target {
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

    /// Take `wye` out of each HTML list it heads and remove its HTML
    /// associations. `html_to` fills in if no listed app is installed.
    /// When `web` is true, also take Wye out of each web list it heads.
    pub(super) fn released(
        self,
        xdg: &XdgDirs,
        wye: &DesktopId,
        web: bool,
        html_to: Option<&DesktopId>,
    ) -> Self {
        let installed = |id: &DesktopId| installed(xdg, id);
        self.edit(|text, _| {
            let text = if web {
                added::hand_over(text, wye, &[HTTP, HTTPS], None, &installed, &installed)
            } else {
                text.to_owned()
            };
            let text = added::hand_over(&text, wye, &HTML_TYPES, html_to, &installed, &installed);
            added::dissociate(&text, &HTML_TYPES, wye)
        })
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
        self.files.iter().filter(|file| file.before != file.after)
    }

    /// Checks that every file to change can be.
    ///
    /// # Errors
    ///
    /// [`DefaultBrowserError::Managed`] when one is a symlink or read-only,
    /// [`DefaultBrowserError::Io`] when one cannot be looked at.
    pub(super) fn check(&self) -> Result<(), DefaultBrowserError> {
        self.changed()
            .try_for_each(|file| ensure_writable(&file.path))
    }

    /// Replaces each changed file atomically, after checking all of them.
    ///
    /// # Errors
    ///
    /// As [`Draft::check`], with nothing written, and
    /// [`DefaultBrowserError::Io`] when one cannot be written.
    pub(super) fn write(&self) -> Result<(), DefaultBrowserError> {
        self.check()?;
        self.changed().try_for_each(|file| {
            atomic::write(&file.path, file.after.as_bytes(), Some(&file.path)).map_err(|source| {
                DefaultBrowserError::Io {
                    path: file.path.clone(),
                    source,
                }
            })
        })
    }
}
