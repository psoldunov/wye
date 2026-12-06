//! SCR-08: tell open editors when a script file changes on disk.
//!
//! The configuration directory is watched recursively (editors and
//! dotfile managers replace files, and `rules/` may appear later), and its
//! parent for the directory itself being replaced. After 100 ms of quiet a
//! changed script is read; when its text differs from what the watcher last
//! saw or `SetScript` last wrote, `ScriptFileChanged(scope)` is emitted.
//! The service's own `SetScript` writes are therefore silent, and reading a
//! script (`GetScript`) changes nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;
use wye_api::actions::ScriptScope;

use super::failures;
use super::files::ScriptFiles;
use crate::api::link::Environment;
use crate::context::{ServiceContext, blocking};

/// Quiet time before a changed script is read.
const DEBOUNCE: Duration = Duration::from_millis(100);

/// Raw events kept before the watcher reconciles all scripts.
const RAW_QUEUE_CAPACITY: usize = 128;

/// Paths whose script changes are still in their quiet period.
type Pending = BTreeMap<PathBuf, Instant>;

/// Watch the current environment's scripts until shutdown.
pub(crate) async fn run(ctx: ServiceContext) {
    let mut environments = ctx.environment_changes();
    let shutdown = ctx.until_shutdown();
    tokio::pin!(shutdown);
    loop {
        let environment = environments.borrow_and_update().clone();
        let watching = watch_environment(&ctx, environment);
        tokio::select! {
            () = &mut shutdown => return,
            changed = environments.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = watching => {}
        }
    }
}

/// Watch the scripts in `environment` and announce changes through `ctx`.
/// Never ends, so that a new environment is always watched: without one, or
/// when it cannot be watched (`GetScript` and `SetScript` still work), it
/// only waits.
async fn watch_environment(ctx: &ServiceContext, environment: Option<Arc<Environment>>) {
    let Some(environment) = environment else {
        return std::future::pending().await;
    };
    let files = ScriptFiles::beside(&environment.config);
    let (sender, events) = mpsc::channel(RAW_QUEUE_CAPACITY);
    let overflow = Arc::new(Notify::new());
    let overflow_signal = Arc::clone(&overflow);
    let watched_files = files.clone();
    let watcher =
        tokio::task::spawn_blocking(move || start(&watched_files, sender, overflow_signal))
            .await
            .inspect_err(|error| tracing::warn!(%error, "cannot start the script file watcher"));
    let Ok(Some(mut watcher)) = watcher else {
        ctx.scripts().ready(&environment.config);
        return std::future::pending().await;
    };
    baseline(ctx, &files).await;
    ctx.scripts().ready(&environment.config);
    announce_changes(ctx, &files, &mut watcher, events, &overflow).await;
    std::future::pending::<()>().await;
}

/// What the watcher saw.
#[derive(Debug, PartialEq, Eq)]
enum Seen {
    /// Something happened at this path.
    At(PathBuf),
    /// Events were lost (a queue overflow): anything may have changed,
    /// the watched directory included.
    Overflow,
    /// The watcher reported an error: events may be missing.
    Failure,
}

/// What `event` tells the watcher's reader.
///
/// # Remarks
///
/// Access events are dropped: inotify reports every open, so reading a
/// changed script would schedule it again without end. An overflow arrives
/// as an event that asks for a rescan and names no path.
fn seen(event: notify::Result<notify::Event>) -> Vec<Seen> {
    match event {
        Ok(event) if event.need_rescan() => vec![Seen::Overflow],
        Ok(event) if matches!(event.kind, notify::EventKind::Access(_)) => Vec::new(),
        Ok(event) => event.paths.into_iter().map(Seen::At).collect(),
        Err(error) => {
            tracing::warn!(%error, "the script file watcher failed; reading the scripts again");
            vec![Seen::Failure]
        }
    }
}

/// Send `item` without blocking. When `sender` is full, leave one `overflow`
/// permit so the consumer reconciles scripts even after draining the queue.
fn forward(sender: &mpsc::Sender<Seen>, overflow: &Notify, item: Seen) {
    if let Err(mpsc::error::TrySendError::Full(_)) = sender.try_send(item) {
        overflow.notify_one();
    }
}

/// Return a watcher over `files` and its parent, or `None` if setup fails.
/// The callback sends events to `sender` and signals `overflow` if it fills.
fn start(
    files: &ScriptFiles,
    sender: mpsc::Sender<Seen>,
    overflow: Arc<Notify>,
) -> Option<RecommendedWatcher> {
    if let Err(error) = std::fs::create_dir_all(files.dir()) {
        tracing::warn!(%error, dir = %files.dir().display(), "cannot create the configuration directory");
        return None;
    }
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        for item in seen(event) {
            forward(&sender, &overflow, item);
        }
    });
    let mut watcher = watcher
        .inspect_err(|error| tracing::warn!(%error, "cannot watch the script files"))
        .ok()?;
    watcher
        .watch(files.dir(), RecursiveMode::Recursive)
        .inspect_err(|error| tracing::warn!(%error, "cannot watch the script files"))
        .ok()?;
    if let Some(parent) = files.dir().parent()
        && let Err(error) = watcher.watch(parent, RecursiveMode::NonRecursive)
    {
        tracing::warn!(%error, "a replaced configuration directory will not be noticed");
    }
    Some(watcher)
}

/// Watch the configuration directory `dir` again after it was replaced or
/// removed: the old watch follows the old directory. A missing one is not
/// created, so whatever is replacing it is left alone; the parent's watch
/// reports its return.
fn rearm(watcher: &mut RecommendedWatcher, dir: &Path) {
    if let Err(error) = watcher.unwatch(dir) {
        tracing::debug!(%error, "the old watch is gone already");
    }
    if dir.is_dir()
        && let Err(error) = watcher.watch(dir, RecursiveMode::Recursive)
    {
        tracing::warn!(%error, "cannot watch the script files again");
    }
}

/// Record each present script in `files` in `ctx`, so only later changes
/// are announced.
async fn baseline(ctx: &ServiceContext, files: &ScriptFiles) {
    let _comparing = ctx.scripts().comparing.lock().await;
    let reading = files.clone();
    // shortcut: a hung script mount stalls GetScript, SetScript and change notices; schedule reads per scope if reported
    let present = blocking(move || {
        std::iter::once(ScriptScope::Global)
            .chain(reading.rule_scripts())
            .filter_map(|scope| {
                let text = reading
                    .read(&scope)
                    .inspect_err(|error| tracing::warn!(%error, %scope, "cannot read the script"))
                    .ok()??;
                Some((scope, text))
            })
            .collect::<Vec<_>>()
    })
    .await;
    match present {
        Ok(present) => ctx.scripts().reset(&present),
        Err(error) => tracing::warn!(%error, "cannot read the scripts"),
    }
}

/// Announce changes to the scripts of `files` through `ctx` until `events`
/// closes. Reconcile all scripts and rearm `watcher` after a raw queue
/// `overflow` or a native rescan event. Reconcile without rearming on a
/// native watcher error, because rearming could trigger the same error.
async fn announce_changes(
    ctx: &ServiceContext,
    files: &ScriptFiles,
    watcher: &mut RecommendedWatcher,
    mut events: mpsc::Receiver<Seen>,
    overflow: &Notify,
) {
    let mut pending = Pending::new();
    loop {
        let next = pending.values().copied().min();
        let sleep = async {
            match next {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        let item = tokio::select! {
            item = events.recv() => item,
            () = overflow.notified() => Some(Seen::Overflow),
            () = sleep => {
                let (due, waiting) = ready_scopes(files, pending, &ctx.scripts().known(), Instant::now());
                pending = waiting;
                for scope in due {
                    announce(ctx, files, scope).await;
                }
                continue;
            }
        };
        let Some(item) = item else { return };
        let (path, replaced) = match item {
            Seen::At(path) => {
                let replaced = path == files.dir();
                (path, replaced)
            }
            Seen::Overflow => (files.dir().to_path_buf(), true),
            // shortcut: a watch lost to the error stays lost; poll the scripts if users report it
            Seen::Failure => (files.dir().to_path_buf(), false),
        };
        if replaced {
            rearm(watcher, files.dir());
        }
        if path == files.dir() || path == files.rules_dir() || files.scope_of(&path).is_some() {
            pending = schedule(pending, path, Instant::now());
        }
    }
}

/// Return `pending` with `path`'s quiet time restarted at `now` (SCR-08).
fn schedule(mut pending: Pending, path: PathBuf, now: Instant) -> Pending {
    pending.insert(path, now + DEBOUNCE);
    pending
}

/// Resolve `pending` into scopes ready at `now` and paths still waiting.
/// A directory of `files` is only listed after its quiet time because a new
/// file can land before the recursive watch covers it (SCR-08). The `known`
/// scopes also account for removed scripts.
fn ready_scopes(
    files: &ScriptFiles,
    pending: Pending,
    known: &[ScriptScope],
    now: Instant,
) -> (Vec<ScriptScope>, Pending) {
    let (due, waiting): (Pending, Pending) = pending
        .into_iter()
        .partition(|(_, deadline)| *deadline <= now);
    let rules_dir = files.rules_dir();
    let scopes: BTreeMap<_, _> = due
        .keys()
        .flat_map(|path| scopes_behind(files, path, known))
        .filter(|scope| {
            let directory_waiting = waiting.contains_key(files.dir())
                || (matches!(scope, ScriptScope::Rule(_)) && waiting.contains_key(&rules_dir));
            !directory_waiting
                && files
                    .path(scope)
                    .is_ok_and(|path| !waiting.contains_key(&path))
        })
        .map(|scope| (scope.to_string(), scope))
        .collect();
    (scopes.into_values().collect(), waiting)
}

/// The scripts an event at `path` may have changed, among those on disk and
/// the `known` ones. A directory stands for every script in it: files
/// written right after `rules/` appears can land before the watcher covers
/// it, and a removed or replaced directory may report none of its files.
fn scopes_behind(files: &ScriptFiles, path: &Path, known: &[ScriptScope]) -> Vec<ScriptScope> {
    if let Some(scope) = files.scope_of(path) {
        return vec![scope];
    }
    let everything = path == files.dir();
    if !everything && path != files.rules_dir() {
        return Vec::new();
    }
    let rules = known
        .iter()
        .filter(|scope| matches!(scope, ScriptScope::Rule(_)))
        .cloned()
        .chain(files.rule_scripts());
    everything
        .then_some(ScriptScope::Global)
        .into_iter()
        .chain(rules)
        .collect()
}

/// Emit `ScriptFileChanged` when `scope`'s text is not what was last seen,
/// and let its next failure be reported again (SCR-22). A script that cannot
/// be read is forgotten, so its repair counts as a change even when it
/// brings back the earlier text.
async fn announce(ctx: &ServiceContext, files: &ScriptFiles, scope: ScriptScope) {
    let comparing = ctx.scripts().comparing.lock().await;
    let reading = files.clone();
    let read_scope = scope.clone();
    let text = match blocking(move || reading.read(&read_scope)).await {
        Ok(Ok(text)) => text,
        Ok(Err(error)) | Err(error) => {
            tracing::warn!(%error, %scope, "cannot read the changed script");
            ctx.scripts().saw(&scope, None);
            return;
        }
    };
    if !ctx.scripts().saw(&scope, text.as_deref()) {
        return;
    }
    failures::source_changed(ctx, &scope, text.as_deref()).await;
    drop(comparing);
    tracing::info!(%scope, "script changed on disk");
    if let Err(error) = crate::bus::script_file_changed(ctx, &scope.to_string()).await {
        tracing::warn!(%error, %scope, "cannot announce the changed script");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SCR-08: a full raw event queue leaves one request to reconcile scripts.
    #[tokio::test]
    async fn scr08_a_full_raw_queue_leaves_one_reconciliation_request() {
        let (sender, mut events) = mpsc::channel(1);
        let overflow = Notify::new();
        forward(&sender, &overflow, Seen::At(PathBuf::from("transform.js")));
        forward(&sender, &overflow, Seen::At(PathBuf::from("rules/one.js")));
        forward(&sender, &overflow, Seen::At(PathBuf::from("rules/two.js")));
        assert_eq!(
            events.try_recv(),
            Ok(Seen::At(PathBuf::from("transform.js")))
        );
        assert_eq!(events.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        assert_eq!(
            futures_lite::future::poll_once(overflow.notified()).await,
            Some(())
        );
        assert_eq!(
            futures_lite::future::poll_once(overflow.notified()).await,
            None
        );
    }

    #[test]
    fn scr08_a_rescan_without_paths_is_not_dropped() {
        let overflow =
            notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan);
        assert_eq!(seen(Ok(overflow)), [Seen::Overflow]);
        let failed = notify::Error::generic("lost a watch");
        assert_eq!(seen(Err(failed)), [Seen::Failure]);
    }

    #[test]
    fn scr08_every_event_restarts_the_quiet_time() {
        let start = Instant::now();
        let later = start + Duration::from_millis(60);
        let path = PathBuf::from("transform.js");
        let first = schedule(Pending::new(), path.clone(), start);
        let second = schedule(first, path, later);
        let deadlines: Vec<_> = second.values().copied().collect();
        assert_eq!(deadlines, [later + DEBOUNCE]);
    }

    #[test]
    fn scr08_a_new_directory_is_read_after_its_first_script_arrives() {
        let dir = tempfile::tempdir().expect("temp dir");
        let files = ScriptFiles::beside(&dir.path().join("config.toml"));
        let start = Instant::now();
        let pending = schedule(Pending::new(), files.rules_dir(), start);
        let scope = ScriptScope::Rule("gh".to_owned());
        std::fs::create_dir(files.rules_dir()).expect("rules directory");
        let script = files.path(&scope).expect("rule script path");
        std::fs::write(&script, "export default () => {};").expect("first script");
        let (due, _) = ready_scopes(&files, pending.clone(), &[], start + DEBOUNCE);
        assert_eq!(due.as_slice(), std::slice::from_ref(&scope));

        let later = start + Duration::from_millis(60);
        let pending = schedule(pending, script, later);
        let (early, waiting) = ready_scopes(&files, pending, &[], start + DEBOUNCE);
        assert_eq!(early, [] as [wye_api::actions::ScriptScope; 0]);
        let (due, _) = ready_scopes(&files, waiting, &[], later + DEBOUNCE);
        assert_eq!(due, [scope]);
    }

    #[test]
    fn scr08_a_removed_directory_stands_for_the_scripts_it_held() {
        let dir = tempfile::tempdir().expect("temp dir");
        let files = ScriptFiles::beside(&dir.path().join("config.toml"));
        let rule = ScriptScope::Rule("gh".to_owned());
        let known = [ScriptScope::Global, rule.clone()];
        assert_eq!(
            scopes_behind(&files, &files.rules_dir(), &known),
            std::slice::from_ref(&rule)
        );
        assert_eq!(
            scopes_behind(&files, files.dir(), &known),
            [ScriptScope::Global, rule]
        );
        let other = dir.path().join("config.toml");
        assert_eq!(
            scopes_behind(&files, &other, &known),
            [] as [wye_api::actions::ScriptScope; 0]
        );
    }
}
