//! The one request the picker shows. A new one supersedes it (PICK-27);
//! the UI's answer names the request it belongs to, so a late answer to a
//! superseded request finds nothing.

use std::sync::{Mutex, MutexGuard, PoisonError};

use wye_core::Target;
use wye_desktop::launch::Activation;

use super::frontend::Host;
use crate::api::link::PickerNeeded;

/// A link waiting for the picker's choice.
#[derive(Debug, Clone)]
pub(crate) struct PendingLink {
    pub needed: PickerNeeded,
    /// The activation data the link arrived with, used when the picker
    /// supplies no token of its own (LAUNCH-03).
    pub activation: Activation,
    /// Its place in the order the service received links (PICK-27). It stays
    /// with the link while it is held or shown again.
    pub arrival: u64,
}

impl PendingLink {
    /// PICK-27: whether `other` arrived after this link, which then must not
    /// replace it. Returns `false` without another link.
    pub fn arrived_before(&self, other: Option<&Self>) -> bool {
        other.is_some_and(|other| other.arrival > self.arrival)
    }
}

/// What the picker shows now.
#[derive(Debug, Clone)]
pub(crate) struct Pending {
    pub id: String,
    /// `None` for Preview Picker (PKS-06): choosing opens nothing.
    pub link: Option<PendingLink>,
    /// Every target the request shows, tiles and **Open In** alike: the
    /// only ones `PickerChose` accepts.
    pub offered: Vec<Target>,
    /// The request to redisplay if its host leaves while a choice is pending.
    pub request: String,
    /// The host that shows it, once one did (ADV-12); `None` while it is
    /// on its way.
    pub shown_on: Option<Host>,
    /// The unique bus name of the host it was last sent to: the only caller
    /// that may answer it. `None` until it was sent anywhere.
    pub answerer: Option<(Host, String)>,
}

/// Whether the pending request offers a target to a caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Offer {
    /// The request is pending and shows the target.
    Offered,
    /// The request is pending, but does not show the target.
    NotOffered,
    /// No such request is pending for the caller.
    NotPending,
}

#[derive(Debug, Default)]
struct Slot {
    /// The last request ID handed out.
    last: u64,
    current: Option<Pending>,
    latest_arrival: Option<u64>,
    /// The request a host showed last, and that host; it stays after the
    /// request ends.
    on_screen: Option<Surface>,
}

impl Slot {
    /// The current request, when it is `id` and `caller` (a unique bus
    /// name) is the host it was sent to; `None` otherwise.
    fn answerable(&self, id: &str, caller: Option<&str>) -> Option<&Pending> {
        self.current.as_ref().filter(|pending| {
            pending.id == id
                && pending
                    .answerer
                    .as_ref()
                    .is_some_and(|(_, owner)| Some(owner.as_str()) == caller)
        })
    }
}

/// The request ID, frontend, and unique bus owner of a shown picker.
pub(super) type Surface = (String, Host, String);

/// Request IDs and the current request.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    slot: Mutex<Slot>,
}

impl Registry {
    /// Lock and return this registry’s slot.
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Make `link`, with the targets `offered` and the `request` JSON, the
    /// current request under a new ID, superseding the previous one
    /// (PICK-27). Returns the new ID and the superseded request, or `None`,
    /// changing nothing, when a newer link already took the picker or a
    /// preview (`link` is `None`) would displace a real link (PKS-06).
    pub fn open(
        &self,
        link: Option<PendingLink>,
        offered: Vec<Target>,
        request: String,
    ) -> Option<(String, Option<Pending>)> {
        let mut slot = self.slot();
        if let Some(link) = &link {
            if slot
                .latest_arrival
                .is_some_and(|latest| link.arrival < latest)
            {
                return None;
            }
            slot.latest_arrival = Some(link.arrival);
        } else if slot
            .current
            .as_ref()
            .is_some_and(|pending| pending.link.is_some())
        {
            return None;
        }
        slot.last += 1;
        let id = slot.last.to_string();
        let superseded = slot.current.replace(Pending {
            id: id.clone(),
            link,
            offered,
            request,
            shown_on: None,
            answerer: None,
        });
        Some((id, superseded))
    }

    /// Let `host` at unique bus name `owner` answer request `id` from now on. A
    /// request that is no longer current is left alone. Called before the
    /// request is sent to that host. Returns whether the request was bound.
    pub fn bind(&self, id: &str, host: Host, owner: &str) -> bool {
        let mut slot = self.slot();
        if let Some(pending) = slot.current.as_mut().filter(|pending| pending.id == id) {
            pending.answerer = Some((host, owner.to_owned()));
            true
        } else {
            false
        }
    }

    /// Record that `host` at `owner` shows `id`. Returns the preceding
    /// surface, if any, and whether the request still awaits an answer.
    pub fn mark_shown(&self, id: &str, host: Host, owner: &str) -> (Option<Surface>, bool) {
        let mut slot = self.slot();
        let pending = slot.current.as_mut().filter(|pending| pending.id == id);
        let current = pending.is_some();
        if let Some(pending) = pending {
            pending.shown_on = Some(host);
        }
        let before = slot
            .on_screen
            .replace((id.to_owned(), host, owner.to_owned()));
        (before, current)
    }

    /// Whether request `id` is still the current one.
    pub fn is_current(&self, id: &str) -> bool {
        self.slot()
            .current
            .as_ref()
            .is_some_and(|pending| pending.id == id)
    }

    /// Whether request `id` is pending for `caller` and shows `target`;
    /// nothing is taken.
    pub fn offers(&self, id: &str, caller: Option<&str>, target: &Target) -> Offer {
        match self.slot().answerable(id, caller) {
            Some(pending) if pending.offered.contains(target) => Offer::Offered,
            Some(_) => Offer::NotOffered,
            None => Offer::NotPending,
        }
    }

    /// Take the current request, optionally matching `id`, and return it
    /// with the surface that needs closing (PICK-27).
    pub fn take_with_surface(&self, id: Option<&str>) -> Option<(Pending, Option<Surface>)> {
        let mut slot = self.slot();
        let pending = slot.current.as_ref()?;
        if id.is_some_and(|id| pending.id != id) {
            return None;
        }
        let pending = slot.current.take()?;
        Some((pending, slot.on_screen.take()))
    }

    /// Remove and return request `id` when it is current and `caller` is
    /// the host it was sent to.
    pub fn take_answered(&self, id: &str, caller: Option<&str>) -> Option<Pending> {
        let mut slot = self.slot();
        slot.answerable(id, caller)?;
        slot.current.take()
    }

    /// Snapshot the current request without taking it (host handoff).
    pub fn current(&self) -> Option<Pending> {
        self.slot().current.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A preview request in `registry` offering `offered`; returns its ID and
    /// the request it superseded.
    fn preview(registry: &Registry, offered: Vec<Target>) -> (String, Option<Pending>) {
        registry
            .open(None, offered, String::new())
            .expect("a preview always opens")
    }

    /// PICK-27: the old request's answer then finds nothing.
    #[test]
    fn a_new_request_supersedes_the_pending_one() {
        let registry = Registry::default();
        let (first, none) = preview(&registry, Vec::new());
        assert!(none.is_none());
        let (second, superseded) = preview(&registry, Vec::new());
        assert_ne!(first, second);
        assert_eq!(superseded.map(|pending| pending.id), Some(first.clone()));
        assert!(registry.take_with_surface(Some(&first)).is_none());
        assert_eq!(
            registry.take_with_surface(Some(&second)).map(|(p, _)| p.id),
            Some(second.clone())
        );
        assert!(
            registry.take_with_surface(Some(&second)).is_none(),
            "answered once only"
        );
    }

    #[test]
    fn only_the_pending_request_offers_its_targets() {
        let registry = Registry::default();
        let offered = Target::App(wye_core::DesktopId::new("a.desktop").expect("id"));
        let other = Target::App(wye_core::DesktopId::new("b.desktop").expect("id"));
        let (id, _) = preview(&registry, vec![offered.clone()]);
        registry.bind(&id, Host::Qt, ":1.7");
        let host = Some(":1.7");
        assert_eq!(registry.offers(&id, host, &offered), Offer::Offered);
        assert_eq!(registry.offers(&id, host, &other), Offer::NotOffered);
        assert_eq!(registry.offers("0", host, &offered), Offer::NotPending);
        assert!(
            registry.take_with_surface(Some(&id)).is_some(),
            "checking takes nothing"
        );
    }

    /// PIPE-13: any bus peer can guess a request ID.
    #[test]
    fn only_the_host_a_request_was_sent_to_may_answer_it() {
        let registry = Registry::default();
        let target = Target::App(wye_core::DesktopId::new("a.desktop").expect("id"));
        let (id, _) = preview(&registry, vec![target.clone()]);
        for caller in [Some(":1.7"), None] {
            assert_eq!(registry.offers(&id, caller, &target), Offer::NotPending);
            assert!(
                registry.take_answered(&id, caller).is_none(),
                "not sent yet"
            );
        }
        registry.bind(&id, Host::Qt, ":1.7");
        assert_eq!(
            registry.offers(&id, Some(":1.8"), &target),
            Offer::NotPending
        );
        assert!(registry.take_answered(&id, Some(":1.8")).is_none());
        registry.bind(&id, Host::Qt, ":1.9");
        assert!(
            registry.take_answered(&id, Some(":1.7")).is_none(),
            "handed to another host"
        );
        assert!(registry.take_answered(&id, Some(":1.9")).is_some());
    }

    #[test]
    fn pick27_failed_delivery_captures_only_the_displaced_surface() {
        let registry = Registry::default();
        let (old, _) = preview(&registry, Vec::new());
        registry.mark_shown(&old, Host::Qt, ":1.7");
        let (failed, _) = preview(&registry, Vec::new());
        let (_, surface) = registry
            .take_with_surface(Some(&failed))
            .expect("failed delivery");
        let (next, _) = preview(&registry, Vec::new());
        registry.bind(&next, Host::Gtk, ":1.8");
        registry.mark_shown(&next, Host::Gtk, ":1.8");
        assert_eq!(surface, Some((old, Host::Qt, ":1.7".to_owned())));
        assert!(registry.take_answered(&next, Some(":1.8")).is_some());
    }

    #[test]
    fn take_current_empties_the_slot() {
        let registry = Registry::default();
        preview(&registry, Vec::new());
        assert!(registry.take_with_surface(None).is_some());
        assert!(registry.take_with_surface(None).is_none());
    }
}
