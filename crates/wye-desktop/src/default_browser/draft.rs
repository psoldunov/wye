//! The user's own `mimeapps.list` files, edited in memory and written back
//! together (DEF-02, DEF-05, DEF-07): every file is checked before any is
//! written, so a managed file fails the whole change instead of leaving it
//! half applied.

use std::fs;
use std::path::PathBuf;

use wye_core::DesktopId;

use super::{
    DEFAULTS_GROUP, DefaultBrowserError, HTML_TYPES, MIMEAPPS, added, ensure_writable, listed_in,
    lookup_files, read_existing, set_keys, set_keys_in,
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

    /// This draft with every file rewritten by `edit`, which is told whether
    /// the file is the main `mimeapps.list`.
    fn edit(self, edit: impl Fn(&str, bool) -> String) -> Self {
        let Self { main, files } = self;
        let files = files
            .into_iter()
            .map(|file| UserFile {
                after: edit(&file.after, file.path == main),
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
        self.edit(|text, is_main| {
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

    /// This draft with `wye` taken out wherever it heads a list: of each link
    /// type in `web`, where the browser paired with it fills in when none
    /// listed behind is usable, and of the HTML types, where `html_to` fills
    /// in when none behind is installed. Wye's HTML associations go too
    /// (DEF-05, DEF-07).
    pub(super) fn released(
        self,
        xdg: &XdgDirs,
        wye: &DesktopId,
        web: &[(&str, Option<DesktopId>)],
        html_to: Option<&DesktopId>,
    ) -> Self {
        let installed = |id: &DesktopId| installed(xdg, id);
        let usable = |id: &DesktopId| usable(xdg, id, wye);
        self.edit(|text, is_main| {
            let text = web.iter().fold(text.to_owned(), |text, &(mime, ref to)| {
                added::hand_over(&text, wye, &[mime], to.as_ref(), &installed, &usable)
            });
            let text = added::hand_over(&text, wye, &HTML_TYPES, html_to, &installed, &installed);
            if is_main {
                added::dissociate(&text, &HTML_TYPES, wye)
            } else {
                text
            }
        })
    }

    /// The first ID `accept` allows for `mime`, reading the user's files as
    /// drafted and every other file from disk, and whether one of the user's
    /// files names it.
    pub(super) fn resolve(
        &self,
        xdg: &XdgDirs,
        mime: &str,
        accept: impl Fn(&DesktopId) -> bool,
    ) -> Option<(DesktopId, bool)> {
        lookup_files(xdg).iter().find_map(|path| {
            match self.files.iter().find(|file| file.path == *path) {
                Some(file) => listed_in(&file.after, mime, &accept).map(|id| (id, true)),
                None => {
                    listed_in(&fs::read_to_string(path).ok()?, mime, &accept).map(|id| (id, false))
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
