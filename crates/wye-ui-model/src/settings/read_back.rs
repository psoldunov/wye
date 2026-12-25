//! The read after an accepted write (SET-06). It only shows what the service
//! holds, so it is not waited for long: a change queued behind the write, and
//! a quit, wait for this read too. When it is given up, the revision
//! `UpdateConfig` answered still places the next change. Both hosts save
//! through [`save_read_back`], so the limit sits in one place.

use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use wye_api::Error;

use super::save::{self, Change, ConfigApi};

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

/// What `call`, the read that decides whether a change may be sent, answers
/// within [`READ_BACK_LIMIT`]. Nothing was written yet, so a service that does
/// not answer fails the change instead of holding every save behind it.
///
/// # Errors
///
/// The call's own, or `Failed` when it takes longer.
#[allow(
    dead_code,
    reason = "wye-gtk compiles this file whole, and its saves do not preflight a list"
)]
pub async fn before_write<T>(call: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(READ_BACK_LIMIT, call)
        .await
        .map_err(|_| Error::failed("Wye did not answer; the change was not saved."))?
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

/// The service's `ConfigApi` for one save, whose read after the write is
/// bounded ([`ReadBack`]).
pub struct Saving<'a, A> {
    api: &'a A,
    read: ReadBack,
}

impl<A: ConfigApi> ConfigApi for Saving<'_, A> {
    /// `UpdateConfig` with `patch` on revision `base`; the new revision.
    ///
    /// # Errors
    ///
    /// The service's.
    async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
        self.read.write(self.api.update_config(patch, base)).await
    }

    /// `GetConfig`; the configuration and its revision.
    ///
    /// # Errors
    ///
    /// The service's, or `Failed` when the read after a write is given up.
    async fn get_config(&self) -> Result<(String, u64), Error> {
        self.read.config(self.api.get_config()).await
    }
}

/// What the service holds after a save.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    /// The configuration, as it was read back or as the patch leaves it.
    pub config: String,
    /// Its revision; out of date when the read back did not answer.
    pub revision: u64,
    /// The revision of the write when it was not read back.
    pub unread: Option<u64>,
}

/// [`save::save`] for `change` through `api`, with the read after the write
/// bounded by [`READ_BACK_LIMIT`] (SET-06). A change queued behind one whose
/// read was given up goes out on `unread` ([`rebased_unread`]), so it is not
/// refused for a revision the service moved past.
///
/// # Errors
///
/// As [`save::save`].
pub async fn save_read_back<A: ConfigApi>(api: &A, change: &Change) -> Result<Saved, Error> {
    let api = Saving {
        api,
        read: ReadBack::default(),
    };
    let (config, revision) = save::save(&api, change).await?;
    Ok(Saved {
        config,
        revision,
        unread: api.read.unread(),
    })
}
