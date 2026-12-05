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
use tokio::sync::mpsc;
use tokio::time::Instant;
use wye_api::actions::ScriptScope;

use super::failures;
use super::files::ScriptFiles;
use crate::api::link::Environment;
use crate::context::{ServiceContext, blocking};

/// Quiet time before a changed script is read.
const DEBOUNCE: Duration = Duration::from_millis(100);

/// The scripts waiting for their quiet time to end, by name.
type Pending = BTreeMap<String, (ScriptScope, Instant)>;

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
            () = watching => return,
        }
    }
}

/// Watch the scripts in `environment` and announce changes through `ctx`;
/// never ends without one, or when it cannot be watched (`GetScript` and
/// `SetScript` still work).
async fn watch_environment(ctx: &ServiceContext, environment: Option<Arc<Environment>>) {
    let Some(environment) = environment else {
        return std::future::pending().await;
    };
    let files = ScriptFiles::beside(&environment.config);
    let (sender, events) = mpsc::unbounded_channel();
    let watched_files = files.clone();
    let watcher = tokio::task::spawn_blocking(move || start(&watched_files, sender))
        .await
        .inspect_err(|error| tracing::warn!(%error, "cannot start the script file watcher"));
    let Ok(Some(mut watcher)) = watcher else {
        ctx.scripts().ready(&environment.config);
        return std::future::pending().await;
    };
    baseline(ctx, &files).await;
    ctx.scripts().ready(&environment.config);
    announce_changes(ctx, &files, &mut watcher, events).await;
}

/// A watcher over the directory of `files`, created if missing, and over its
/// parent, sending every changed path to `sender`; `None` when the
/// directory cannot be watched.
///
/// # Remarks
///
/// Access events are dropped: inotify reports every open, so reading a
/// changed script would schedule it again without end. A send fails only
/// while the watcher is being dropped.
fn start(
    files: &ScriptFiles,
    sender: mpsc::UnboundedSender<PathBuf>,
) -> Option<RecommendedWatcher> {
    if let Err(error) = std::fs::create_dir_all(files.dir()) {
        tracing::warn!(%error, dir = %files.dir().display(), "cannot create the configuration directory");
        return None;
    }
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && !matches!(event.kind, notify::EventKind::Access(_))
        {
            for path in event.paths {
                let _closing = sender.send(path);
            }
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

/// Remember every script of `files` as it is now, so only later changes are
/// announced.
async fn baseline(ctx: &ServiceContext, files: &ScriptFiles) {
    let _comparing = ctx.scripts().comparing.lock().await;
    let reading = files.clone();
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

/// Announce the scripts of `files` that the paths from `events` changed,
/// until `watcher` stops sending.
async fn announce_changes(
    ctx: &ServiceContext,
    files: &ScriptFiles,
    watcher: &mut RecommendedWatcher,
    mut events: mpsc::UnboundedReceiver<PathBuf>,
) {
    let mut pending = Pending::new();
    loop {
        let next = pending.values().map(|(_, deadline)| *deadline).min();
        let sleep = async {
            match next {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            path = events.recv() => {
                let Some(path) = path else { return };
                if path == files.dir() {
                    rearm(watcher, files.dir());
                }
                let scopes = scopes_behind(files, &path, &ctx.scripts().known());
                pending = schedule(pending, scopes, Instant::now());
            }
            () = sleep => {
                let now = Instant::now();
                let (due, waiting): (Pending, Pending) = pending
                    .into_iter()
                    .partition(|(_, (_, deadline))| *deadline <= now);
                pending = waiting;
                for (scope, _) in due.into_values() {
                    announce(ctx, files, scope).await;
                }
            }
        }
    }
}

/// `pending` with the quiet time of each of `scopes` starting at `now`:
/// every event pushes the read back, so a script written in several steps is
/// read once it is whole.
fn schedule(mut pending: Pending, scopes: Vec<ScriptScope>, now: Instant) -> Pending {
    pending.extend(
        scopes
            .into_iter()
            .map(|scope| (scope.to_string(), (scope, now + DEBOUNCE))),
    );
    pending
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
/// and let its next failure be reported again (SCR-22).
async fn announce(ctx: &ServiceContext, files: &ScriptFiles, scope: ScriptScope) {
    let comparing = ctx.scripts().comparing.lock().await;
    let reading = files.clone();
    let read_scope = scope.clone();
    let text = match blocking(move || reading.read(&read_scope)).await {
        Ok(Ok(text)) => text,
        Ok(Err(error)) | Err(error) => {
            tracing::warn!(%error, %scope, "cannot read the changed script");
            return;
        }
    };
    if !ctx.scripts().saw(&scope, text.as_deref()) {
        return;
    }
    drop(comparing);
    tracing::info!(%scope, "script changed on disk");
    failures::source_changed(ctx, &scope, text.as_deref()).await;
    if let Err(error) = crate::bus::script_file_changed(ctx, &scope.to_string()).await {
        tracing::warn!(%error, %scope, "cannot announce the changed script");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scr08_every_event_restarts_the_quiet_time() {
        let start = Instant::now();
        let later = start + Duration::from_millis(60);
        let first = schedule(Pending::new(), vec![ScriptScope::Global], start);
        let second = schedule(first, vec![ScriptScope::Global], later);
        let deadlines: Vec<_> = second.values().map(|(_, deadline)| *deadline).collect();
        assert_eq!(deadlines, [later + DEBOUNCE]);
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
        assert!(scopes_behind(&files, &other, &known).is_empty());
    }
}
