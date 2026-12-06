//! Saving a merge patch with `UpdateConfig` (SET-06), for every window that
//! writes the configuration: Settings, first run, the Rules page and
//! History. One place decides what a stale `base_revision` (`Conflict`)
//! means for the change.
//!
//! RFC 7386 replaces arrays, so a patch that carries one (the rule list, the
//! shown browsers, a list of key bindings) was built from the whole array the
//! window saw. Re-sending it on a newer revision is safe only when that
//! array did not change in between: re-running the change on the same input
//! gives the same patch. When the array did change, re-running an edit that
//! names entries by position (move rule 3, toggle the second browser) would
//! touch the wrong entry, so the save is refused with
//! [`Error::Conflict`] and the window reloads. A patch without arrays touches
//! only its own keys and is sent again as it is.

use std::future::Future;
use std::time::Duration;

use serde_json::Value;
use wye_api::Error;
use wye_api::proxy::Wye1Proxy;
use wye_core::merge_patch;

/// What the service answers when a save is refused because another writer
/// changed the same list. The window shows its own sentence for `Conflict`.
pub const CHANGED_ELSEWHERE: &str = "changed elsewhere";

/// How long the read after an accepted write may take (SET-06). It only shows what the service holds, and a change
/// queued behind this one and a quit both wait for it; a healthy service answers in milliseconds, and the quit's
/// drain gives up after five seconds. Same limit as wye-gtk's `READ_BACK_LIMIT`.
pub const READ_BACK_LIMIT: Duration = Duration::from_secs(1);

/// The two calls a save makes.
pub trait ConfigApi: Sync {
    fn update_config(
        &self,
        patch: &str,
        base: u64,
    ) -> impl Future<Output = Result<u64, Error>> + Send;
    fn get_config(&self) -> impl Future<Output = Result<(String, u64), Error>> + Send;
}

impl ConfigApi for Wye1Proxy<'_> {
    async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
        Wye1Proxy::update_config(self, patch, base).await
    }

    async fn get_config(&self) -> Result<(String, u64), Error> {
        Wye1Proxy::get_config(self).await
    }
}

/// One change to save.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// The merge patch.
    pub patch: Value,
    /// The revision the window read; 0 skips the check.
    pub base_revision: u64,
    /// The configuration the patch was built from, to tell whether its
    /// arrays changed on the way (see the module docs). `Value::Null` when
    /// the caller has none: a patch with arrays is then sent again only
    /// where the fresh configuration has no such array either.
    pub base_config: Value,
}

impl Change {
    /// A patch that sets values outright, not built from the old ones (a
    /// switch, a chosen target): safe to send again on any revision.
    #[must_use]
    pub fn unchecked(patch: Value) -> Self {
        Self {
            patch,
            base_revision: 0,
            base_config: Value::Null,
        }
    }

    /// This change, which waited behind a save the service answered with the
    /// configuration `held` (its text) at `revision`. When no list the patch
    /// replaces differs there from the one it was built from, it goes out on
    /// `revision`, which spares the conflict and the resend [`save`] would
    /// make anyway. Otherwise, and for a change that skips the check, it is
    /// returned as it is, for the service to refuse and [`save`] to judge.
    #[must_use]
    pub fn rebased(self, held: &str, revision: u64) -> Self {
        if self.base_revision == 0 || !safe_to_resend(&self, held) {
            return self;
        }
        Self {
            base_revision: revision,
            ..self
        }
    }
}

/// Save `change`; returns the configuration and revision the service holds
/// afterwards.
///
/// Once `UpdateConfig` took the change it is saved, so a `GetConfig` that
/// fails, or takes longer than [`READ_BACK_LIMIT`], then does not make it a failed save: a window told so keeps its
/// editor open, and saving again adds a new rule twice. The answer is then
/// the patch applied to the configuration it went onto, with the revision
/// from before the write. That revision is out of date on purpose: the
/// window's next read fetches the configuration, and a change built on this
/// answer is still checked.
///
/// # Errors
///
/// `ReadOnly`, `NotLossless`, `InvalidArgs`; `Conflict` when a list the
/// patch replaces changed elsewhere, or when the retry is stale again.
pub async fn save<A: ConfigApi>(api: &A, change: &Change) -> Result<(String, u64), Error> {
    let (onto, revision) = update(api, change).await?;
    let read = tokio::time::timeout(READ_BACK_LIMIT, api.get_config())
        .await
        .unwrap_or_else(|_| Err(Error::failed("the read after the write timed out")));
    Ok(read.unwrap_or_else(|error| {
        tracing::warn!(%error, "saved, but the configuration cannot be read back");
        (
            merge_patch::apply(&onto, &change.patch).to_string(),
            revision,
        )
    }))
}

/// `UpdateConfig` for `change`, sent again on a fresh revision after a
/// `Conflict` when that is safe. Returns the configuration and revision the
/// service took it on.
///
/// # Errors
///
/// As [`save`].
async fn update<A: ConfigApi>(api: &A, change: &Change) -> Result<(Value, u64), Error> {
    let text = change.patch.to_string();
    match api.update_config(&text, change.base_revision).await {
        Ok(_) => Ok((change.base_config.clone(), change.base_revision)),
        Err(Error::Conflict(reason)) => {
            tracing::debug!(%reason, "the configuration changed under this window");
            let (fresh, revision) = api.get_config().await?;
            if !safe_to_resend(change, &fresh) {
                return Err(Error::Conflict(CHANGED_ELSEWHERE.to_owned()));
            }
            api.update_config(&text, revision).await?;
            Ok((serde_json::from_str(&fresh).unwrap_or_default(), revision))
        }
        Err(error) => Err(error),
    }
}

/// Whether every array `change.patch` replaces is the same in `fresh` (the
/// configuration's text now) as in the configuration it was built from.
pub(crate) fn safe_to_resend(change: &Change, fresh: &str) -> bool {
    let arrays = array_paths(&change.patch);
    if arrays.is_empty() {
        return true;
    }
    let Ok(fresh) = serde_json::from_str::<Value>(fresh) else {
        return false;
    };
    // Missing in both counts as unchanged: a list the file never had, such
    // as the first shown browser added to an empty configuration.
    arrays
        .iter()
        .all(|path| fresh.pointer(path) == change.base_config.pointer(path))
}

/// JSON pointers to the arrays `patch` sets (arrays are replaced whole, so
/// nothing below one is a separate change).
pub(crate) fn array_paths(patch: &Value) -> Vec<String> {
    /// Adds to `found` the pointers to the arrays in `value`, which sits at
    /// the pointer `at`.
    fn walk(value: &Value, at: &str, found: &mut Vec<String>) {
        match value {
            Value::Array(_) => found.push(at.to_owned()),
            Value::Object(map) => {
                for (key, child) in map {
                    let escaped = key.replace('~', "~0").replace('/', "~1");
                    walk(child, &format!("{at}/{escaped}"), found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(patch, "", &mut found);
    found
}

#[cfg(test)]
mod tests;
