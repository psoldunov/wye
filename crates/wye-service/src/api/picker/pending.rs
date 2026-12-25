//! The one link that waits for the user: in the request the picker shows, or
//! held until the screen unlocks (PKS-07). A newer link supersedes it either
//! way (PICK-27); the UI's answer names the request it belongs to, so a late
//! answer to a superseded request finds nothing.

use std::sync::{Mutex, MutexGuard, PoisonError};

use wye_core::Target;
use wye_desktop::launch::Activation;

use super::frontend::Host;
use crate::api::first_number;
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
    /// The last request ID handed out. The first is random: a host may still
    /// hold a request of the service that ran before.
    last: Option<u64>,
    current: Option<Pending>,
    /// The link waiting for the screen to unlock (PKS-07).
    held: Option<PendingLink>,
    /// The newest arrival shown or held so far, answered or not.
    latest_arrival: Option<u64>,
    /// The request a host showed last, and that host; it stays after the
    /// request ends.
    on_screen: Option<Surface>,
}

impl Slot {
    /// PICK-27: whether `link` may be shown or held, which no link that
    /// arrived before the newest one may. It then replaces the held link.
    fn admit(&mut self, link: &PendingLink) -> bool {
        let newest = self
            .latest_arrival
            .is_none_or(|latest| latest <= link.arrival);
        if newest {
            self.latest_arrival = Some(link.arrival);
            self.held = None;
        }
        newest
    }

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

/// Request IDs, the current request and the held link.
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
    /// changing nothing, when a newer link was already shown or held, or a
    /// preview (`link` is `None`) would displace a shown link (PKS-06).
    pub fn open(
        &self,
        link: Option<PendingLink>,
        offered: Vec<Target>,
        request: String,
    ) -> Option<(String, Option<Pending>)> {
        let mut slot = self.slot();
        if let Some(link) = &link {
            if !slot.admit(link) {
                return None;
            }
        } else if slot
            .current
            .as_ref()
            .is_some_and(|pending| pending.link.is_some())
        {
            return None;
        }
        let number = slot.last.map_or_else(first_number, |last| last + 1);
        slot.last = Some(number);
        let id = number.to_string();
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

    /// Keep `link` until the screen unlocks (PKS-07), in place of an older
    /// one. Returns `false`, dropping it, when a newer link was already shown
    /// or held (PICK-27).
    pub fn hold(&self, link: PendingLink) -> bool {
        let mut slot = self.slot();
        let newest = slot.admit(&link);
        if newest {
            slot.held = Some(link);
        }
        newest
    }

    /// The held link, no longer held.
    pub fn release(&self) -> Option<PendingLink> {
        self.slot().held.take()
    }

    /// End the current request because the screen locked, and hold its link
    /// (PKS-07). Returns the surfaces to close: the host it was sent to, and
    /// an older request it replaced but that is still on a screen (PICK-27).
    /// When `id` names a failed delivery, only that request may be held.
    pub fn put_away(&self, id: Option<&str>) -> Vec<Surface> {
        let mut slot = self.slot();
        let Some(pending) = slot
            .current
            .take_if(|pending| id.is_none_or(|id| pending.id == id))
        else {
            return Vec::new();
        };
        if let Some(link) = pending.link
            && slot.admit(&link)
        {
            slot.held = Some(link);
        }
        let sent = pending
            .answerer
            .map(|(host, owner)| (pending.id, host, owner));
        let mut surfaces: Vec<_> = slot.on_screen.take().into_iter().chain(sent).collect();
        surfaces.dedup();
        surfaces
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

    /// Take request `id` when it is current, and return it with the surface
    /// that needs closing (PICK-27).
    pub fn take_with_surface(&self, id: &str) -> Option<(Pending, Option<Surface>)> {
        let mut slot = self.slot();
        let pending = slot.current.take_if(|pending| pending.id == id)?;
        Some((pending, slot.on_screen.take()))
    }

    /// Remove and return request `id` when it is current and `caller` is
    /// the host it was sent to.
    pub fn take_answered(&self, id: &str, caller: Option<&str>) -> Option<Pending> {
        let mut slot = self.slot();
        slot.answerable(id, caller)?;
        slot.current.take()
    }

    /// The current request, when `host` at `owner` shows it and may answer it.
    pub fn shown_by(&self, host: Host, owner: &str) -> Option<Pending> {
        self.current().filter(|pending| {
            pending.shown_on == Some(host)
                && pending
                    .answerer
                    .as_ref()
                    .is_some_and(|(on, name)| *on == host && name == owner)
        })
    }

    /// Snapshot the current request without taking it.
    pub fn current(&self) -> Option<Pending> {
        self.slot().current.clone()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use url::Url;
    use wye_core::{Decision, EntryPoint, LinkRequest, OpenOptions, Resolution};

    use super::*;

    /// A link for the picker that arrived as number `arrival`.
    pub(in crate::api::picker) fn link(arrival: u64) -> PendingLink {
        let url = "https://example.com/";
        PendingLink {
            needed: PickerNeeded {
                request: LinkRequest::new(url, EntryPoint::Cli),
                resolution: Resolution {
                    original: url.to_owned(),
                    url: Url::parse(url).expect("a web link"),
                    target: Target::Picker,
                    options: OpenOptions::default(),
                    decision: Decision::Fallback,
                    rule_script: None,
                    steps: Vec::new(),
                    hold_until_unlock: false,
                },
            },
            activation: Activation::default(),
            arrival,
        }
    }

    /// Open link number `arrival` in `registry`; returns its request ID, or
    /// `None` when it was dropped.
    fn open(registry: &Registry, arrival: u64) -> Option<String> {
        registry
            .open(Some(link(arrival)), Vec::new(), String::new())
            .map(|(id, _)| id)
    }

    /// Open link number `arrival` in `registry` and show it on `host` at
    /// `owner`; returns its request ID.
    fn show(registry: &Registry, arrival: u64, host: Host, owner: &str) -> String {
        let id = open(registry, arrival).expect("the newest link");
        assert!(registry.bind(&id, host, owner));
        registry.mark_shown(&id, host, owner);
        id
    }

    /// Release the held link of `registry`; returns its arrival.
    fn released(registry: &Registry) -> Option<u64> {
        registry.release().map(|link| link.arrival)
    }

    #[test]
    fn pks07_a_held_link_is_released_once() {
        let registry = Registry::default();
        assert_eq!(released(&registry), None, "unlocked before any hold");
        assert!(registry.hold(link(0)));
        assert_eq!(released(&registry), Some(0));
        assert_eq!(released(&registry), None);
    }

    #[test]
    fn pks07_a_released_link_can_be_shown_or_held_again() {
        let registry = Registry::default();
        assert!(registry.hold(link(0)));
        let again = registry.release().expect("held");
        assert!(registry.hold(again), "the screen locked again");
        assert_eq!(released(&registry), Some(0));
        assert!(open(&registry, 0).is_some());
    }

    #[test]
    fn pick27_the_newest_link_stays_held_in_either_order() {
        let registry = Registry::default();
        assert!(registry.hold(link(1)));
        assert!(registry.hold(link(2)), "newer");
        assert!(!registry.hold(link(0)), "older, late");
        assert_eq!(released(&registry), Some(2));
    }

    #[test]
    fn pick27_a_link_shown_after_the_unlock_replaces_the_held_one() {
        let registry = Registry::default();
        assert!(registry.hold(link(0)));
        assert!(open(&registry, 1).is_some());
        assert_eq!(released(&registry), None);
    }

    #[test]
    fn pick27_an_older_link_never_follows_a_newer_one() {
        let registry = Registry::default();
        let newer = show(&registry, 1, Host::Qt, ":1.7");
        assert!(open(&registry, 0).is_none());
        assert!(registry.is_current(&newer));
        assert!(registry.take_answered(&newer, Some(":1.7")).is_some());
        assert!(open(&registry, 0).is_none(), "the newer one was answered");
        assert!(!registry.hold(link(0)), "nor is it held");
        assert!(registry.hold(link(2)));
        assert!(open(&registry, 1).is_none(), "a newer one is held");
        assert_eq!(released(&registry), Some(2));
    }

    #[test]
    fn pks07_a_lock_holds_the_shown_link_and_closes_its_picker() {
        let registry = Registry::default();
        assert_eq!(registry.put_away(None), []);
        let id = show(&registry, 0, Host::Qt, ":1.7");
        assert_eq!(
            registry.put_away(None),
            [(id.clone(), Host::Qt, ":1.7".to_owned())]
        );
        assert!(registry.take_answered(&id, Some(":1.7")).is_none());
        assert_eq!(released(&registry), Some(0));
    }

    #[test]
    fn pks07_a_lock_closes_the_replaced_picker_too() {
        let registry = Registry::default();
        let old = show(&registry, 0, Host::Gtk, ":1.7");
        let new = open(&registry, 1).expect("newer");
        registry.bind(&new, Host::Shell, ":1.8");
        assert_eq!(
            registry.put_away(None),
            [
                (old, Host::Gtk, ":1.7".to_owned()),
                (new, Host::Shell, ":1.8".to_owned())
            ]
        );
        assert_eq!(released(&registry), Some(1));
    }

    #[test]
    fn pick27_a_link_held_before_the_picker_closed_stays_held() {
        let registry = Registry::default();
        show(&registry, 0, Host::Qt, ":1.7");
        assert!(registry.hold(link(1)));
        assert_eq!(registry.put_away(None).len(), 1);
        assert_eq!(released(&registry), Some(1));
    }

    #[test]
    fn pks06_a_preview_does_not_displace_a_link() {
        let registry = Registry::default();
        assert!(registry.hold(link(0)));
        preview(&registry, Vec::new());
        registry.put_away(None);
        assert_eq!(released(&registry), Some(0), "held behind the preview");

        let shown = show(&registry, 1, Host::Qt, ":1.7");
        assert!(registry.open(None, Vec::new(), String::new()).is_none());
        assert!(registry.take_answered(&shown, Some(":1.7")).is_some());
    }

    #[test]
    fn pks06_a_link_replaces_a_preview() {
        let registry = Registry::default();
        let (id, _) = preview(&registry, Vec::new());
        assert!(open(&registry, 0).is_some());
        assert!(!registry.is_current(&id));
    }

    /// ADV-12: the host that leaves hands over what it shows, and only that.
    #[test]
    fn adv12_a_leaving_host_shows_the_link_until_another_takes_it() {
        let registry = Registry::default();
        let id = show(&registry, 0, Host::Gtk, ":1.7");
        let shown_by = |host, owner| registry.shown_by(host, owner).map(|pending| pending.id);
        assert_eq!(shown_by(Host::Gtk, ":1.7"), Some(id.clone()));
        assert_eq!(shown_by(Host::Gtk, ":1.6"), None, "an earlier owner");
        registry.bind(&id, Host::Qt, ":1.8");
        assert_eq!(shown_by(Host::Gtk, ":1.7"), None, "already handed over");
        registry.mark_shown(&id, Host::Qt, ":1.8");
        assert_eq!(shown_by(Host::Qt, ":1.8"), Some(id));
        registry.put_away(None);
        assert_eq!(shown_by(Host::Qt, ":1.8"), None, "the lock came first");
        assert_eq!(released(&registry), Some(0));
    }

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
        assert!(registry.take_with_surface(&first).is_none());
        assert_eq!(
            registry.take_with_surface(&second).map(|(p, _)| p.id),
            Some(second.clone())
        );
        assert!(
            registry.take_with_surface(&second).is_none(),
            "answered once only"
        );
    }

    /// PICK-27
    #[test]
    fn another_run_does_not_repeat_a_request_id() {
        let (first, _) = preview(&Registry::default(), Vec::new());
        let (again, _) = preview(&Registry::default(), Vec::new());
        assert_ne!(first, again);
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
            registry.take_with_surface(&id).is_some(),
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
            .take_with_surface(&failed)
            .expect("failed delivery");
        let (next, _) = preview(&registry, Vec::new());
        registry.bind(&next, Host::Gtk, ":1.8");
        registry.mark_shown(&next, Host::Gtk, ":1.8");
        assert_eq!(surface, Some((old, Host::Qt, ":1.7".to_owned())));
        assert!(registry.take_answered(&next, Some(":1.8")).is_some());
    }
}
