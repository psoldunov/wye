//! DEF-03, ONB-11: another app took over as the default browser. One
//! notification per takeover with "Make Wye Default" and "Keep <App>",
//! none while the user chose to keep that app.

use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::task::JoinHandle;
use wye_core::DesktopId;
use wye_desktop::default_browser::Registration;

use crate::context::ServiceContext;
use crate::platform::Notification;

/// Action key of "Make Wye Default".
pub(crate) const MAKE_DEFAULT_ACTION: &str = "wye-make-default";
/// Action key of "Keep <App>".
pub(crate) const KEEP_ACTION: &str = "wye-keep-default";

/// Wye stopped being the default; `app` has the links now, when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TookOver {
    pub app: Option<DesktopId>,
    pub generation: u64,
}

/// What takeover detection remembers.
#[derive(Debug, Default)]
pub(crate) struct Watch(Mutex<Observation>);

/// The latest registration and the actionable notification, if one is shown.
#[derive(Debug, Default)]
struct Observation {
    generation: u64,
    last: Option<Registration>,
    shown: Option<(u32, DesktopId)>,
}

impl Watch {
    /// Returns the guard for this watch's current observation.
    fn lock(&self) -> MutexGuard<'_, Observation> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns this watch's generation to stamp a pending registration read.
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// Records `now` unless a newer observation or repair superseded the read
    /// started at `generation`. Returns a new takeover and the ID to close
    /// when Wye is default again.
    pub fn saw(&self, generation: u64, now: Registration) -> (Option<TookOver>, Option<u32>) {
        let mut seen = self.lock();
        if seen.generation != generation || seen.last.as_ref() == Some(&now) {
            return (None, None);
        }
        seen.generation += 1;
        let before = seen.last.replace(now.clone());
        if now.is_default {
            return (None, seen.shown.take().map(|(id, _)| id));
        }
        let takeover = before
            .is_some_and(|before| before.is_default)
            .then_some(TookOver {
                app: now.current,
                generation: seen.generation,
            });
        (takeover, None)
    }

    /// Registers button actions for notification `id` naming `app`, returning
    /// false if the observation that requested it has been superseded.
    pub fn shown(&self, generation: u64, id: u32, app: DesktopId) -> bool {
        let mut seen = self.lock();
        if seen.generation != generation {
            return false;
        }
        seen.shown = Some((id, app));
        true
    }

    /// The app named by notification `id`, forgetting it.
    pub fn answered(&self, id: u32) -> Option<DesktopId> {
        let mut seen = self.lock();
        match seen.shown.as_ref() {
            Some((shown, _)) if *shown == id => seen.shown.take().map(|(_, app)| app),
            _ => None,
        }
    }

    /// Retires in-flight replies and returns the ID of the withdrawn notice.
    pub fn withdraw(&self) -> Option<u32> {
        let mut seen = self.lock();
        seen.generation += 1;
        seen.shown.take().map(|(id, _)| id)
    }
}

/// DEF-03, ONB-11: withdraw the takeover notification of `ctx`, if shown.
pub(crate) async fn withdraw(ctx: &ServiceContext) {
    if let Some(id) = ctx.default_browser().takeover.withdraw() {
        close(ctx, id).await;
    }
}

/// Asks the notifier of `ctx` to close the retired takeover notice `id`.
pub(crate) async fn close(ctx: &ServiceContext, id: u32) {
    if let Err(error) = ctx.platform().notifier.close(id).await {
        tracing::debug!(%error, id, "cannot withdraw the takeover notification");
    }
}

/// The notification for `app` taking over; `name` is its display name.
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
        ..Notification::default()
    }
}

/// Answer the takeover notification's buttons.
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
        assert_eq!(
            watch.saw(watch.generation(), other.clone()),
            (None, None),
            "never default yet"
        );
        assert_eq!(watch.saw(watch.generation(), wye.clone()), (None, None));
        assert_eq!(watch.saw(watch.generation(), wye), (None, None));
        assert_eq!(
            watch
                .saw(watch.generation(), other.clone())
                .0
                .and_then(|takeover| takeover.app),
            Some(id("firefox.desktop"))
        );
        assert_eq!(
            watch.saw(watch.generation(), other),
            (None, None),
            "one notification per takeover"
        );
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
        assert_eq!(watch.withdraw(), None);
        assert!(watch.shown(watch.generation(), 7, id("firefox.desktop")));
        assert_eq!(watch.withdraw(), Some(7));
        assert_eq!(watch.answered(7), None, "ONB-11: a stale Keep button");
    }

    #[test]
    fn the_notification_offers_both_answers() {
        let shown = notification("Firefox");
        assert!(shown.body.contains("Firefox took over"));
        assert_eq!(shown.actions[1].1, "Keep Firefox");
    }
}
