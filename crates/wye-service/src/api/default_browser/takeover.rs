//! DEF-03, ONB-11: another app took over as the default browser. One
//! notification per takeover with "Make Wye Default" and "Keep <App>",
//! none while the user chose to keep that app.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::JoinHandle;
use wye_core::DesktopId;
use wye_desktop::default_browser::Registration;

use crate::context::ServiceContext;
use crate::platform::Notification;

/// Action key of "Make Wye Default".
pub(crate) const MAKE_DEFAULT_ACTION: &str = "wye-make-default";
/// Action key of "Keep <App>".
pub(crate) const KEEP_ACTION: &str = "wye-keep-default";

/// The browser to name in the current takeover notice.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TookOver {
    app: DesktopId,
    generation: u64,
}

/// What takeover detection remembers.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    observation: Mutex<Observation>,
    changed: Notify,
}

/// The latest registration and the actionable notification, if one is shown.
#[derive(Debug, Default)]
struct Observation {
    generation: u64,
    last: Option<Registration>,
    unresolved: bool,
    pending: Option<TookOver>,
    shown: Option<(u64, u32, DesktopId)>,
}

impl Watch {
    /// Returns the guard for this watch's current observation.
    fn lock(&self) -> MutexGuard<'_, Observation> {
        self.observation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns this watch's generation to stamp a pending registration read.
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// Records `now` unless a newer observation or repair superseded the read
    /// started at `generation`. DEF-03: an unresolved loss follows the current
    /// default app until Wye returns or the user keeps the app.
    pub fn saw(&self, generation: u64, now: Registration) {
        let mut seen = self.lock();
        if seen.generation != generation {
            return;
        }
        let before = seen.last.replace(now.clone());
        if before.as_ref().is_some_and(|before| {
            before.is_default == now.is_default && before.current == now.current
        }) {
            return;
        }
        seen.generation += 1;
        seen.unresolved =
            !now.is_default && (seen.unresolved || before.is_some_and(|before| before.is_default));
        seen.pending = if seen.unresolved {
            now.current.map(|app| TookOver {
                app,
                generation: seen.generation,
            })
        } else {
            None
        };
        self.changed.notify_one();
    }

    /// Takes the retired notice ID and the latest pending takeover for the
    /// delivery worker. Intermediate observations require no delivery.
    fn work(&self) -> (Option<u32>, Option<TookOver>) {
        let mut seen = self.lock();
        let retired = seen
            .shown
            .as_ref()
            .is_some_and(|(generation, _, _)| *generation != seen.generation);
        let close = if retired {
            seen.shown.take().map(|(_, id, _)| id)
        } else {
            None
        };
        (close, seen.pending.take())
    }

    /// Registers button actions for notification `id` naming `app`, returning
    /// false if the observation that requested it has been superseded.
    pub fn shown(&self, generation: u64, id: u32, app: DesktopId) -> bool {
        let mut seen = self.lock();
        if seen.generation != generation {
            return false;
        }
        seen.shown = Some((generation, id, app));
        true
    }

    /// The app named by notification `id`, forgetting it.
    pub fn answered(&self, id: u32) -> Option<DesktopId> {
        let mut seen = self.lock();
        match seen.shown.as_ref() {
            Some((generation, shown, _)) if *generation == seen.generation && *shown == id => {
                seen.shown.take().map(|(_, _, app)| app)
            }
            _ => None,
        }
    }

    /// Retires the current notice and any pending reply before closing it in
    /// the delivery worker.
    pub fn withdraw(&self) {
        let mut seen = self.lock();
        self.retire(&mut seen);
    }

    /// Retires the notice for the kept browser `app` unless a newer browser
    /// was observed while the preference was being saved (DEF-03, ONB-11).
    pub fn kept(&self, app: Option<&DesktopId>) {
        let mut seen = self.lock();
        if seen
            .last
            .as_ref()
            .is_none_or(|last| last.current.as_ref() == app)
        {
            self.retire(&mut seen);
        }
    }

    /// Retires the notices in `seen` and wakes the delivery worker to close them.
    fn retire(&self, seen: &mut Observation) {
        seen.generation += 1;
        seen.unresolved = false;
        seen.pending = None;
        self.changed.notify_one();
    }
}

/// One worker collects late takeover IDs without blocking registration.
const NOTICE_REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum time the worker waits for the daemon to close a retired notice.
const NOTICE_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// A notice whose ID never arrives can still expire on the server (DEF-03).
const NOTICE_EXPIRY_MS: i32 = 60_000;

/// Delivers and closes takeover notices for `ctx` independently of the
/// registration watcher, with at most one call and one pending notice.
pub(crate) fn spawn_delivery(ctx: &ServiceContext) -> JoinHandle<()> {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let watch = &ctx.default_browser().takeover;
        loop {
            watch.changed.notified().await;
            let (retired, pending) = watch.work();
            if let Some(id) = retired {
                close(&ctx, id).await;
            }
            if let Some(takeover) = pending {
                deliver(&ctx, takeover).await;
            }
        }
    })
}

/// Shows the notice for `takeover` through `ctx` if it is still current and
/// the user has not kept its browser. Closes any reply overtaken by a change.
async fn deliver(ctx: &ServiceContext, TookOver { app, generation }: TookOver) {
    let Ok(environment) = ctx.environment() else {
        return;
    };
    let kept = super::super::state::load(ctx)
        .await
        .ok()
        .and_then(|state| state.kept_default);
    if kept.as_ref() == Some(&app) {
        return;
    }
    let name = match super::super::inventory::current(ctx).await {
        Ok(scan) => super::app_ref(&scan.inventory, &environment.xdg.locale, &app).name,
        Err(_) => app.to_string(),
    };
    let watch = &ctx.default_browser().takeover;
    if watch.generation() != generation {
        return;
    }
    let notification = notification(&name);
    match tokio::time::timeout(
        NOTICE_REPLY_TIMEOUT,
        ctx.platform().notifier.notify_with_reply(&notification),
    )
    .await
    {
        Ok(Ok(id)) => {
            if !watch.shown(generation, id, app) {
                close(ctx, id).await;
            }
        }
        Ok(Err(error)) => tracing::warn!(%error, "cannot show the takeover notification"),
        Err(error) => tracing::warn!(%error, "takeover notification timed out"),
    }
}

/// Asks the notifier of `ctx` to close the retired takeover notice `id`.
async fn close(ctx: &ServiceContext, id: u32) {
    match tokio::time::timeout(NOTICE_CLOSE_TIMEOUT, ctx.platform().notifier.close(id)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::debug!(%error, id, "cannot withdraw the takeover notification"),
        Err(error) => tracing::debug!(%error, id, "closing the takeover notification timed out"),
    }
}

/// Builds a takeover notification naming the browser with display `name`.
pub(crate) fn notification(name: &str) -> Notification {
    Notification {
        summary: "Wye is no longer your default browser".to_owned(),
        body: format!("{name} took over, so links skip Wye."),
        actions: vec![
            (
                MAKE_DEFAULT_ACTION.to_owned(),
                "Make Wye Default".to_owned(),
            ),
            (KEEP_ACTION.to_owned(), format!("Keep {name}")),
        ],
        expire_after_ms: Some(NOTICE_EXPIRY_MS),
        ..Notification::default()
    }
}

/// Listens for takeover notification buttons and applies the chosen action to `ctx`.
pub(crate) fn spawn(ctx: &ServiceContext) -> JoinHandle<()> {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let mut presses = ctx.platform().notifier.actions();
        loop {
            let press = match presses.recv().await {
                Ok(press) => press,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "missed notification buttons");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            let action = press.action.as_str();
            if action != MAKE_DEFAULT_ACTION && action != KEEP_ACTION {
                continue;
            }
            let Some(app) = ctx.default_browser().takeover.answered(press.id) else {
                continue;
            };
            let answered = if action == MAKE_DEFAULT_ACTION {
                super::make_default(&ctx).await
            } else {
                super::keep(&ctx, Some(app)).await
            };
            if let Err(error) = answered {
                tracing::warn!(%error, action, "cannot answer the takeover notification");
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses the test desktop ID `text`.
    fn id(text: &str) -> DesktopId {
        DesktopId::new(text).expect("valid")
    }

    #[test]
    fn only_losing_the_default_counts() {
        let watch = Watch::default();
        let other = Registration {
            is_default: false,
            current: Some(id("firefox.desktop")),
            http: Some(id("firefox.desktop")),
            https: Some(id("firefox.desktop")),
            plasma: None,
        };
        let wye = Registration {
            is_default: true,
            current: None,
            http: Some(id("dev.soldunov.wye.desktop")),
            https: Some(id("dev.soldunov.wye.desktop")),
            plasma: None,
        };
        watch.saw(watch.generation(), other.clone());
        assert_eq!(watch.work(), (None, None), "never default yet");
        watch.saw(watch.generation(), wye);
        assert_eq!(watch.work(), (None, None));
        watch.saw(watch.generation(), other.clone());
        let Some(takeover) = watch.work().1 else {
            panic!("expected a takeover");
        };
        assert_eq!(takeover.app, id("firefox.desktop"));
        watch.saw(watch.generation(), other.clone());
        assert_eq!(watch.work(), (None, None), "one notification per takeover");

        assert!(watch.shown(takeover.generation, 1, takeover.app));
        let next = id("chromium.desktop");
        watch.saw(
            watch.generation(),
            Registration {
                current: Some(next.clone()),
                ..other
            },
        );
        assert_eq!(watch.answered(1), None, "ONB-11: the old button is stale");
        let (retired, pending) = watch.work();
        assert_eq!(retired, Some(1));
        assert_eq!(pending.expect("updated takeover").app, next);
    }

    /// DEF-03: Keep reobserves a Wye registration that supersedes the kept browser.
    #[tokio::test]
    async fn def03_keep_reobserves_a_registration_read_it_retired() {
        let home = tempfile::tempdir().expect("home");
        let ctx = super::super::tests::context(home.path());
        let watch = &ctx.default_browser().takeover;
        let wye = super::super::change::wye_id().expect("Wye ID");
        let registration = |app: &DesktopId| Registration {
            is_default: app == &wye,
            current: (app != &wye).then(|| app.clone()),
            http: Some(app.clone()),
            https: Some(app.clone()),
            plasma: None,
        };
        let firefox = id("firefox.desktop");
        watch.saw(watch.generation(), registration(&wye));
        watch.saw(watch.generation(), registration(&firefox));

        let read_started = watch.generation();
        std::fs::write(
            home.path().join(".config/mimeapps.list"),
            format!("[Default Applications]\nx-scheme-handler/http={wye}\nx-scheme-handler/https={wye}\n"),
        )
        .expect("Wye restored outside the service");
        super::super::keep(&ctx, Some(firefox)).await.expect("Keep");
        watch.saw(read_started, registration(&wye));

        let brave = id("brave.desktop");
        watch.saw(watch.generation(), registration(&brave));
        let (_, notice) = watch.work();
        assert_eq!(notice.expect("the next takeover was noticed").app, brave);
    }

    /// ONB-11: keeping an old default leaves an already observed takeover pending.
    #[test]
    fn onb11_keeping_the_previous_browser_preserves_the_new_takeover() {
        let watch = Watch::default();
        let registration = |is_default, current| Registration {
            is_default,
            current,
            http: None,
            https: None,
            plasma: None,
        };
        let first = id("firefox.desktop");
        let second = id("chromium.desktop");
        watch.saw(0, registration(true, None));
        watch.saw(watch.generation(), registration(false, Some(first.clone())));
        let notice = watch.work().1.expect("first browser took over");
        assert!(watch.shown(notice.generation, 1, notice.app));
        assert_eq!(watch.answered(1), Some(first.clone()));
        watch.saw(
            watch.generation(),
            registration(false, Some(second.clone())),
        );
        watch.kept(Some(&first));
        assert_eq!(
            watch.work().1.expect("new takeover remains pending").app,
            second
        );
    }

    /// ONB-11: Keep detects a new default before the watcher observes it.
    #[tokio::test]
    async fn onb11_keep_detects_a_new_browser_that_the_watcher_has_not_seen() {
        let home = tempfile::tempdir().expect("home");
        let ctx = super::super::tests::context(home.path());
        let watch = &ctx.default_browser().takeover;
        watch.saw(
            0,
            Registration {
                is_default: true,
                current: None,
                http: None,
                https: None,
                plasma: None,
            },
        );
        let firefox = id("firefox.desktop");
        watch.saw(
            watch.generation(),
            Registration {
                is_default: false,
                current: Some(firefox.clone()),
                http: Some(firefox.clone()),
                https: Some(firefox.clone()),
                plasma: None,
            },
        );
        std::fs::write(
            home.path()
                .join(".local/share/applications/chromium.desktop"),
            "[Desktop Entry]\nType=Application\nName=Chromium\nExec=chromium %u\n",
        )
        .expect("Chromium installed");
        std::fs::write(
            home.path().join(".config/mimeapps.list"),
            "[Default Applications]\nx-scheme-handler/http=chromium.desktop\nx-scheme-handler/https=chromium.desktop\n",
        )
        .expect("Chromium took over before the watcher read it");
        super::super::keep(&ctx, Some(firefox)).await.expect("Keep");
        assert_eq!(
            watch.work().1.expect("new takeover remains pending").app,
            id("chromium.desktop")
        );
    }

    /// ONB-11: a registration read failure still retires the kept browser's notice.
    #[tokio::test]
    async fn onb11_keep_retires_the_notice_when_registration_cannot_be_read() {
        let ctx = ServiceContext::new(crate::platform::fake::FakePlatform::new().platform());
        let watch = &ctx.default_browser().takeover;
        let firefox = id("firefox.desktop");
        assert!(watch.shown(watch.generation(), 7, firefox.clone()));

        super::super::observe(&ctx, |watch| watch.kept(Some(&firefox))).await;

        assert_eq!(watch.work().0, Some(7));
        assert_eq!(watch.answered(7), None);
    }

    #[test]
    fn a_button_answers_only_its_notification() {
        let watch = Watch::default();
        assert!(watch.shown(watch.generation(), 7, id("firefox.desktop")));
        assert_eq!(watch.answered(8), None);
        assert_eq!(watch.answered(7), Some(id("firefox.desktop")));
        assert_eq!(watch.answered(7), None);
    }

    #[test]
    fn a_withdrawn_notification_answers_nothing() {
        let watch = Watch::default();
        watch.withdraw();
        assert!(watch.shown(watch.generation(), 7, id("firefox.desktop")));
        watch.withdraw();
        assert_eq!(watch.work().0, Some(7));
        assert_eq!(watch.answered(7), None, "ONB-11: a stale Keep button");
    }

    #[test]
    fn the_notification_offers_both_answers() {
        let shown = notification("Firefox");
        assert!(shown.body.contains("Firefox took over"));
        assert_eq!(shown.actions[1].1, "Keep Firefox");
    }
}
