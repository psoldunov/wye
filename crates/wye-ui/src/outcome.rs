//! Whether the Qt thread could show what a D-Bus call asked for. The service
//! opens a link through its stand-in when `ShowPicker` fails (PICK-23), so a
//! call answers only once the surface took its request.

use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use tokio::sync::oneshot;

use crate::route::Route;

/// Callers waiting for the Qt thread: one entry for each delivery on its way,
/// oldest first, kept until that delivery arrives even when its caller gave up.
/// Identical routes arrive in the order they were asked.
#[derive(Default)]
pub struct Outcomes {
    waiting: Mutex<Vec<(Route, oneshot::Sender<bool>)>>,
}

impl Outcomes {
    /// The list of waiting callers, usable even after a panic poisoned it.
    fn waiting(&self) -> MutexGuard<'_, Vec<(Route, oneshot::Sender<bool>)>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the outcome of `route`; call before sending it.
    ///
    /// Returns the receiver of whether the surface took the route.
    pub fn expect(&self, route: &Route) -> oneshot::Receiver<bool> {
        let (sender, receiver) = oneshot::channel();
        self.waiting().push((route.clone(), sender));
        receiver
    }

    /// Forgets the newest entry for `route`, whose delivery was never sent.
    pub fn withdraw(&self, route: &Route) {
        let mut waiting = self.waiting();
        if let Some(index) = waiting.iter().rposition(|(asked, _)| asked == route) {
            waiting.remove(index);
        }
    }

    /// Whether the caller of the delivery of `route` that just arrived gave
    /// up. Its entry goes then, and the delivery must be dropped: a surface
    /// shown or toggled now would answer nobody (PICK-23).
    ///
    /// Returns false for a route nobody asked about.
    pub fn expired(&self, route: &Route) -> bool {
        let mut waiting = self.waiting();
        let abandoned = waiting
            .iter()
            .position(|(asked, _)| asked == route)
            .filter(|&index| {
                waiting
                    .get(index)
                    .is_some_and(|(_, sender)| sender.is_closed())
            });
        if let Some(index) = abandoned {
            waiting.remove(index);
        }
        abandoned.is_some()
    }

    /// Tells the caller of the delivery of `route` whether it was `shown`. A
    /// caller that gave up meanwhile no longer needs the answer.
    pub fn report(&self, route: &Route, shown: bool) {
        let mut waiting = self.waiting();
        if let Some(index) = waiting.iter().position(|(asked, _)| asked == route) {
            let (_, sender) = waiting.remove(index);
            let _ = sender.send(shown);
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
    use super::*;
    use crate::route::Action;
    use crate::surface::Surface;

    /// A picker route for request `key`.
    fn route(key: &str) -> Route {
        Route {
            surface: Surface::Picker,
            action: Action::Show,
            key: key.to_owned(),
            argument: String::new(),
        }
    }

    #[test]
    fn each_caller_gets_the_outcome_of_its_own_route() {
        // PICK-23: a surface that cannot load fails the call that asked.
        let outcomes = Outcomes::default();
        let mut first = outcomes.expect(&route("1"));
        let mut second = outcomes.expect(&route("2"));
        outcomes.report(&route("2"), false);
        assert!(first.try_recv().is_err());
        assert_eq!(second.try_recv(), Ok(false));
        outcomes.report(&route("1"), true);
        assert_eq!(first.try_recv(), Ok(true));
    }

    #[test]
    fn a_delivery_whose_caller_gave_up_is_dropped_not_answered_for_the_next() {
        // PICK-23, TRAY-08: two identical toggles; the first timed out while
        // Qt was stuck.
        let outcomes = Outcomes::default();
        drop(outcomes.expect(&route("menu")));
        let mut second = outcomes.expect(&route("menu"));
        assert!(outcomes.expired(&route("menu")), "the first delivery");
        assert!(second.try_recv().is_err(), "not answered by the first");
        assert!(!outcomes.expired(&route("menu")), "the second delivery");
        outcomes.report(&route("menu"), true);
        assert_eq!(second.try_recv(), Ok(true));
    }

    #[test]
    fn a_route_that_was_never_sent_leaves_nothing_behind() {
        let outcomes = Outcomes::default();
        let mut first = outcomes.expect(&route("1"));
        drop(outcomes.expect(&route("1")));
        outcomes.withdraw(&route("1"));
        assert!(!outcomes.expired(&route("1")));
        outcomes.report(&route("1"), true);
        assert_eq!(first.try_recv(), Ok(true));
    }
}
