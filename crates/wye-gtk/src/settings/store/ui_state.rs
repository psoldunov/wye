//! The window's UI state (SET-08, BLK-09, RUL-19): one `UpdateUiState` at a
//! time, in the order the changes were made, so the page remembered is the
//! one visited last. A change shows at once and stays on top of what a
//! status read says until every patch is answered; then the service is read
//! again.

use adw::prelude::ObjectExt as _;
use adw::subclass::prelude::*;
use serde_json::Value;
use wye_api::Error;
use wye_ui_model::settings::order::Order;
use wye_ui_model::settings::snapshot::Snapshot;

use super::SettingsStore;
use crate::service;

/// The UI state patches the service has not all answered.
#[derive(Default)]
pub(super) struct UiWrites {
    order: Order<Value>,
    /// Every patch since none was on its way, oldest first: a status read
    /// meanwhile may lack any of them.
    unsettled: Vec<Value>,
}

impl UiWrites {
    /// Whether all UI state patches have been answered.
    pub(super) fn is_idle(&self) -> bool {
        self.order.is_idle()
    }

    /// Add `patch`. Returns it when it is to be sent now, and `None` when it
    /// waits for the one on its way.
    fn push(&mut self, patch: Value) -> Option<Value> {
        self.unsettled.push(patch.clone());
        self.order.write(patch)
    }

    /// The patch on its way was answered. Returns the next one to send;
    /// `None` means every patch has been answered.
    fn answered(&mut self) -> Option<Value> {
        let next = self.order.written();
        if next.is_none() {
            self.unsettled.clear();
        }
        next
    }

    /// `snapshot` with the unsettled patches on top of the UI state it
    /// holds. A list such as the dismissed callouts (BLK-09) is replaced
    /// whole, so the next change must be built on the one shown, not on a
    /// read that is behind it.
    pub(super) fn over(&self, snapshot: Snapshot) -> Snapshot {
        self.unsettled
            .iter()
            .fold(snapshot, |shown, patch| shown.with_ui_state_patch(patch))
    }
}

impl SettingsStore {
    /// Merge `patch` into `Status.uiState` (`UpdateUiState`): show it now,
    /// send it after the patches made before it (SET-08).
    pub fn update_ui_state(&self, patch: &Value) {
        if self.imp().quitting.get() {
            return;
        }
        let next = self.with_snapshot(|snapshot| snapshot.with_ui_state_patch(patch));
        if self.offline() {
            self.show(next);
            return;
        }
        let due = self.imp().ui.borrow_mut().push(patch.clone());
        self.show(next);
        if let Some(patch) = due {
            self.send_ui_state(&patch);
        }
    }

    /// Send `patch` to the service; [`Self::ui_state_answered`] gets the
    /// answer.
    fn send_ui_state(&self, patch: &Value) {
        let text = patch.to_string();
        let store = self.downgrade();
        service::request(
            move |proxy| async move { proxy.update_ui_state(&text).await },
            move |result| {
                if let Some(store) = store.upgrade() {
                    store.ui_state_answered(result);
                }
            },
        );
    }

    /// The service's answer, `result`, to the patch on its way. A refused
    /// one is shown and does not hold back the rest: each sets whole values.
    /// After the last, reads what the service holds.
    fn ui_state_answered(&self, result: Result<(), Error>) {
        if self.offline() {
            return;
        }
        let next = self.imp().ui.borrow_mut().answered();
        if let Err(error) = result {
            self.write_failed(&error);
        }
        match next {
            Some(patch) => self.send_ui_state(&patch),
            None => self.poll(),
        }
    }
}

#[cfg(test)]
mod tests {
    use wye_ui_model::settings::patch;

    use super::*;

    /// The last page shown over a read that knows none of `writes`.
    fn page(writes: &UiWrites) -> Option<String> {
        writes.over(Snapshot::default()).status.ui_state.last_page
    }

    #[test]
    fn set_08_ui_state_patches_go_one_at_a_time_and_stay_over_reads() {
        let mut writes = UiWrites::default();
        let (browsers, advanced) = (patch::last_page("browsers"), patch::last_page("advanced"));
        assert_eq!(writes.push(browsers.clone()), Some(browsers));
        assert_eq!(writes.push(advanced.clone()), None, "waits for the first");
        assert_eq!(page(&writes).as_deref(), Some("advanced"));
        assert_eq!(writes.answered(), Some(advanced));
        assert_eq!(page(&writes).as_deref(), Some("advanced"));
        assert_eq!(writes.answered(), None);
        assert_eq!(page(&writes), None, "the service's answer counts again");
    }
}
