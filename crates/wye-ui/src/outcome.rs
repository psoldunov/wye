//! Whether the Qt thread could show what a D-Bus call asked for. The service
//! opens a link through its stand-in when `ShowPicker` fails (PICK-23), so a
//! call answers only once the surface took its request.

use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::SystemTime;

use tokio::sync::oneshot;
use wye_ui_model::route::Route;

use crate::surface::Surface;

/// A queued route, its reply, and the service's cutoff for a tray toggle.
struct Pending {
    route: Route<Surface>,
    sender: oneshot::Sender<bool>,
    deadline: Option<SystemTime>,
}

/// Callers waiting for the Qt thread: one entry for each delivery on its way,
/// oldest first, kept until that delivery arrives even when its caller gave up.
/// Submission keeps registration and dispatch in the same order, including
/// when two tray toggles carry identical payloads (TRAY-08, ADV-12).
#[derive(Default)]
pub struct Outcomes {
    submitting: Mutex<()>,
    waiting: Mutex<Vec<Pending>>,
}

impl Outcomes {
    /// Registers `route` with its service `deadline`, then calls `send` while
    /// other submissions wait. The receiver reports whether Qt took the route.
    ///
    /// # Errors
    ///
    /// Returns the error from `send` and removes the failed registration.
    pub fn enqueue<E>(
        &self,
        route: &Route<Surface>,
        deadline: Option<SystemTime>,
        send: impl FnOnce() -> Result<(), E>,
    ) -> Result<oneshot::Receiver<bool>, E> {
        let _submission = self
            .submitting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let receiver = self.expect(route, deadline);
        if let Err(error) = send() {
            self.withdraw(route);
            return Err(error);
        }
        Ok(receiver)
    }

    /// The list of waiting callers, usable even after a panic poisoned it.
    fn waiting(&self) -> MutexGuard<'_, Vec<Pending>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Register `route` before sending it, with a service `deadline` when
    /// given (ADV-12). Returns the receiver of whether the surface took it.
    fn expect(
        &self,
        route: &Route<Surface>,
        deadline: Option<SystemTime>,
    ) -> oneshot::Receiver<bool> {
        let (sender, receiver) = oneshot::channel();
        self.waiting().push(Pending {
            route: route.clone(),
            sender,
            deadline,
        });
        receiver
    }

    /// Forgets the newest entry for `route`, whose delivery was never sent.
    fn withdraw(&self, route: &Route<Surface>) {
        let mut waiting = self.waiting();
        if let Some(index) = waiting.iter().rposition(|pending| pending.route == *route) {
            waiting.remove(index);
        }
    }

    /// Whether the delivery of `route` now being handled arrived after its
    /// caller gave up or its service deadline passed (PICK-23, ADV-12).
    /// Nothing is consumed: the entry stays until [`Self::report`] answers it
    /// once, so a handler that asks again, or an identical route queued
    /// behind, cannot be answered for it (TRAY-08). Untracked routes pass.
    pub fn expired(&self, route: &Route<Surface>) -> bool {
        self.waiting()
            .iter()
            .find(|pending| pending.route == *route)
            .is_some_and(|pending| {
                pending.sender.is_closed()
                    || pending.deadline.is_some_and(|end| SystemTime::now() >= end)
            })
    }

    /// Tells the caller of the delivery of `route` whether it was `shown`. A
    /// caller that gave up meanwhile no longer needs the answer.
    pub fn report(&self, route: &Route<Surface>, shown: bool) {
        let mut waiting = self.waiting();
        if let Some(index) = waiting.iter().position(|pending| pending.route == *route) {
            let _ = waiting.remove(index).sender.send(shown);
        }
    }
}

/// The process's outcomes: `crate::host` asks, the Qt thread answers.
pub fn global() -> &'static Outcomes {
    static OUTCOMES: OnceLock<Outcomes> = OnceLock::new();
    OUTCOMES.get_or_init(Outcomes::default)
}

#[cfg(test)]
mod tests {
    use wye_ui_model::route::Action;

    use super::*;
    use crate::surface::SURFACES;

    /// A picker route for request `key`.
    fn route(key: &str) -> Route<Surface> {
        Route {
            surface: Surface::Picker,
            action: Action::Show,
            key: key.to_owned(),
            argument: String::new(),
        }
    }

    #[test]
    fn adv_12_late_tray_delivery_is_dropped_while_the_caller_still_waits() {
        let outcomes = Outcomes::default();
        let route = wye_ui_model::route::UiCommand::ShowMenu {
            menu_json: "{}".to_owned(),
        };
        let wye_ui_model::route::Delivery::Route(route) = route.into_delivery(SURFACES) else {
            panic!("expected a tray route");
        };
        let mut caller = outcomes
            .enqueue(&route, Some(std::time::UNIX_EPOCH), || {
                assert!(outcomes.submitting.try_lock().is_err());
                Ok::<_, ()>(())
            })
            .expect("queued");
        let mut next = outcomes
            .enqueue(
                &route,
                Some(SystemTime::now() + std::time::Duration::from_secs(60)),
                || Ok::<_, ()>(()),
            )
            .expect("queued");
        assert!(outcomes.expired(&route));
        outcomes.report(&route, false);
        assert_eq!(caller.try_recv(), Ok(false));
        assert!(!outcomes.expired(&route));
        outcomes.report(&route, true);
        assert_eq!(next.try_recv(), Ok(true));
    }

    #[test]
    fn tray_08_a_route_that_expires_while_it_is_handled_does_not_consume_the_next_identical_one() {
        let outcomes = Outcomes::default();
        let first = outcomes.expect(&route("menu"), None);
        let mut second = outcomes.expect(&route("menu"), None);
        assert!(
            !outcomes.expired(&route("menu")),
            "the check before the signal"
        );
        drop(first);
        assert!(outcomes.expired(&route("menu")), "the handler's check");
        assert!(
            outcomes.expired(&route("menu")),
            "asking twice consumes nothing"
        );
        outcomes.report(&route("menu"), false);
        assert!(second.try_recv().is_err(), "the second caller still waits");
        assert!(!outcomes.expired(&route("menu")));
        outcomes.report(&route("menu"), true);
        assert_eq!(second.try_recv(), Ok(true));
    }

    #[test]
    fn each_caller_gets_the_outcome_of_its_own_route() {
        // PICK-23: a surface that cannot load fails the call that asked.
        let outcomes = Outcomes::default();
        let mut first = outcomes.expect(&route("1"), None);
        let mut second = outcomes.expect(&route("2"), None);
        outcomes.report(&route("2"), false);
        assert!(first.try_recv().is_err());
        assert_eq!(second.try_recv(), Ok(false));
        outcomes.report(&route("1"), true);
        assert_eq!(first.try_recv(), Ok(true));
    }

    #[test]
    fn only_a_sent_delivery_whose_caller_still_waits_is_answered() {
        // PICK-23, TRAY-08: of two identical toggles the first timed out
        // while Qt was stuck, and a third was never sent.
        let outcomes = Outcomes::default();
        drop(outcomes.expect(&route("menu"), None));
        let mut second = outcomes.expect(&route("menu"), None);
        drop(outcomes.expect(&route("menu"), None));
        outcomes.withdraw(&route("menu"));
        assert!(outcomes.expired(&route("menu")), "the first delivery");
        outcomes.report(&route("menu"), false);
        assert!(second.try_recv().is_err(), "not answered by the first");
        assert!(!outcomes.expired(&route("menu")), "the second delivery");
        outcomes.report(&route("menu"), true);
        assert_eq!(second.try_recv(), Ok(true));
        assert!(!outcomes.expired(&route("menu")), "nothing is left behind");
    }
}
