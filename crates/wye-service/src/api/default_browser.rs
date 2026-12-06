//! Default-browser registration: `MakeDefault`, `StopBeingDefault`,
//! `KeepCurrentDefault`, the `defaultBrowser` part of `Status`, and
//! takeover detection (DEF-02, DEF-03, DEF-05, ONB-10, ONB-11).

mod change;
mod takeover;

use tokio::task::JoinHandle;
use wye_api::AppRef;
use wye_api::status::DefaultBrowserStatus;
use wye_core::DesktopId;
use wye_desktop::{Inventory, default_browser};

use super::Result;
use crate::bus::Property;
use crate::context::{ServiceContext, blocking};
use crate::platform::Platform;

/// What this topic keeps between calls.
#[derive(Debug, Default)]
pub struct State {
    observing: tokio::sync::Mutex<()>,
    takeover: takeover::Watch,
}

impl State {
    pub(crate) fn new(_platform: &Platform) -> Self {
        Self::default()
    }
}

/// Deliver takeover notices and answer their buttons for `ctx`.
pub(crate) fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    vec![takeover::spawn(ctx), takeover::spawn_delivery(ctx)]
}

/// `dev.soldunov.wye1.MakeDefault` (DEF-02): Wye handles web links, and
/// remembers what it replaced (DEF-05). `ctx` gives the files to change.
///
/// The registration is looked at again before returning rather than after the
/// watcher's quiet time, so a takeover right after this call is still noticed
/// (DEF-03).
///
/// The HTML switch (DEF-07) is read inside a turn of the configuration's
/// effects, so a Settings save that overlaps this call either is seen here or
/// has its effect applied afterwards.
///
/// # Errors
///
/// `Failed` when Wye's desktop entry is not installed or a file cannot be
/// read or written, `ReadOnly` when `mimeapps.list`, or a `kdeglobals` naming
/// another browser, is managed elsewhere.
pub async fn make_default(ctx: &ServiceContext) -> Result<()> {
    let environment = ctx.environment()?;
    let (xdg, state) = (environment.xdg.clone(), environment.state.clone());
    let (turn, current) = super::config::effects_turn(ctx).await?;
    let include_html = current.config.general.open_local_html;
    blocking(move || default_browser::make_default(&xdg, &state, include_html))
        .await?
        .map_err(|error| change::refused(error, true))?;
    drop(turn);
    ctx.default_browser().takeover.withdraw();
    check_takeover(ctx).await;
    Ok(())
}

/// `dev.soldunov.wye1.StopBeingDefault` (DEF-05): give links back to the
/// browser Wye replaced. Nothing changes when Wye holds none of them. `ctx`
/// gives the files to change. `Status` is announced after a failure too, since
/// one may leave some files changed.
///
/// # Errors
///
/// `NotFound` when no previous browser is remembered or it is gone, `Failed`
/// when it would send links back to Wye or a file cannot be read or written,
/// `ReadOnly` when a file to change is managed elsewhere.
pub async fn stop_being_default(ctx: &ServiceContext) -> Result<()> {
    let environment = ctx.environment()?;
    let (xdg, state) = (environment.xdg.clone(), environment.state.clone());
    let released = blocking(move || default_browser::stop_being_default(&xdg, &state)).await?;
    registration_changed(ctx);
    released
        .map(drop)
        .map_err(|error| change::refused(error, false))
}

/// `dev.soldunov.wye1.KeepCurrentDefault` (ONB-10, ONB-11): keep the app
/// that handles links now and stop asking.
pub async fn keep_current_default(ctx: &ServiceContext) -> Result<()> {
    let xdg = ctx.environment()?.xdg.clone();
    let wye = change::wye_id()?;
    let found = blocking(move || default_browser::registration(&xdg, &wye)).await?;
    if found.is_default {
        return Ok(());
    }
    keep(ctx, found.current).await
}

/// DEF-07: updates the HTML associations in the session from `ctx` and
/// signals a registration change when a list changed. Enabling requires Wye
/// on HTTPS. Disabling releases HTML even after HTTPS changes hands.
pub(crate) async fn html_setting_changed(ctx: &ServiceContext, include_html: bool) {
    let Ok(environment) = ctx.environment() else {
        return;
    };
    let (xdg, state) = (environment.xdg.clone(), environment.state.clone());
    let followed = blocking(move || default_browser::follow_html(&xdg, &state, include_html)).await;
    match followed {
        Ok(Ok(true)) => {
            tracing::info!(include_html, "HTML files follow the new setting");
            registration_changed(ctx);
        }
        Ok(Ok(false)) => {}
        Ok(Err(error)) => tracing::warn!(%error, "cannot update the HTML file association"),
        Err(error) => tracing::warn!(%error, "cannot update the HTML file association"),
    }
}

/// Remember `app` as the default the user keeps in `ctx` (ONB-11).
/// Reobserve registration before withdrawing the notice for `app`, so a
/// newer default on disk still gets its own notice.
///
/// # Errors
///
/// Returns an error when the new choice cannot be saved.
async fn keep(ctx: &ServiceContext, app: Option<DesktopId>) -> Result<()> {
    super::state::update(ctx, |state| {
        Ok(wye_desktop::State {
            kept_default: app.clone(),
            ..state.clone()
        })
    })
    .await?;
    observe(ctx, |watch| watch.kept(app.as_ref())).await;
    Ok(())
}

/// The `defaultBrowser` part of `Status` (ONB-10, ONB-11).
pub(crate) async fn status(
    ctx: &ServiceContext,
    state: &wye_desktop::State,
) -> DefaultBrowserStatus {
    let Ok(environment) = ctx.environment() else {
        return DefaultBrowserStatus::default();
    };
    let Ok(wye) = change::wye_id() else {
        return DefaultBrowserStatus::default();
    };
    let xdg = environment.xdg.clone();
    let found = match blocking(move || default_browser::registration(&xdg, &wye)).await {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(%error, "cannot read the default browser");
            return DefaultBrowserStatus::default();
        }
    };
    let inventory = super::inventory::current(ctx).await.ok();
    let locale = &environment.xdg.locale;
    let app = |id: &DesktopId| {
        inventory
            .as_ref()
            .map_or_else(|| bare(id), |scan| app_ref(&scan.inventory, locale, id))
    };
    DefaultBrowserStatus {
        is_default: found.is_default,
        current: found.current.as_ref().map(app),
        previous: state.previous_default_browser.as_ref().map(app),
        kept_current: !found.is_default
            && found.current.is_some()
            && found.current == state.kept_default,
    }
}

/// DEF-03: `mimeapps.list` or `kdeglobals` changed. Tell clients, and
/// queue a notice for a takeover observed in `ctx`, unless the user keeps it.
pub(crate) async fn check_takeover(ctx: &ServiceContext) {
    observe(ctx, |_| {}).await;
}

/// Read and record the registration of `ctx` in observation order. Run
/// `after` within the same turn so a Keep action cannot overtake the read.
/// Notify clients once the observation is recorded.
async fn observe(ctx: &ServiceContext, after: impl FnOnce(&takeover::Watch)) {
    let Ok(environment) = ctx.environment() else {
        return;
    };
    let Ok(wye) = change::wye_id() else {
        return;
    };
    let xdg = environment.xdg.clone();
    let turn = ctx.default_browser().observing.lock().await;
    let watch = &ctx.default_browser().takeover;
    let generation = watch.generation();
    let found = match blocking(move || default_browser::registration(&xdg, &wye)).await {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(%error, "cannot read the default browser");
            return;
        }
    };
    watch.saw(generation, found);
    after(watch);
    drop(turn);
    registration_changed(ctx);
}

/// `Status` and the tray (TRAY-18) show the registration.
fn registration_changed(ctx: &ServiceContext) {
    super::config::effects::changed(ctx, Property::Status);
    super::config::effects::changed(ctx, Property::Tray);
}

/// An app as `Status` names it.
pub(crate) fn app_ref(
    inventory: &Inventory,
    locale: &wye_desktop::Locale,
    id: &DesktopId,
) -> AppRef {
    inventory.get(id).map_or_else(
        || bare(id),
        |app| AppRef {
            id: id.to_string(),
            name: app.display_name(locale),
            icon: app.entry.icon.clone(),
        },
    )
}

fn bare(id: &DesktopId) -> AppRef {
    AppRef {
        id: id.to_string(),
        name: id.as_str().trim_end_matches(".desktop").to_owned(),
        icon: None,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::time::Duration;

    use super::*;
    use crate::api::config;
    use crate::api::link::Environment;
    use crate::platform::fake::FakePlatform;

    /// A service context whose files all live under `home`, with Wye
    /// installed and the HTML switch on.
    pub(super) fn context(home: &Path) -> ServiceContext {
        let ctx = ServiceContext::new(FakePlatform::new().platform());
        let root = home.to_owned();
        let environment = Environment::from_lookup(move |name| match name {
            "HOME" => Some(OsString::from(root.clone())),
            "XDG_CONFIG_DIRS" | "XDG_DATA_DIRS" => Some(OsString::from(root.join("system"))),
            _ => None,
        })
        .expect("home");
        let apps = home.join(".local/share/applications");
        std::fs::create_dir_all(&apps).expect("dir");
        std::fs::write(
            apps.join(wye_desktop::WYE_DESKTOP_ID),
            "[Desktop Entry]\nType=Application\nName=Wye\nExec=wye %u\n",
        )
        .expect("entry");
        std::fs::create_dir_all(environment.config.parent().expect("parent")).expect("dir");
        std::fs::write(&environment.config, "[general]\nopen-local-html = true\n").expect("config");
        ctx.set_environment(environment);
        ctx.set_login_managed(None);
        ctx.set_wye_executable(home.join("bin/wye"));
        ctx
    }

    /// Whether the configuration of `ctx` has the HTML switch on.
    async fn html_on(ctx: &ServiceContext) -> bool {
        let current = config::current(ctx).await.expect("config");
        current.config.general.open_local_html
    }

    /// The inspection turn queues behind Make Default and ahead of the
    /// save's effects, so HTML cleanup cannot hide a stale registration write.
    #[tokio::test]
    async fn def07_make_default_applies_a_switch_saved_while_it_waited() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = context(home.path());
        let (turn, _) = config::effects_turn(&ctx).await.expect("turn");
        let mut taking = std::pin::pin!(make_default(&ctx));
        assert!(futures_lite::future::poll_once(&mut taking).await.is_none());
        let mut inspection = std::pin::pin!(config::effects_turn(&ctx));
        assert!(
            futures_lite::future::poll_once(&mut inspection)
                .await
                .is_none()
        );
        let saving = tokio::spawn({
            let ctx = ctx.clone();
            async move {
                config::update_config(&ctx, r#"{"general": {"open-local-html": false}}"#, 0).await
            }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while html_on(&ctx).await {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the save is committed");
        drop(turn);
        taking.await.expect("DEF-02");
        let (inspection, _) = inspection.await.expect("turn before HTML cleanup");

        let list = std::fs::read_to_string(home.path().join(".config/mimeapps.list"))
            .expect("mimeapps.list");
        assert!(list.contains("x-scheme-handler/https="), "{list}");
        assert!(!list.contains("text/html"), "{list}");
        drop(inspection);
        saving.await.expect("joined").expect("saved");
    }
}
