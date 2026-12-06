//! The configuration: `GetConfig`, `UpdateConfig`, `SetPrimary`,
//! `GetDefaults` and the `ConfigRevision` property (SET-06, TRAY-11, KEY-04).
//!
//! The service keeps the configuration in memory and reloads it when the
//! file changes ([`reload`], called by [`crate::watch`]). Writes keep the
//! existing contract: re-serialise only when `Loaded::is_lossless`,
//! atomically. A broken file keeps the last good configuration and reports
//! it in `Status` (risk 16).

mod cache;
mod defaults;
pub(crate) mod effects;
mod update;

use std::hash::{BuildHasher as _, RandomState};
use std::sync::{Arc, PoisonError, RwLock};

use serde_json::Value;
use wye_api::{Error, json};
use wye_core::Target;

pub(crate) use self::cache::Current;
use super::Result;
use super::link::Snapshot;
use crate::context::{ServiceContext, blocking};
use crate::platform::Platform;

/// What this topic keeps between calls.
#[derive(Debug, Default)]
pub struct State {
    current: RwLock<Option<Arc<Current>>>,
    /// Serialises loads and writes, so a reload never interleaves with a
    /// save.
    writing: tokio::sync::Mutex<()>,
    /// One delivery of platform effects at a time ([`effects`]). Taken
    /// after `writing` or alone, never before it.
    effects: tokio::sync::Mutex<()>,
}

impl State {
    pub(crate) fn new(_platform: &Platform) -> Self {
        Self::default()
    }

    fn get(&self) -> Option<Arc<Current>> {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(&self, current: Arc<Current>) {
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = Some(current);
    }
}

/// The configuration in use, read on first use and again whenever the
/// environment changes.
///
/// # Errors
///
/// `Failed` when there is no home directory.
pub(crate) async fn current(ctx: &ServiceContext) -> Result<Arc<Current>> {
    let environment = ctx.environment()?;
    if let Some(current) = ctx.config().get()
        && Arc::ptr_eq(&current.environment, &environment)
    {
        return Ok(current);
    }
    reload(ctx).await
}

/// A turn among the effects of configuration changes of the service `ctx`,
/// and the configuration committed once it is held: until the guard drops, no
/// change is acted on, so work done from that configuration cannot overtake a
/// newer one's effects (SET-06).
///
/// # Errors
///
/// As [`current`].
pub(crate) async fn effects_turn(
    ctx: &ServiceContext,
) -> Result<(tokio::sync::MutexGuard<'_, ()>, Arc<Current>)> {
    let loaded = current(ctx).await?;
    let turn = ctx.config().effects.lock().await;
    let latest = ctx.config().get().unwrap_or(loaded);
    Ok((turn, latest))
}

/// Read the file again and keep what it says (SET-06 reload, risk 16).
/// Clients hear about it only when something changed.
///
/// # Errors
///
/// `Failed` when there is no home directory.
pub(crate) async fn reload(ctx: &ServiceContext) -> Result<Arc<Current>> {
    let _writing = ctx.config().writing.lock().await;
    reload_locked(ctx).await.map(|(current, _)| current)
}

/// Maximum initial revision, leaving room for increments within the range
/// of integers that JavaScript represents exactly.
const FIRST_REVISIONS: u64 = 1 << 52;

/// Returns a random SET-06 revision seed independent of wall time. Zero is
/// reserved for writes that skip the revision check.
fn first_revision() -> u64 {
    RandomState::new().hash_one(std::process::id()) % FIRST_REVISIONS + 1
}

/// [`reload`] for a caller that holds `writing`; also says whether the
/// file said something new. The result contains the current snapshot and
/// whether it was replaced.
///
/// # Errors
///
/// As [`reload`].
async fn reload_locked(ctx: &ServiceContext) -> Result<(Arc<Current>, bool)> {
    let environment = ctx.environment()?;
    let before = ctx.config().get();
    let last_good = before.clone();
    let loaded = blocking(move || cache::load(environment, last_good.as_deref())).await?;
    if let Some(before) = &before
        && before.same_as(&loaded)
    {
        return Ok((before.clone(), false));
    }
    let revision = before
        .as_ref()
        .map_or_else(first_revision, |before| before.revision + 1);
    let current = Arc::new(Current { revision, ..loaded });
    ctx.config().set(current.clone());
    effects::announce(ctx, before.as_deref(), &current, false).await;
    Ok((current, true))
}

/// The `ConfigRevision` property; 0 before the file could be read at all.
pub async fn revision(ctx: &ServiceContext) -> u64 {
    current(ctx).await.map_or(0, |current| current.revision)
}

/// `dev.soldunov.wye1.GetConfig`: the configuration as JSON, in the file's
/// shape (kebab-case keys), and its revision.
pub async fn get_config(ctx: &ServiceContext) -> Result<(String, u64)> {
    let current = current(ctx).await?;
    Ok((json::encode(&current.config)?, current.revision))
}

/// `dev.soldunov.wye1.UpdateConfig` (SET-06): RFC 7386 merge patch; returns
/// the new revision.
pub async fn update_config(
    ctx: &ServiceContext,
    merge_patch: &str,
    base_revision: u64,
) -> Result<u64> {
    let patch: Value = serde_json::from_str(merge_patch)
        .map_err(|error| Error::invalid_args(format!("merge patch: {error}")))?;
    apply_patch(ctx, &patch, base_revision).await
}

/// Apply `patch` and save (SET-06). A patch that changes nothing writes
/// nothing and keeps the revision.
///
/// # Errors
///
/// `Conflict`, `ReadOnly`, `NotLossless`, `InvalidArgs` (see
/// `docs/dbus-api.md`), `Failed` when the file cannot be written.
pub(crate) async fn apply_patch(
    ctx: &ServiceContext,
    patch: &Value,
    base_revision: u64,
) -> Result<u64> {
    current(ctx).await?;
    let writing = ctx.config().writing.lock().await;
    // SET-06: patch what the file says now, not what was read last. An edit
    // the watcher has not reloaded yet (or cannot, without a watcher) would
    // otherwise be overwritten. A caller that named a revision reloads and
    // tries again; revision 0 ("no check", `SetPrimary`) patches the edit.
    let (before, changed) = reload_locked(ctx).await?;
    if changed && base_revision != 0 {
        return Err(Error::Conflict(format!(
            "{} changed on disk (now revision {}); reload and try again",
            before.environment.config.display(),
            before.revision
        )));
    }
    update::writable(&before, base_revision)?;
    let checked = update::check(&before, patch)?;
    if checked.loaded.config == before.config {
        drop(writing);
        // GEN-01: confirming the default ("launch at login" on) still
        // creates the entry.
        effects::sync_autostart(ctx, &before).await;
        return Ok(before.revision);
    }
    let file = before.environment.config.clone();
    let text = checked.text;
    blocking(move || wye_desktop::atomic::write(&file, text.as_bytes(), Some(&file)))
        .await?
        .map_err(|error| {
            Error::failed(format!(
                "cannot save {}: {error}",
                before.environment.config.display()
            ))
        })?;
    let after = Arc::new(cache::from_loaded(
        before.environment.clone(),
        checked.loaded,
        before.writable,
        before.revision + 1,
    ));
    ctx.config().set(after.clone());
    drop(writing);
    effects::announce(ctx, Some(&before), &after, true).await;
    Ok(after.revision)
}

/// Whether `current` may be saved at all (`ReadOnly`, `NotLossless`), for
/// callers that prepare files before patching.
///
/// # Errors
///
/// See [`apply_patch`].
pub(crate) fn check_writable(current: &Current) -> Result<()> {
    update::writable(current, 0)
}

/// `dev.soldunov.wye1.SetPrimary` (TRAY-11): `browsers.primary`.
pub async fn set_primary(ctx: &ServiceContext, target: &str) -> Result<()> {
    let target: Target = json::decode("target", target)?;
    let patch = serde_json::json!({
        "browsers": { "primary": wye_core::merge_patch::target_patch(&target) }
    });
    apply_patch(ctx, &patch, 0).await.map(|_| ())
}

/// `dev.soldunov.wye1.GetDefaults` (KEY-04).
#[allow(
    clippy::unused_async,
    reason = "the bus layer awaits every topic function; this one reads nothing"
)]
pub async fn get_defaults(_ctx: &ServiceContext, section: &str) -> Result<String> {
    json::encode(&defaults::section(section)?)
}

/// Everything one link is routed with: the cached configuration and
/// inventory, and the browser Wye replaced as the default. This replaces
/// reading the files for every link (`Snapshot::load`).
///
/// # Errors
///
/// `Failed` when there is no home directory.
pub(crate) async fn snapshot(ctx: &ServiceContext) -> Result<Snapshot> {
    let config = current(ctx).await?;
    let inventory = super::inventory::current(ctx).await?;
    let state = super::state::load(ctx).await.unwrap_or_default();
    Ok(Snapshot {
        pipeline: Arc::clone(&config.pipeline),
        inventory: Arc::clone(&inventory.inventory),
        previous_default: state.previous_default_browser.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn set06_revision_seeds_do_not_share_a_clock_tick() {
        let seeds: HashSet<_> = (0..32).map(|_| first_revision()).collect();
        assert_eq!(seeds.len(), 32);
        assert!(
            seeds
                .into_iter()
                .all(|seed| (1..=FIRST_REVISIONS).contains(&seed))
        );
    }

    #[test]
    fn set06_first_revisions_do_not_follow_the_clock() {
        let drawn: HashSet<_> = (0..1000).map(|_| first_revision()).collect();
        assert_eq!(drawn.len(), 1000, "drawn within moments of each other");
        assert!(
            drawn
                .iter()
                .all(|revision| (1..=FIRST_REVISIONS).contains(revision))
        );
    }
}
