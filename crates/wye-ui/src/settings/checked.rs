//! What the Qt windows' queued saves ([`super::order`]) need besides their
//! order: a write that replaces a list has the list it was built from checked
//! as it is sent ([`checked_revision`]), a refused save takes the ones behind
//! it along ([`abandoned`]), and a read answered while UI state is still
//! being written keeps that state ([`keeping_ui_state`]).

use wye_api::Error;
use wye_api::status::Status;

use super::order::Order;
use super::read_back::before_write;
use super::save::{self, CHANGED_ELSEWHERE, Change, ConfigApi};
use super::snapshot::Snapshot;

/// The revision to send `change` on, now that the writes before it are
/// answered. A patch that replaces a list overwrites the whole list, and the
/// revision alone does not say the list is the one it was built from: first
/// run sends the choice behind a refused one, built on a state that holds the
/// refused change while the revision never moved. A revision could, in
/// theory, repeat a number, too. So the lists are compared with the
/// configuration the patch was built from, and the write goes out on the
/// revision read with it. Other patches keep their revision.
///
/// # Errors
///
/// `Conflict` when a list the patch replaces changed, what reading the
/// configuration returns, or `Failed` when that read is not answered in time
/// ([`before_write`]), so a stalled read does not hold the saves behind it.
pub async fn checked_revision<A: ConfigApi>(api: &A, change: &Change) -> Result<u64, Error> {
    if save::array_paths(&change.patch).is_empty() {
        return Ok(change.base_revision);
    }
    // shortcut: the service can be replaced between this read and the write
    // (milliseconds); address both to one unique bus name if that ever shows.
    let (fresh, revision) = before_write(api.get_config()).await?;
    if save::safe_to_resend(change, &fresh) {
        Ok(revision)
    } else {
        Err(Error::Conflict(CHANGED_ELSEWHERE.to_owned()))
    }
}

/// The save on its way was refused. The ones waiting in `order` were built on
/// it, so they go too, as in wye-gtk (SET-06). Returns them, oldest first,
/// and leaves `order` idle.
pub fn abandoned<W>(order: &mut Order<W>) -> Vec<W> {
    std::iter::from_fn(|| order.written()).collect()
}

/// `read` with the UI state `shown` holds, for a read answered while
/// `UpdateUiState` writes are still on their way: it does not have them yet
/// (SET-08, BLK-09).
#[must_use]
pub fn keeping_ui_state(read: Snapshot, shown: &Snapshot) -> Snapshot {
    Snapshot {
        status: Status {
            ui_state: shown.status.ui_state.clone(),
            ..read.status
        },
        ..read
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// A service that only has a configuration to read, always at revision 1.
    struct Owner(Value);

    #[allow(
        clippy::unused_async_trait_impl,
        reason = "the fake service answers at once; the trait's methods are async"
    )]
    impl ConfigApi for Owner {
        /// Not called: the check only reads.
        async fn update_config(&self, _patch: &str, _base: u64) -> Result<u64, Error> {
            Err(Error::failed("the check writes nothing"))
        }

        /// The configuration, at revision 1.
        async fn get_config(&self) -> Result<(String, u64), Error> {
            Ok((self.0.to_string(), 1))
        }
    }

    /// The answer of [`checked_revision`] for `patch`, built from `base` at
    /// `revision`, against a service holding `held`.
    async fn checked(held: Value, patch: Value, base: Value, revision: u64) -> Result<u64, Error> {
        let change = Change {
            patch,
            base_revision: revision,
            base_config: base,
        };
        checked_revision(&Owner(held), &change).await
    }

    #[tokio::test]
    async fn set_06_a_list_that_changed_under_the_same_revision_is_never_overwritten() {
        // Both services are at revision 1; the file changed in between.
        let answer = checked(
            json!({"rules": [{"name": "by hand"}]}),
            json!({"rules": []}),
            json!({"rules": [{"name": "old"}]}),
            1,
        )
        .await;
        assert!(matches!(answer, Err(Error::Conflict(_))), "{answer:?}");
    }

    /// A service that never answers `GetConfig`.
    struct Stalled;

    #[allow(
        clippy::unused_async_trait_impl,
        reason = "the fake service never answers; the trait's methods are async"
    )]
    impl ConfigApi for Stalled {
        /// Not called: the check only reads.
        async fn update_config(&self, _patch: &str, _base: u64) -> Result<u64, Error> {
            Err(Error::failed("the check writes nothing"))
        }

        /// Never answers.
        async fn get_config(&self) -> Result<(String, u64), Error> {
            std::future::pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn set_06_a_read_that_stalls_before_the_write_fails_the_change() {
        let change = Change {
            patch: json!({"rules": []}),
            base_revision: 3,
            base_config: json!({"rules": []}),
        };
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            checked_revision(&Stalled, &change),
        )
        .await
        .expect("the check gives up by itself");
        assert!(matches!(answer, Err(Error::Failed(_))), "{answer:?}");
    }

    #[tokio::test]
    async fn set_06_an_unchanged_list_is_written_on_the_revision_read() {
        let config = json!({"rules": [{"name": "old"}]});
        let answer = checked(config.clone(), json!({"rules": []}), config, 7).await;
        assert_eq!(answer.expect("unchanged"), 1);
    }

    #[tokio::test]
    async fn set_06_a_patch_without_lists_keeps_its_revision() {
        let patch = json!({"general": {"show-tray-icon": false}});
        let answer = checked(json!({}), patch, json!({}), 7).await;
        assert_eq!(answer.expect("no list"), 7);
    }

    #[test]
    fn set_08_a_read_keeps_the_ui_state_still_being_written() {
        let read = Snapshot {
            revision: 4,
            ..Snapshot::default().with_ui_state_patch(&json!({"lastPage": "rules"}))
        };
        let shown = Snapshot::default().with_ui_state_patch(&json!({"lastPage": "general"}));
        let next = keeping_ui_state(read, &shown);
        assert_eq!(next.status.ui_state, shown.status.ui_state);
        assert_eq!(next.revision, 4, "the rest is the read's");
    }

    #[test]
    fn set_06_a_refused_save_drops_the_ones_built_on_it() {
        let mut order = Order::default();
        assert_eq!(order.write("first"), Some("first"));
        order.write("second");
        order.write("third");
        assert_eq!(abandoned(&mut order), ["second", "third"]);
        assert!(order.is_idle());
        assert_eq!(order.write("later"), Some("later"));
    }
}
