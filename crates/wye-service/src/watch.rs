//! File watchers: the configuration directory (reload, SET-06),
//! `mimeapps.list` and `kdeglobals` (DEF-03), application directories and
//! browser profile files (DISC-02), and the browsers' directories in the
//! home and configuration directories (extension host manifests, BEXT-04).
//!
//! One notify watcher per environment, rebuilt when the environment
//! changes, a watched directory appears or goes, or a profile symlink moves.
//! Events are debounced per kind: a kind is acted on after 100 ms of quiet
//! for the configuration, 2 s for a new browser directory and 500 ms for the
//! rest, so an editor's save or a package switch is handled once.

mod plan;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use self::plan::{Kind, Plan};
use crate::api;
use crate::api::link::Environment;
use crate::context::{ServiceContext, blocking};

/// Quiet time before the configuration is reloaded.
const CONFIG_DEBOUNCE: Duration = Duration::from_millis(100);
/// Quiet time before apps are rescanned or the registration is checked.
const INVENTORY_DEBOUNCE: Duration = Duration::from_millis(500);
/// Quiet time before the extension's host manifests are written for a new
/// browser directory: a browser creates `~/.config/BraveSoftware` and then
/// `Brave-Browser` in it, or `~/.mozilla` and then `firefox/` (BEXT-04).
const EXTENSION_HOSTS_DEBOUNCE: Duration = Duration::from_secs(2);

/// Maximum queued raw paths before the watcher requests a full reconciliation.
const RAW_QUEUE_CAPACITY: usize = 128;
/// How often the files are checked when no watcher can be armed.
const POLL_EVERY: Duration = Duration::from_secs(2);

/// Start every watcher and the tasks that answer their notifications; the
/// service aborts the handles on shutdown.
#[must_use]
pub fn spawn(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    std::iter::once(tokio::spawn(run(ctx.clone())))
        .chain(api::default_browser::spawn_tasks(ctx))
        .chain(api::clipboard::spawn_tasks(ctx))
        .collect()
}

/// Watch the current environment until it changes, then start over.
async fn run(ctx: ServiceContext) {
    let mut environments = ctx.environment_changes();
    loop {
        let environment = environments.borrow_and_update().clone();
        let watching = async {
            match environment {
                Some(environment) => watch(&ctx, environment).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = environments.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = watching => return,
        }
    }
}

/// Watch `environment` for good, re-arming as needed, on behalf of `ctx`.
/// Without a watcher that covers every directory (no inotify, or out of
/// watches) the files are checked every [`POLL_EVERY`] instead, so a change
/// is still seen. Changes still in their quiet time when the watcher is
/// rebuilt are kept for the next one. Building the plan scans the apps, which
/// also warms the inventory before the first link.
async fn watch(ctx: &ServiceContext, environment: Arc<Environment>) {
    let mut polling = false;
    let mut pending: BTreeMap<Kind, Instant> = BTreeMap::new();
    loop {
        let plan = Plan::new(&environment, &browser_dirs(ctx, &environment).await);
        let (sender, mut events) = mpsc::channel(RAW_QUEUE_CAPACITY);
        let overflow = Arc::new(Notify::new());
        let Some(_watcher) = start(&plan.dirs, sender, Arc::clone(&overflow)) else {
            if !polling {
                tracing::warn!(every = ?POLL_EVERY, "cannot watch files; checking them every few seconds instead");
                polling = true;
            }
            poll(ctx, &environment, &plan).await;
            continue;
        };
        if catch_up(ctx, &environment, &plan).await {
            continue;
        }
        loop {
            let next = pending.values().min().copied();
            let sleep = async {
                match next {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = overflow.notified() => postpone(&mut pending, Kind::ALL, Instant::now()),
                item = events.recv() => {
                    let Some(item) = item else { return };
                    let kinds = match item {
                        Seen::At(path) => plan.classify(&path),
                        Seen::Overflow => Kind::ALL.into(),
                    };
                    postpone(&mut pending, kinds, Instant::now());
                }
                () = sleep => {
                    let now = Instant::now();
                    let due: Vec<Kind> = pending
                        .iter()
                        .filter(|(_, deadline)| **deadline <= now)
                        .map(|(kind, _)| *kind)
                        .collect();
                    pending.retain(|_, deadline| *deadline > now);
                    if handle(ctx, &environment, &plan, &due).await {
                        break;
                    }
                }
            }
        }
    }
}

/// Check `plan`'s files every [`POLL_EVERY`] and act on changes in
/// `environment` for `ctx`. Returns when the watchers must be rebuilt.
async fn poll(ctx: &ServiceContext, environment: &Arc<Environment>, plan: &Plan) {
    let mut seen = stamps(plan.polled()).await;
    if catch_up(ctx, environment, plan).await {
        return;
    }
    loop {
        tokio::time::sleep(POLL_EVERY).await;
        let now = stamps(plan.polled()).await;
        let kinds: BTreeSet<Kind> = now
            .iter()
            .filter(|(path, stamp)| seen.get(*path) != Some(*stamp))
            .map(|(path, _)| path)
            .chain(seen.keys().filter(|path| !now.contains_key(*path)))
            .flat_map(|path| plan.classify(path))
            .collect();
        seen = now;
        if !kinds.is_empty()
            && handle(
                ctx,
                environment,
                plan,
                &kinds.into_iter().collect::<Vec<_>>(),
            )
            .await
        {
            return;
        }
    }
}

/// What a path looks like now, for [`poll`]: where it leads and the
/// modification times of the link and of what it leads to. A Nix profile
/// swaps a symlink to files that all have the same modification time (1),
/// so the target's own time alone would miss the change.
type Stamp = (Option<PathBuf>, Option<SystemTime>, Option<SystemTime>);

/// The [`Stamp`] of each of `paths`.
async fn stamps(paths: Vec<PathBuf>) -> BTreeMap<PathBuf, Stamp> {
    blocking(move || {
        paths
            .into_iter()
            .map(|path| {
                let modified = |meta: std::io::Result<std::fs::Metadata>| {
                    meta.and_then(|meta| meta.modified()).ok()
                };
                let stamp = (
                    std::fs::canonicalize(&path).ok(),
                    modified(std::fs::symlink_metadata(&path)),
                    modified(std::fs::metadata(&path)),
                );
                (path, stamp)
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// The quiet time `kind` waits for.
const fn debounce(kind: Kind) -> Duration {
    match kind {
        Kind::Config => CONFIG_DEBOUNCE,
        Kind::Registration | Kind::Inventory | Kind::Profiles | Kind::Rearm => INVENTORY_DEBOUNCE,
        Kind::ExtensionHosts => EXTENSION_HOSTS_DEBOUNCE,
    }
}

/// Note that `kinds` changed at `now`: each is due in `pending` once its
/// quiet time passes with no further change, which pushes it back.
fn postpone(
    pending: &mut BTreeMap<Kind, Instant>,
    kinds: impl IntoIterator<Item = Kind>,
    now: Instant,
) {
    pending.extend(kinds.into_iter().map(|kind| (kind, now + debounce(kind))));
}

/// Act, for `ctx` and `environment`, on the kinds in `due`, whose quiet time
/// passed. Returns whether to rebuild the armed `plan`, including when a
/// manual rescan already discovered browser directories during debounce (DISC-02).
async fn handle(
    ctx: &ServiceContext,
    environment: &Arc<Environment>,
    plan: &Plan,
    due: &[Kind],
) -> bool {
    let mut rearm = due.contains(&Kind::Rearm);
    for kind in due {
        match kind {
            Kind::Config => reload_config(ctx).await,
            Kind::Registration => api::default_browser::check_takeover(ctx).await,
            Kind::Inventory => {
                rescan(ctx).await;
                rearm |= browser_dirs(ctx, environment).await != plan.browser_dirs;
            }
            Kind::Profiles => rearm |= rescan_changed_profiles(ctx).await,
            Kind::ExtensionHosts => api::extension::refresh(ctx, environment.clone()).await,
            Kind::Rearm => {}
        }
    }
    rearm
}

/// Read the configuration of `ctx` again (SET-06). The browsers are then
/// offered again, because a file that had an error held them back (SHOWN-09).
async fn reload_config(ctx: &ServiceContext) {
    match api::config::reload(ctx).await {
        Ok(_) => api::inventory::offer_new_browsers(ctx),
        Err(error) => tracing::warn!(%error, "cannot reload the configuration"),
    }
}

/// Scan the apps of `ctx` again (DISC-02); true when something changed.
async fn rescan(ctx: &ServiceContext) -> bool {
    let before = api::inventory::revision(ctx).await;
    match api::inventory::scan(ctx).await {
        Ok(scan) => scan.revision != before,
        Err(error) => {
            tracing::warn!(%error, "cannot rescan the apps");
            false
        }
    }
}

/// [`rescan`] when a browser's profiles differ from the last scan of `ctx`;
/// most writes to those files change none (DISC-02).
async fn rescan_changed_profiles(ctx: &ServiceContext) -> bool {
    api::inventory::profiles_changed(ctx).await && rescan(ctx).await
}

/// Read, for `ctx` and `environment`, what may have changed while no watcher
/// was armed or before the first polling stamps were taken (SET-06, DEF-03,
/// DISC-02, BEXT-04). Returns whether `plan` needs rebuilding because the
/// refreshed inventory or directory layout changes what it watches.
async fn catch_up(ctx: &ServiceContext, environment: &Arc<Environment>, plan: &Plan) -> bool {
    reload_config(ctx).await;
    api::default_browser::check_takeover(ctx).await;
    rescan(ctx).await;
    api::extension::refresh(ctx, environment.clone()).await;
    Plan::new(environment, &browser_dirs(ctx, environment).await) != *plan
}

/// The directories the installed web browsers of `environment` may keep
/// their configuration in, whose profile files are watched (DISC-02).
async fn browser_dirs(ctx: &ServiceContext, environment: &Environment) -> Vec<PathBuf> {
    let Ok(scan) = api::inventory::current(ctx).await else {
        return Vec::new();
    };
    scan.inventory
        .web_handlers()
        .into_iter()
        .flat_map(|app| wye_desktop::family::candidate_config_dirs(app.id(), &environment.xdg))
        .collect()
}

/// What the watcher saw.
#[derive(Debug, PartialEq, Eq)]
enum Seen {
    /// Something happened at this path.
    At(PathBuf),
    /// Events were lost (a queue overflow): anything may have changed.
    Overflow,
}

/// What `event` tells the watcher's reader.
///
/// # Remarks
///
/// Reading a file or listing a directory is not a change, and Wye's own reads
/// would otherwise trigger themselves, so access events are dropped. An
/// overflow arrives as an event that asks for a rescan and names no path.
fn seen(event: notify::Result<notify::Event>) -> Vec<Seen> {
    match event {
        Ok(event) if event.need_rescan() => vec![Seen::Overflow],
        Ok(event) if matches!(event.kind, notify::EventKind::Access(_)) => Vec::new(),
        Ok(event) => event.paths.into_iter().map(Seen::At).collect(),
        Err(error) => {
            tracing::warn!(%error, "file watcher error; reconciling watched files");
            vec![Seen::Overflow]
        }
    }
}

/// Send a raw `item` without blocking the watcher callback. A full `sender`
/// queue sets one `overflow` permit even if the consumer drains the queue
/// before seeing it. A closed queue belongs to a retired watch.
fn forward(sender: &mpsc::Sender<Seen>, overflow: &Notify, item: Seen) {
    if let Err(mpsc::error::TrySendError::Full(_)) = sender.try_send(item) {
        overflow.notify_one();
    }
}

/// A notify watcher over `dirs` that forwards what it sees
/// to `sender`, or `None` when notify is unavailable or refuses one of them
/// (out of watches, say), so the caller polls instead of missing changes.
///
/// `overflow` requests reconciliation if the bounded queue fills.
fn start(
    dirs: &[PathBuf],
    sender: mpsc::Sender<Seen>,
    overflow: Arc<Notify>,
) -> Option<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        for item in seen(event) {
            forward(&sender, &overflow, item);
        }
    })
    .inspect_err(|error| tracing::warn!(%error, "cannot watch files"))
    .ok()?;
    for dir in dirs {
        watcher
            .watch(dir, RecursiveMode::NonRecursive)
            .inspect_err(|error| {
                tracing::debug!(dir = %dir.display(), %error, "cannot watch a directory");
            })
            .ok()?;
    }
    Some(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A retargeted symlink is a change even when both targets carry the
    /// same modification time, as Nix store files do.
    #[tokio::test]
    async fn a_retargeted_symlink_changes_its_stamp() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::write(&first, "same").expect("written");
        std::fs::copy(&first, &second).expect("copied");
        let times = std::fs::File::options()
            .write(true)
            .open(&first)
            .and_then(|file| file.metadata())
            .and_then(|meta| meta.modified())
            .expect("mtime");
        std::fs::File::options()
            .write(true)
            .open(&second)
            .and_then(|file| file.set_modified(times))
            .expect("same mtime");
        let link = dir.path().join("config.toml");
        std::os::unix::fs::symlink(&first, &link).expect("linked");
        let before = stamps(vec![link.clone()]).await;
        std::fs::remove_file(&link).expect("unlinked");
        std::os::unix::fs::symlink(&second, &link).expect("relinked");
        let after = stamps(vec![link.clone()]).await;
        assert_ne!(before.get(&link), after.get(&link));
    }

    /// SET-06, DISC-02: an overflow names no path and is still acted on.
    #[test]
    fn set06_a_rescan_without_paths_is_not_dropped() {
        let overflow =
            notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan);
        assert_eq!(seen(Ok(overflow)), [Seen::Overflow]);
    }

    #[test]
    fn set06_a_backend_error_requires_reconciliation() {
        let failure = notify::Error::generic("lost a watch");
        assert_eq!(seen(Err(failure)), [Seen::Overflow]);
    }

    #[tokio::test]
    async fn disc02_an_app_installed_between_watches_is_discovered() {
        let root = tempfile::tempdir().expect("temp dir");
        let ctx = ServiceContext::new(crate::platform::fake::FakePlatform::new().platform());
        ctx.set_environment(plan::tests::environment(root.path()));
        let environment = ctx.environment().expect("environment");
        let applications = root.path().join("data/applications");
        std::fs::create_dir_all(&applications).expect("applications directory");
        let plan = Plan::new(&environment, &browser_dirs(&ctx, &environment).await);
        std::fs::write(
            applications.join("firefox.desktop"),
            concat!(
                "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\n",
                "MimeType=x-scheme-handler/http;x-scheme-handler/https;\n",
            ),
        )
        .expect("install Firefox");
        let stamps = stamps(plan.polled()).await;
        assert!(stamps.contains_key(&applications.join("firefox.desktop")));

        assert!(catch_up(&ctx, &environment, &plan).await);
        let rebuilt = Plan::new(&environment, &browser_dirs(&ctx, &environment).await);
        assert!(
            rebuilt
                .polled()
                .iter()
                .any(|path| path.ends_with(".mozilla/firefox/profiles.ini"))
        );
    }

    #[tokio::test]
    async fn disc02_manual_rescan_during_debounce_updates_profile_watches() {
        let root = tempfile::tempdir().expect("temp dir");
        let ctx = ServiceContext::new(crate::platform::fake::FakePlatform::new().platform());
        ctx.set_environment(plan::tests::environment(root.path()));
        let environment = ctx.environment().expect("environment");
        let firefox = environment.xdg.home.join(".mozilla/firefox");
        let applications = root.path().join("data/applications");
        std::fs::create_dir_all(firefox.join("work")).expect("existing profile directory");
        std::fs::create_dir_all(&applications).expect("applications directory");
        let plan = Plan::new(&environment, &browser_dirs(&ctx, &environment).await);
        assert!(!plan.dirs.contains(&firefox));
        let desktop = applications.join("firefox.desktop");
        std::fs::write(
            &desktop,
            concat!(
                "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\n",
                "MimeType=x-scheme-handler/http;x-scheme-handler/https;\n",
            ),
        )
        .expect("install Firefox");
        let due: Vec<_> = plan.classify(&desktop).into_iter().collect();
        assert_eq!(due, [Kind::Inventory]);
        api::inventory::rescan(&ctx).await.expect("manual rescan");
        let revision = api::inventory::revision(&ctx).await;

        assert!(handle(&ctx, &environment, &plan, &due).await);
        let rebuilt = Plan::new(&environment, &browser_dirs(&ctx, &environment).await);
        assert!(rebuilt.dirs.contains(&firefox));
        let profiles = firefox.join("profiles.ini");
        std::fs::write(
            &profiles,
            "[Profile0]\nName=Work\nIsRelative=1\nPath=work\n",
        )
        .expect("edit Firefox profiles");
        let due: Vec<_> = rebuilt.classify(&profiles).into_iter().collect();
        handle(&ctx, &environment, &rebuilt, &due).await;
        assert!(api::inventory::revision(&ctx).await > revision);
    }

    #[tokio::test]
    async fn set06_a_full_raw_queue_coalesces_lost_events_into_reconciliation() {
        let (sender, mut events) = mpsc::channel(1);
        let overflow = Notify::new();
        forward(&sender, &overflow, Seen::At("first".into()));
        for index in 0..8 {
            forward(&sender, &overflow, Seen::At(format!("lost-{index}").into()));
        }

        assert_eq!(events.try_recv(), Ok(Seen::At("first".into())));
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

    /// SET-06: a script of writes is read once, after the last of them.
    #[test]
    fn set06_each_change_pushes_the_quiet_time_back() {
        let first = Instant::now();
        let later = first + Duration::from_millis(80);
        let mut pending = BTreeMap::new();
        postpone(&mut pending, [Kind::Config], first);
        postpone(&mut pending, [Kind::Config], later);
        assert_eq!(pending.get(&Kind::Config), Some(&(later + CONFIG_DEBOUNCE)));
    }

    /// A directory notify refuses means no watcher, so the files are polled.
    #[tokio::test]
    async fn disc02_a_refused_watch_falls_back_to_polling() {
        let dir = tempfile::tempdir().expect("temp dir");
        let refused = [dir.path().join("gone")];
        assert!(start(&refused, mpsc::channel(1).0, Arc::new(Notify::new())).is_none());
    }
}
