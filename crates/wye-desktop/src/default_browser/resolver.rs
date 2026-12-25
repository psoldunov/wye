//! Session-specific MIME defaults and hand-back eligibility (DEF-05, DEF-07).

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

use wye_core::DesktopId;

use super::{DEFAULTS_GROUP, MIMEAPPS, added, draft::Draft, lookup_files};
use crate::discovery::{find_entry, find_entry_with_origin};
use crate::entry::DesktopEntry;
use crate::xdg::XdgDirs;

/// [GLib] accepts installed defaults without a declared association.
/// [KService] builds MIME offers from declarations and additions, and each
/// explicit default becomes an offer preferred over additions in the same
/// list. Sessions naming KDE use [KService].
///
/// [GLib]: https://github.com/GNOME/glib/blob/2.84.0/gio/gdesktopappinfo.c#L4581-L4627
/// [KService]: https://github.com/KDE/kservice/blob/v6.20.0/src/sycoca/kmimeassociations.cpp#L75-L126
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Glib,
    KService,
}

/// Resolves a draft in one XDG session, with its own MIME lookup order.
pub(super) struct Resolver<'a> {
    draft: Option<&'a Draft>,
    session: &'a XdgDirs,
    paths: Vec<PathBuf>,
    kind: Kind,
}

impl<'a> Resolver<'a> {
    /// Reads the lookup order for `session` and uses `draft` for edited lists.
    pub(super) fn new(draft: &'a Draft, session: &'a XdgDirs) -> Self {
        Self::with_source(session, Some(draft))
    }

    /// Reads the configured MIME lists for `session` from disk.
    pub(super) fn on_disk(session: &'a XdgDirs) -> Self {
        Self::with_source(session, None)
    }

    /// Builds the lookup order from `session`, using `draft` for edits if supplied.
    fn with_source(session: &'a XdgDirs, draft: Option<&'a Draft>) -> Self {
        let kind = if session
            .current_desktops
            .iter()
            .any(|desktop| desktop.eq_ignore_ascii_case("kde"))
        {
            Kind::KService
        } else {
            Kind::Glib
        };
        Self {
            draft,
            session,
            paths: lookup_files(session),
            kind,
        }
    }

    /// Returns the installed handler `id` if eligible as a fallback for `mime`.
    /// KDE fallbacks need independent support before Wye creates a new offer.
    pub(super) fn fallback(&self, mime: &str, id: &DesktopId) -> Option<DesktopEntry> {
        match self.kind {
            Kind::Glib => find_entry(self.session, id),
            Kind::KService => self.associated(mime, id),
        }
    }

    /// Returns installed `id` when it declares `mime` or is explicitly
    /// associated with it. Used before suggesting a web handler for HTML.
    pub(super) fn associated(&self, mime: &str, id: &DesktopId) -> Option<DesktopEntry> {
        let (entry, origin) = find_entry_with_origin(self.session, id)?;
        let supports = || entry.mime_types.iter().any(|ty| ty == mime);
        self.association(mime, id, &self.paths, Some(&origin))
            .unwrap_or_else(supports)
            .then_some(entry)
    }

    /// Returns the first configured offer for `mime` that `accept` permits,
    /// with the path that supplies it. The predicate receives the installed
    /// entry when present so callers can recognize orphaned registrations.
    pub(super) fn winner(
        &self,
        mime: &str,
        accept: impl Fn(&DesktopId, Option<&DesktopEntry>) -> bool,
    ) -> Option<(DesktopId, PathBuf)> {
        self.paths.iter().enumerate().find_map(|(index, path)| {
            let text = self.contents(path)?;
            let eligible = |id: &DesktopId| self.offers(mime, id, &self.paths[..index], &accept);
            let default = added::first_listed(&text, DEFAULTS_GROUP, mime, &eligible);
            let offer = match self.kind {
                Kind::Glib => default,
                Kind::KService => default.or_else(|| self.added_at(index, mime, &text, &accept)),
            }?;
            Some((offer, path.clone()))
        })
    }

    /// Returns the first accepted explicit addition for `mime` in the
    /// list at `index` with contents `text`, subject to association layering.
    fn added_at(
        &self,
        index: usize,
        mime: &str,
        text: &str,
        accept: &impl Fn(&DesktopId, Option<&DesktopEntry>) -> bool,
    ) -> Option<DesktopId> {
        if !is_generic(&self.paths[index]) {
            return None;
        }
        added::first_listed(text, added::ADDED_GROUP, mime, &|id| {
            let installed = find_entry_with_origin(self.session, id);
            let entry = installed.as_ref().map(|(entry, _)| entry);
            let origin = installed.as_ref().map(|(_, origin)| origin.as_path());
            accept(id, entry)
                && self.association(mime, id, &self.paths[..=index], origin) == Some(true)
        })
    }

    /// True if `list` is read by this session.
    pub(super) fn includes(&self, list: &Path) -> bool {
        self.paths.iter().any(|path| path == list)
    }

    /// True if `list` can offer installed `id` for `mime` in this session,
    /// as used when deciding whether Wye heads the list being cleaned.
    pub(super) fn listed(&self, mime: &str, id: &DesktopId, list: &Path) -> bool {
        let Some(index) = self.paths.iter().position(|path| path == list) else {
            return false;
        };
        self.offers(mime, id, &self.paths[..index], &|_, entry| entry.is_some())
    }

    /// True when `accept` permits `id` and no higher KDE list removes its
    /// offer of `mime`. `higher` contains the lists ahead of this offer.
    fn offers(
        &self,
        mime: &str,
        id: &DesktopId,
        higher: &[PathBuf],
        accept: &impl Fn(&DesktopId, Option<&DesktopEntry>) -> bool,
    ) -> bool {
        let installed = find_entry_with_origin(self.session, id);
        let entry = installed.as_ref().map(|(entry, _)| entry);
        accept(id, entry)
            && (self.kind == Kind::Glib
                || installed.is_none_or(|(_, origin)| {
                    self.association(mime, id, higher, Some(&origin)) != Some(false)
                }))
    }

    /// Returns the first explicit association decision for `id` and `mime`
    /// among `paths`, down to and including the desktop entry's `origin`.
    /// Per the MIME Apps spec, lower directories cannot modify that entry.
    /// When no origin is supplied, all layers can describe an orphan.
    fn association(
        &self,
        mime: &str,
        id: &DesktopId,
        paths: &[PathBuf],
        origin: Option<&Path>,
    ) -> Option<bool> {
        let last = paths.iter().position(|path| {
            is_generic(path) && origin.is_some_and(|dir| path.parent() == Some(dir))
        });
        let scoped = last.map_or(paths, |index| &paths[..=index]);
        scoped
            .iter()
            .filter(|path| is_generic(path))
            .find_map(|path| added::association(&self.contents(path)?, mime, id))
    }

    /// True when an uninstalled Wye still has an explicit association for
    /// `mime` that should be cleaned in this session.
    pub(super) fn orphaned_association(&self, mime: &str, id: &DesktopId) -> bool {
        self.association(mime, id, &self.paths, None) == Some(true)
    }

    /// Returns the contents of `path`, preferring the draft when present.
    fn contents(&self, path: &Path) -> Option<Cow<'_, str>> {
        match self.draft {
            Some(draft) => draft.contents(path),
            None => fs::read_to_string(path).ok().map(Cow::Owned),
        }
    }
}

/// True for MIME lists that may contain association edits under the spec.
fn is_generic(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == MIMEAPPS)
}
