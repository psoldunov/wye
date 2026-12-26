//! What follows a configuration change: telling clients, one notification
//! when the file breaks (risk 16), the autostart entry (GEN-01) and the HTML
//! file association (DEF-07).

use std::path::PathBuf;

use wye_desktop::autostart;

use super::cache::Current;
use crate::bus::{self, Property};
use crate::context::{ServiceContext, blocking};
use crate::platform::Notification;

/// Tell clients that `after` replaced `before` (the tray's radio group and
/// icon follow the configuration too), and act on what changed. `saved` is
/// true when the change came from `UpdateConfig` rather than from the file.
pub(crate) async fn announce(
    ctx: &ServiceContext,
    before: Option<&Current>,
    after: &Current,
    saved: bool,
) {
    changed(ctx, Property::ConfigRevision);
    changed(ctx, Property::Status);
    changed(ctx, Property::Tray);
    let newly_broken = after.error.is_some() && before.is_none_or(|before| before.error.is_none());
    if newly_broken {
        notify_broken(ctx, after);
    }
    deliver(ctx, before, after, saved).await;
}

/// Act on the change from `before` to `after`. `saved` is as in
/// [`announce`].
///
/// # Remarks
///
/// Changes are committed in order but their effects finish in any order, so
/// one delivery runs at a time and applies the latest committed values: an
/// older change finishing late cannot undo a newer one (SET-06). The first
/// usable configuration (at start, or once a broken file is fixed) settles
/// the autostart entry too (GEN-01), and a managed login start clears Wye's
/// own entry at the first load.
async fn deliver(ctx: &ServiceContext, before: Option<&Current>, after: &Current, saved: bool) {
    let _delivering = ctx.config().effects.lock().await;
    let committed = ctx.config().get();
    let latest = committed.as_deref().unwrap_or(after);
    let login_changed = before.is_some_and(|before| {
        before.config.general.launch_at_login != after.config.general.launch_at_login
    });
    let first_usable = after.error.is_none() && before.is_none_or(|before| before.error.is_some());
    let first_managed = before.is_none() && ctx.login_managed().is_some();
    if saved || login_changed || first_usable || first_managed {
        write_autostart(ctx, latest).await;
    }
    if before.is_some_and(|before| {
        before.config.general.open_local_html != after.config.general.open_local_html
    }) {
        let html = latest.config.general.open_local_html;
        crate::api::default_browser::html_setting_changed(ctx, html).await;
    }
    crate::platform::clipboard::configure_watch(ctx.platform().clipboard.as_ref(), &latest.config);
    crate::api::picker::ready::config_changed(
        ctx,
        before.map(|before| &before.config),
        &latest.config,
    );
}

/// Emit `PropertiesChanged` for `property` of `ctx` from a task of its own; a
/// service not on a bus yet has nobody to tell.
///
/// Spawned rather than awaited: reading the new value of `Status` can load
/// the configuration, which announces changes of its own.
pub(crate) fn changed(ctx: &ServiceContext, property: Property) {
    if ctx.connection().is_none() {
        return;
    }
    if property == Property::Tray {
        crate::api::tray::changed(ctx);
        return;
    }
    let ctx = ctx.clone();
    tokio::spawn(async move {
        if let Err(error) = in_turn(&ctx, property, || bus::property_changed(&ctx, property)).await
        {
            tracing::debug!(%error, ?property, "cannot announce a property change");
        }
    });
}

/// Run `emit`, which reads `property` of `ctx` and sends its value, once the
/// announcements of that property before it are sent, and return its result.
/// An older value can then not overtake a newer one and stay in the clients'
/// caches. The other properties do not wait: a stalled read of one holds back
/// only that one.
async fn in_turn<F: Future>(
    ctx: &ServiceContext,
    property: Property,
    emit: impl FnOnce() -> F,
) -> F::Output {
    let _turn = ctx.config().announcing[property as usize].lock().await;
    emit().await
}

/// Sends the warning for the broken file in `current` through `ctx`.
/// The notification server runs independently of the write and watcher turns
/// so a stalled warning cannot delay a subsequent SET-06 reload.
fn notify_broken(ctx: &ServiceContext, current: &Current) {
    let notification = Notification {
        summary: "Wye cannot read its configuration".to_owned(),
        body: format!(
            "{} has an error, so Wye keeps using the last working settings: {}",
            current.environment.config.display(),
            current.error.as_deref().unwrap_or_default()
        ),
        ..Notification::default()
    };
    let ctx = ctx.clone();
    tokio::spawn(async move {
        if let Err(error) = ctx.platform().notifier.notify(&notification).await {
            tracing::warn!(%error, "cannot show the configuration notification");
        }
    });
}

/// [`write_autostart`] for the latest committed configuration, or
/// `fallback` when none is cached, in turn with the other deliveries.
pub(crate) async fn sync_autostart(ctx: &ServiceContext, fallback: &Current) {
    let _delivering = ctx.config().effects.lock().await;
    let committed = ctx.config().get();
    write_autostart(ctx, committed.as_deref().unwrap_or(fallback)).await;
}

/// GEN-01: the autostart entry follows `general.launch-at-login` of
/// `current`. A managed entry (a symlink) is left alone and logged; so is
/// everything while login start is managed outside Wye
/// (`WYE_LOGIN_MANAGED`), when only an entry Wye wrote itself is removed, so
/// the session does not start Wye twice. The caller holds the delivery lock.
async fn write_autostart(ctx: &ServiceContext, current: &Current) {
    if ctx.login_managed().is_some() {
        remove_own_entry(current).await;
        return;
    }
    let xdg = current.environment.xdg.clone();
    let enabled = current.config.general.launch_at_login;
    let explicit = ctx.wye_executable_override();
    let result = blocking(move || {
        if enabled {
            let wye = wye_executable(explicit, &xdg).ok_or_else(|| {
                "cannot find the wye executable for the autostart entry".to_owned()
            })?;
            autostart::enable(&xdg, &wye).map_err(|error| error.to_string())
        } else {
            autostart::disable(&xdg)
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
    })
    .await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "cannot update the autostart entry"),
        Err(error) => tracing::warn!(%error, "cannot update the autostart entry"),
    }
}

/// GEN-01: login start is managed elsewhere; an autostart entry Wye wrote
/// would start it a second time (or against the manager's "off").
async fn remove_own_entry(current: &Current) {
    let xdg = current.environment.xdg.clone();
    match blocking(move || autostart::remove_own(&xdg)).await {
        Ok(Ok(true)) => {
            tracing::info!("login start is managed elsewhere; removed Wye's own autostart entry");
        }
        Ok(Ok(false)) => {}
        Ok(Err(error)) => tracing::warn!(%error, "cannot remove Wye's own autostart entry"),
        Err(error) => tracing::warn!(%error, "cannot remove Wye's own autostart entry"),
    }
}

/// The `wye` the autostart entry runs: the one set explicitly, else `wye` on
/// `PATH` (a profile link such as `/etc/profiles/per-user/<user>/bin/wye`
/// survives updates, unlike a Nix store path), else this executable.
fn wye_executable(explicit: Option<PathBuf>, xdg: &wye_desktop::XdgDirs) -> Option<PathBuf> {
    explicit
        .or_else(|| xdg.find_program("wye"))
        .or_else(|| std::env::current_exe().ok())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    use futures_lite::future::poll_once;
    use tokio::sync::Notify;

    use super::*;
    use crate::api::link::Environment;
    use crate::platform::fake::FakePlatform;

    /// While one announcement still reads its value, a later one waits, so the
    /// newest value is the last one sent.
    #[tokio::test]
    async fn an_older_value_is_never_announced_after_a_newer_one() {
        let ctx = ServiceContext::new(FakePlatform::default().platform());
        let release_first = Notify::new();
        let sent = RefCell::new(Vec::new());
        let older = in_turn(&ctx, Property::Status, || async {
            release_first.notified().await;
            sent.borrow_mut().push("older");
        });
        let newer = in_turn(&ctx, Property::Status, || async {
            sent.borrow_mut().push("newer");
        });
        tokio::pin!(older, newer);

        assert!(poll_once(&mut older).await.is_none());
        assert!(poll_once(&mut newer).await.is_none(), "waits its turn");
        release_first.notify_one();
        older.await;
        newer.await;
        assert_eq!(*sent.borrow(), ["older", "newer"]);
    }

    /// While a read of `Status` hangs, `HistoryRevision` is still announced
    /// and only the next `Status` waits.
    #[tokio::test]
    async fn a_stalled_property_holds_back_no_other() {
        let ctx = ServiceContext::new(FakePlatform::default().platform());
        let release_status = Notify::new();
        let stalled = in_turn(&ctx, Property::Status, || release_status.notified());
        let next = in_turn(&ctx, Property::Status, || async {});
        let history = in_turn(&ctx, Property::HistoryRevision, || async {});
        tokio::pin!(stalled, next, history);

        assert!(poll_once(&mut stalled).await.is_none());
        assert!(poll_once(&mut next).await.is_none(), "waits its turn");
        assert!(poll_once(&mut history).await.is_some(), "does not wait");
        release_status.notify_one();
        stalled.await;
        next.await;
    }

    /// A service context over a temporary `home` with `config` as its file,
    /// and where its autostart entry goes.
    fn context(home: &Path, config: &str) -> (ServiceContext, PathBuf) {
        let ctx = ServiceContext::new(FakePlatform::default().platform());
        let environment = Environment::of_home(home);
        std::fs::create_dir_all(environment.config.parent().expect("parent")).expect("dir");
        std::fs::write(&environment.config, config).expect("written");
        let entry = autostart::entry_path(&environment.xdg);
        ctx.set_environment(environment);
        ctx.set_login_managed(None);
        ctx.set_wye_executable(home.join("bin/wye"));
        (ctx, entry)
    }

    #[tokio::test]
    async fn gen01_the_first_load_settles_the_autostart_entry() {
        let home = tempfile::tempdir().expect("temp dir");
        let (ctx, entry) = context(home.path(), "[general]\nlaunch-at-login = true\n");
        super::super::current(&ctx).await.expect("loaded");
        assert!(entry.exists(), "created without a save");

        let (ctx, entry) = context(home.path(), "[general]\nlaunch-at-login = false\n");
        assert!(entry.exists(), "stale");
        super::super::current(&ctx).await.expect("loaded");
        assert!(!entry.exists(), "removed without a save");
    }

    #[tokio::test]
    async fn set06_a_late_delivery_follows_the_latest_configuration() {
        let home = tempfile::tempdir().expect("temp dir");
        let (ctx, entry) = context(home.path(), "[general]\nlaunch-at-login = false\n");
        let latest = super::super::current(&ctx).await.expect("loaded");
        let mut older = (*latest).clone();
        older.config.general.launch_at_login = true;
        announce(&ctx, Some(&latest), &older, true).await;
        assert!(!entry.exists(), "the committed setting is off");
    }
}
