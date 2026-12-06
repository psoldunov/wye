//! The read after an accepted write (SET-06). It only shows what the service
//! holds, so it is not waited for long: a change queued behind the write, and
//! a quit, wait for this read too. When it is given up, the revision
//! `UpdateConfig` answered still places the next change.

use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use wye_api::Error;

use super::save::{self, Change};

/// How long the read after an accepted write may take. A healthy service
/// answers in milliseconds, and both write queues give up a quit's drain
/// after five seconds.
pub const READ_BACK_LIMIT: Duration = Duration::from_secs(1);

/// What one change's calls found out.
#[derive(Debug, Default, Clone, Copy)]
struct Seen {
    /// The revision `UpdateConfig` answered.
    written: Option<u64>,
    /// The read after it did not answer.
    unread: bool,
}

/// One change's write and the read after it.
#[derive(Debug, Default)]
pub struct ReadBack(Mutex<Seen>);

impl ReadBack {
    /// What was seen so far.
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run the `UpdateConfig` `call` and keep the revision it answers, which
    /// is returned.
    ///
    /// # Errors
    ///
    /// The call's own.
    pub async fn write(
        &self,
        call: impl Future<Output = Result<u64, Error>>,
    ) -> Result<u64, Error> {
        let revision = call.await?;
        self.seen().written = Some(revision);
        Ok(revision)
    }

    /// What the `GetConfig` `call` answers. Once a write was accepted it has
    /// [`READ_BACK_LIMIT`]; before that it is part of the write and is waited
    /// for.
    ///
    /// # Errors
    ///
    /// The call's own, or `Failed` when the read after a write is given up.
    pub async fn config<T>(
        &self,
        call: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        if self.seen().written.is_none() {
            return call.await;
        }
        let answer = after_write(call).await;
        if answer.is_err() {
            self.seen().unread = true;
        }
        answer
    }

    /// The revision of the accepted write whose read did not answer; `None`
    /// when it did, or nothing was written.
    pub fn unread(&self) -> Option<u64> {
        let seen = *self.seen();
        seen.written.filter(|_| seen.unread)
    }
}

/// What `call`, a read after a change the service accepted, answers within
/// [`READ_BACK_LIMIT`].
///
/// # Errors
///
/// The call's own, or `Failed` when it takes longer.
pub async fn after_write<T>(call: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(READ_BACK_LIMIT, call)
        .await
        .map_err(|_| Error::failed("Wye did not answer after saving the change."))?
}

/// `change`, queued behind a write the service accepted as revision `written`
/// and did not read back, as it is to be sent: on `written` only when its
/// patch replaces no list. What the window holds then is its own preview, and
/// the service may have rewritten a list as it saved (it gives rules their
/// IDs, RUL-25). A change with a list keeps its base, so the service refuses
/// it and [`save::save`] sends it again only after reading the same list there
/// (SET-06).
#[must_use]
pub fn rebased_unread(change: Change, written: u64) -> Change {
    if change.base_revision == 0 || !save::array_paths(&change.patch).is_empty() {
        return change;
    }
    Change {
        base_revision: written,
        ..change
    }
}
