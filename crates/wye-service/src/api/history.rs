//! History: `GetHistory`, `ClearHistory`, `DeleteHistoryEntry`,
//! `ReopenHistoryEntry`, the `HistoryRevision` property, and [`record`],
//! which the link path calls for every opened link (DLG-HIS-01 to
//! DLG-HIS-04, PIPE-16, ADV-09, TRAY-15).
//!
//! Stored as JSON in `$XDG_STATE_HOME/wye/history.json`, 100 entries
//! (decision 10). While history is off nothing is recorded (ADV-09).

mod store;
mod view;

pub(crate) use view::target_name;

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use wye_api::actions::Reopen;
use wye_api::{Error, context, json};
use wye_core::history::{History, HistoryEntry};
use wye_core::pipeline::EntryPoint;
use wye_desktop::launch::Activation;
use zbus::zvariant::{OwnedValue, Value};

use super::{Caller, Dict, Result};
use crate::api::link::{Environment, Plan, Snapshot};
use crate::bus::Property;
use crate::context::{ServiceContext, blocking};
use crate::platform::Platform;

/// The history in memory and the files it belongs to.
#[derive(Debug)]
struct Stored {
    environment: Arc<Environment>,
    history: History,
    revision: u64,
}

/// What this topic keeps between calls.
#[derive(Debug, Default)]
pub struct State {
    current: RwLock<Option<Arc<Stored>>>,
    /// One load or change at a time, so no entry is lost between load and
    /// save and a late read never replaces a newer history.
    writing: tokio::sync::Mutex<()>,
}

impl State {
    /// An empty state; the platform is not needed.
    pub(crate) fn new(_platform: &Platform) -> Self {
        Self::default()
    }

    /// The history in memory, when it belongs to `environment`.
    fn cached(&self, environment: &Arc<Environment>) -> Option<Arc<Stored>> {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .filter(|stored| Arc::ptr_eq(&stored.environment, environment))
    }

    /// Keep `stored` as the history in memory.
    fn set(&self, stored: Arc<Stored>) {
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = Some(stored);
    }
}

/// The history in use, read from its file on first use.
///
/// # Errors
///
/// `Failed` when there is no home directory or the file cannot be read.
async fn current(ctx: &ServiceContext) -> Result<Arc<Stored>> {
    if let Some(stored) = ctx.history().cached(&ctx.environment()?) {
        return Ok(stored);
    }
    let _writing = ctx.history().writing.lock().await;
    current_locked(ctx).await
}

/// [`current`] for a caller that holds `writing`.
///
/// # Errors
///
/// As [`current`].
async fn current_locked(ctx: &ServiceContext) -> Result<Arc<Stored>> {
    let environment = ctx.environment()?;
    if let Some(stored) = ctx.history().cached(&environment) {
        return Ok(stored);
    }
    let path = store::path(&environment);
    let history = blocking(move || store::load(&path)).await??;
    let stored = Arc::new(Stored {
        environment,
        history,
        revision: 1,
    });
    ctx.history().set(stored.clone());
    Ok(stored)
}

/// Change the history with `change`, save it and announce it.
///
/// # Errors
///
/// `Failed` when the history cannot be read or saved.
async fn change(ctx: &ServiceContext, change: impl FnOnce(&History) -> History) -> Result<()> {
    let _writing = ctx.history().writing.lock().await;
    change_locked(ctx, change).await
}

/// [`change`] for a caller that holds `writing`. The tray is announced too:
/// its "Recent Links" follow the history (TRAY-15).
///
/// # Errors
///
/// As [`change`].
async fn change_locked(
    ctx: &ServiceContext,
    change: impl FnOnce(&History) -> History,
) -> Result<()> {
    let before = current_locked(ctx).await?;
    let history = change(&before.history);
    if history == before.history {
        return Ok(());
    }
    let path = store::path(&before.environment);
    let saved = history.clone();
    blocking(move || store::save(&path, &saved)).await??;
    ctx.history().set(Arc::new(Stored {
        environment: before.environment.clone(),
        history,
        revision: before.revision + 1,
    }));
    super::config::effects::changed(ctx, Property::HistoryRevision);
    super::config::effects::changed(ctx, Property::Tray);
    Ok(())
}

/// PIPE-16: record one opened link, built by the link path when it planned
/// the launch (with `time` 0, stamped now). The source app is remembered for
/// the app chooser either way (DLG-APP-02); the link is stored only while
/// history is on (ADV-09). Failures are logged: history never fails a link.
pub(crate) async fn record_entry(ctx: &ServiceContext, entry: HistoryEntry) {
    if let Some(source) = entry
        .source
        .as_deref()
        .filter(|source| source.ends_with(".desktop"))
    {
        super::inventory::remember_source(ctx, source);
    }
    if let Err(error) = record_while_on(ctx, entry).await {
        tracing::warn!(%error, "cannot record the link in the history");
    }
}

/// Store `entry`, stamped now when its `time` is 0, if history is on.
///
/// # Remarks
///
/// The setting is read once it is this write's turn: a record that waited
/// while history was switched off and cleared must not write (ADV-09).
///
/// # Errors
///
/// `Failed` when the configuration or the history cannot be read, or the
/// history cannot be saved.
async fn record_while_on(ctx: &ServiceContext, entry: HistoryEntry) -> Result<()> {
    let _writing = ctx.history().writing.lock().await;
    if !super::config::current(ctx).await?.config.advanced.history {
        return Ok(());
    }
    let time = if entry.time == 0 { now() } else { entry.time };
    let entry = HistoryEntry { time, ..entry };
    change_locked(ctx, |history| history.record(entry)).await
}

/// Seconds since the Unix epoch.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// The `HistoryRevision` property; 0 before the history could be read.
pub async fn revision(ctx: &ServiceContext) -> u64 {
    current(ctx).await.map_or(0, |stored| stored.revision)
}

/// TRAY-15: the `limit` newest entries as `(id, opened link)`, newest first,
/// without naming their targets as `GetHistory` does; none while history is
/// off.
///
/// # Errors
///
/// `Failed` when the configuration or the history cannot be read.
pub(crate) async fn newest(ctx: &ServiceContext, limit: usize) -> Result<Vec<(u64, String)>> {
    if !super::config::current(ctx).await?.config.advanced.history {
        return Ok(Vec::new());
    }
    let stored = current(ctx).await?;
    Ok(stored
        .history
        .entries()
        .iter()
        .take(limit)
        .map(|entry| (entry.id, entry.url.clone()))
        .collect())
}

/// `dev.soldunov.wye1.GetHistory`: JSON [`wye_api::history::History`].
pub async fn get_history(ctx: &ServiceContext) -> Result<String> {
    let stored = current(ctx).await?;
    let config = super::config::current(ctx).await?;
    let scan = super::inventory::current(ctx).await?;
    let locale = &scan.environment.xdg.locale;
    let catalog = super::inventory::targets::catalog(
        &scan.inventory,
        locale,
        &config.config,
        config.pipeline.services(),
    );
    json::encode(&wye_api::history::History {
        enabled: config.config.advanced.history,
        entries: stored
            .history
            .entries()
            .iter()
            .map(|entry| view::entry(entry, &catalog, &scan.inventory, locale))
            .collect(),
    })
}

/// `dev.soldunov.wye1.ClearHistory` (DLG-HIS-01, ADV-09): every stored link,
/// a set-aside copy of an unusable file included.
///
/// # Errors
///
/// `Failed` when the history cannot be read, saved or removed.
pub async fn clear_history(ctx: &ServiceContext) -> Result<()> {
    change(ctx, History::cleared).await?;
    let environment = ctx.environment()?;
    let path = store::path(&environment);
    blocking(move || store::discard_backups(&path)).await?
}

/// `dev.soldunov.wye1.DeleteHistoryEntry` (DLG-HIS-03).
pub async fn delete_history_entry(ctx: &ServiceContext, id: u64) -> Result<()> {
    found(ctx, id).await?;
    change(ctx, |history| history.remove(id)).await
}

/// `dev.soldunov.wye1.ReopenHistoryEntry` ([`wye_api::actions::Reopen`],
/// DLG-HIS-03, TRAY-15): the link again, in the picker or in the target it
/// opened in. It enters the pipeline like a link from the CLI, so the
/// reopened link is recorded again.
pub async fn reopen_history_entry(ctx: &ServiceContext, id: u64, how: &str) -> Result<()> {
    let how: Reopen = how
        .parse()
        .map_err(|error| Error::invalid_args(format!("{error}")))?;
    let entry = found(ctx, id).await?;
    let force = match how {
        Reopen::Picker => context::Force::Picker,
        Reopen::SameTarget => context::Force::None,
    };
    if how == Reopen::SameTarget && entry.target.is_concrete() {
        return reopen_in(ctx, entry).await;
    }
    let link = link_context(context::Entry::Cli, force)?;
    super::link::open_link(ctx, &Caller::default(), &entry.url, &link).await
}

/// Open `entry`'s link in the target it opened in before.
///
/// # Errors
///
/// `Failed` when the target cannot be started.
async fn reopen_in(ctx: &ServiceContext, entry: HistoryEntry) -> Result<()> {
    let snapshot = super::config::snapshot(ctx).await?;
    let plan = blocking(move || reopen_plan(&snapshot, &entry)).await?;
    super::link::open_plan(ctx, plan, &Activation::default()).await
}

/// The plan that opens `entry` again with `snapshot`. The stored link is the
/// one before the hand-over, so it is translated for the target again
/// (LAUNCH-02), and a successful launch is recorded as a new link from the
/// CLI (PIPE-16).
fn reopen_plan(snapshot: &Snapshot, entry: &HistoryEntry) -> Plan {
    Plan {
        history: Some(HistoryEntry {
            id: 0,
            time: 0,
            entry: EntryPoint::Cli,
            source: None,
            ..entry.clone()
        }),
        ..super::link::plan_for(snapshot, &entry.target, &entry.url)
    }
}

async fn found(ctx: &ServiceContext, id: u64) -> Result<HistoryEntry> {
    current(ctx)
        .await?
        .history
        .get(id)
        .cloned()
        .ok_or_else(|| Error::NotFound(format!("there is no history entry {id}")))
}

/// An `OpenLink` context with `entry` and `force`.
fn link_context(entry: context::Entry, force: context::Force) -> Result<Dict> {
    let value = |text: &str| {
        OwnedValue::try_from(Value::from(text))
            .map_err(|error| Error::failed(format!("cannot build the link context: {error}")))
    };
    Ok(HashMap::from([
        (context::ENTRY.to_owned(), value(entry.as_str())?),
        (context::FORCE.to_owned(), value(force.as_str())?),
    ]))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use wye_core::history::Reason;
    use wye_core::{DesktopId, Target};

    use super::*;
    use crate::platform::fake::FakePlatform;

    /// A service context over a temporary home with `config` as its file.
    fn context(home: &std::path::Path, config: &str) -> ServiceContext {
        context_on(&FakePlatform::default(), home, config)
    }

    /// [`context`] over the fakes in `fakes`.
    fn context_on(fakes: &FakePlatform, home: &std::path::Path, config: &str) -> ServiceContext {
        let ctx = ServiceContext::new(fakes.platform());
        let root = home.to_owned();
        let environment = Environment::from_lookup(move |name| {
            (name == "HOME").then(|| std::ffi::OsString::from(root.clone()))
        })
        .expect("home");
        let file = environment.config.clone();
        std::fs::create_dir_all(file.parent().expect("parent")).expect("dir");
        std::fs::write(&file, config).expect("written");
        ctx.set_environment(environment);
        ctx
    }

    /// A link from Konsole, not stamped yet.
    fn opened() -> HistoryEntry {
        HistoryEntry {
            id: 0,
            time: 0,
            original: "https://example.com/".to_owned(),
            url: "https://example.com/".to_owned(),
            entry: EntryPoint::Handler,
            source: Some("org.kde.konsole.desktop".to_owned()),
            target: Target::Picker,
            reason: Reason::Picker,
            expanded: false,
            cleaned: false,
            transformed: false,
        }
    }

    #[tokio::test]
    async fn adv09_nothing_is_recorded_while_history_is_off() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = context(home.path(), "");
        record_entry(&ctx, opened()).await;
        assert_eq!(current(&ctx).await.expect("history").history.entries(), []);
        let recent = ctx.inventory().recent_sources();
        assert_eq!(recent, ["org.kde.konsole.desktop"], "DLG-APP-02 either way");
    }

    #[tokio::test]
    async fn pipe16_a_link_is_recorded_and_saved_while_history_is_on() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = context(home.path(), "[advanced]\nhistory = true\n");
        record_entry(&ctx, opened()).await;
        let stored = current(&ctx).await.expect("history");
        assert_eq!(stored.history.entries().len(), 1);
        assert!(stored.history.entries()[0].time > 0, "stamped");
        let path = store::path(&ctx.environment().expect("environment"));
        let saved = store::load(&path).expect("readable");
        assert_eq!(saved, stored.history, "saved atomically");
    }

    #[tokio::test]
    async fn pipe16_the_first_read_waits_for_a_write_in_progress() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = context(home.path(), "");
        let writing = ctx.history().writing.lock().await;
        let early = tokio::time::timeout(Duration::from_millis(200), current(&ctx)).await;
        assert!(early.is_err(), "a read beside a write could replace it");
        drop(writing);
        current(&ctx).await.expect("history");
    }

    #[tokio::test]
    async fn adv09_a_record_waiting_while_history_is_switched_off_writes_nothing() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = context(home.path(), "[advanced]\nhistory = true\n");
        let writing = ctx.history().writing.lock().await;
        let recording = tokio::spawn({
            let ctx = ctx.clone();
            async move { record_entry(&ctx, opened()).await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        let off = serde_json::json!({"advanced": {"history": false}});
        crate::api::config::apply_patch(&ctx, &off, 0)
            .await
            .expect("saved");
        drop(writing);
        recording.await.expect("recorded or skipped");
        assert_eq!(current(&ctx).await.expect("history").history.entries(), []);
    }

    /// DLG-HIS-03 and PIPE-16: reopening translates the link and creates a history entry.
    #[tokio::test]
    async fn dlg_his_03_reopening_hands_the_link_over_again_and_records_it() {
        let home = tempfile::tempdir().expect("temp dir");
        let apps = home.path().join(".local/share/applications");
        std::fs::create_dir_all(&apps).expect("dir");
        std::fs::write(
            apps.join("spotify.desktop"),
            "[Desktop Entry]\nType=Application\nName=Spotify\nExec=spotify %u\n",
        )
        .expect("written");
        let fakes = FakePlatform::default();
        let ctx = context_on(&fakes, home.path(), "[advanced]\nhistory = true\n");
        let entry = HistoryEntry {
            url: "https://open.spotify.com/track/abc".to_owned(),
            target: Target::App(DesktopId::new("spotify.desktop").expect("an ID")),
            ..opened()
        };
        record_entry(&ctx, entry).await;
        let id = current(&ctx).await.expect("history").history.entries()[0].id;
        reopen_history_entry(&ctx, id, Reopen::SameTarget.as_str())
            .await
            .expect("reopened");
        let launched = fakes.launcher.launched();
        let argv = &launched.last().expect("launched").command.args;
        assert!(argv.contains(&"spotify:track:abc".to_owned()), "{argv:?}");
        let stored = current(&ctx).await.expect("history");
        assert_eq!(
            stored.history.entries().len(),
            2,
            "PIPE-16: the reopen is recorded"
        );
    }
}
