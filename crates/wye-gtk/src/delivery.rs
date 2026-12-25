//! From a D-Bus call to the GTK main thread, and the answer back (PICK-23).
//!
//! Every call becomes a [`Parcel`] on one bounded channel, so calls keep
//! their order, and those that arrive before the application runs wait in it.
//! A call that shows something carries its own reply: it answers once the GTK
//! thread finishes the operation. Expired popup requests are skipped or
//! closed. An ordinary window request still runs after its reply expires.
//!
//! wye-ui answers the same calls through its own `outcome.rs`.

use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};
use wye_ui_model::route::{Action, Delivery, UiCommand};

use crate::surface::{SURFACES, Surface};

/// Parcels kept while the GTK thread takes none. A bus activation brings one
/// or two; more means the application never started.
const MAX_WAITING: usize = 32;

/// Longest GTK waits for a show, subject to the service's menu budget (ADV-12).
pub const SHOW_DEADLINE: Duration = Duration::from_secs(4);

/// Why a call was not carried out.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the UI is shutting down")]
    Closed,
    #[error("the UI is not ready: {MAX_WAITING} requests are already waiting")]
    Full,
    #[error("the UI did not show the window in time")]
    Late,
    #[error("the surface cannot be shown: {0}")]
    Surface(String),
}

/// Whether the GTK thread did what a delivery asked for.
pub type Shown = Result<(), Refused>;

/// The caller waiting for the GTK operation, if any.
#[derive(Debug, Default)]
pub struct Reply {
    sender: Option<oneshot::Sender<Shown>>,
    popup_deadline: Option<Instant>,
}

impl Reply {
    /// A reply whose caller is gone by the time it is finished: the answer is
    /// lost on the way back.
    #[cfg(test)]
    pub(crate) fn unheard() -> Self {
        let (sender, _) = oneshot::channel();
        Self {
            sender: Some(sender),
            popup_deadline: None,
        }
    }

    /// The popup's deadline, when there is a caller waiting for it.
    pub fn popup_deadline(&self) -> Option<Instant> {
        self.popup_deadline
    }

    /// Whether this reply's popup has already missed its deadline.
    pub fn popup_expired(&self) -> bool {
        self.popup_deadline.is_some_and(|deadline| {
            Instant::now() >= deadline
                || self.sender.as_ref().is_some_and(oneshot::Sender::is_closed)
        })
    }

    /// Send the operation's `result`, or log an error for an unobserved action.
    pub fn finish(self, result: Shown) {
        let result = if self.popup_expired() {
            Err(Refused::Late)
        } else {
            result
        };
        if let Some(reply) = self.sender {
            let _ = reply.send(result);
        } else if let Err(error) = result {
            tracing::warn!(%error, "cannot do what the service asked");
        }
    }

    /// Wait for the popup's `ready` signal on the GTK loop. Run `close` if
    /// its caller gives up before receiving the result or mapping fails.
    pub fn wait(self, ready: oneshot::Receiver<()>, close: impl FnOnce() + 'static) {
        let Some(mut reply) = self.sender else {
            return;
        };
        gtk::glib::MainContext::ref_thread_default().spawn_local(async move {
            let result = tokio::select! {
                biased;
                () = reply.closed() => {
                    close();
                    return;
                }
                result = ready => result.map_err(|_| {
                    Refused::Surface("the popup did not map".to_owned())
                }),
            };
            let result = if self.popup_deadline.is_some_and(|end| Instant::now() >= end) {
                Err(Refused::Late)
            } else {
                result
            };
            if result.is_err() {
                close();
                let _ = reply.send(result);
            } else if reply.send(result).is_err() {
                close();
            }
        });
    }
}

/// One delivery, with the reply of the call that waits for it.
#[derive(Debug)]
pub struct Parcel {
    delivery: Delivery<Surface>,
    reply: Reply,
    /// The quit a service manager asked for ([`Outbox::stop`]).
    stop: bool,
}

/// The D-Bus side's end of the channel.
#[derive(Debug, Clone)]
pub struct Outbox(mpsc::Sender<Parcel>);

/// The GTK thread's end of the channel.
pub type Inbox = mpsc::Receiver<Parcel>;

/// A channel from the D-Bus objects to the application: both ends.
pub fn channel() -> (Outbox, Inbox) {
    let (sender, receiver) = mpsc::channel(MAX_WAITING);
    (Outbox(sender), receiver)
}

impl Outbox {
    /// Queue `command` without waiting for it (closing and quitting).
    ///
    /// # Errors
    ///
    /// [`Refused::Full`] or [`Refused::Closed`] when it cannot be queued.
    pub fn post(&self, command: UiCommand) -> Shown {
        self.queue(command.into_delivery(SURFACES), Reply::default())
    }

    /// Queue the stop a service manager asked for (`SIGTERM`): a quit that
    /// no answer can call off, since the process is ended either way
    /// (SET-06, SCR-10).
    ///
    /// # Errors
    ///
    /// As [`Self::post`].
    pub fn stop(&self) -> Shown {
        self.send(Parcel {
            delivery: Delivery::Quit,
            reply: Reply::default(),
            stop: true,
        })
    }

    /// Queue `command` and wait up to `within` for the GTK thread to say
    /// whether it showed it (PICK-23). A zero budget refuses a popup before
    /// it enters the channel.
    ///
    /// # Errors
    ///
    /// [`Refused::Late`] when it did not answer in time, or why it was not
    /// queued or shown. A window may still open after a late answer.
    pub async fn show(&self, command: UiCommand, within: Duration) -> Shown {
        let delivery = command.into_delivery(SURFACES);
        let end = Instant::now().checked_add(within).ok_or(Refused::Late)?;
        let popup_deadline = is_popup_show(&delivery).then_some(end);
        let (reply, mut answer) = oneshot::channel();
        let reply = Reply {
            sender: Some(reply),
            popup_deadline,
        };
        if reply.popup_expired() {
            return Err(Refused::Late);
        }
        self.queue(delivery, reply)?;
        let waited = tokio::time::timeout_at(end.into(), &mut answer).await;
        let answered = if let Ok(answered) = waited {
            answered.map_err(|_| Refused::Closed)
        } else {
            answer.close();
            answer.try_recv().map_err(|_| Refused::Late)
        };
        answered?
    }

    /// Put `delivery` and its `reply` at the end of the channel.
    ///
    /// # Errors
    ///
    /// [`Refused::Full`] or [`Refused::Closed`].
    fn queue(&self, delivery: Delivery<Surface>, reply: Reply) -> Shown {
        self.send(Parcel {
            delivery,
            reply,
            stop: false,
        })
    }

    /// Put `parcel` at the end of the channel.
    ///
    /// # Errors
    ///
    /// [`Refused::Full`] or [`Refused::Closed`].
    fn send(&self, parcel: Parcel) -> Shown {
        self.0.try_send(parcel).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => Refused::Full,
            mpsc::error::TrySendError::Closed(_) => Refused::Closed,
        })
    }
}

impl Parcel {
    /// Whether this is the stop [`Outbox::stop`] queued.
    pub fn is_stop(&self) -> bool {
        self.stop
    }

    /// Give the delivery and its reply to `act` on the GTK thread. A popup
    /// whose caller stopped waiting is dropped before it can touch the UI.
    pub fn open(self, act: impl FnOnce(&Delivery<Surface>, Reply)) {
        if self.reply.popup_expired() {
            tracing::warn!("dropping a request its caller stopped waiting for");
            self.reply.finish(Err(Refused::Late));
            return;
        }
        act(&self.delivery, self.reply);
    }
}

/// Whether `delivery` requests a popup that could fall back to another host.
fn is_popup_show(delivery: &Delivery<Surface>) -> bool {
    matches!(
        delivery,
        Delivery::Route(route)
            if matches!(
                (route.surface, route.action),
                (Surface::Picker, Action::Show) | (Surface::TrayMenu, Action::Toggle)
            )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shows the picker for request `1`.
    fn picker() -> UiCommand {
        UiCommand::ShowPicker {
            request_id: "1".to_owned(),
            request_json: "{}".to_owned(),
        }
    }

    /// Toggles the tray menu.
    fn menu() -> UiCommand {
        UiCommand::ShowMenu {
            menu_json: "{}".to_owned(),
        }
    }

    /// Dropping an expired picker reply skips the picker action itself.
    #[tokio::test]
    async fn pick_23_a_show_that_timed_out_is_never_shown() {
        let (outbox, mut inbox) = channel();
        let late = outbox.show(picker(), Duration::from_millis(10)).await;
        assert_eq!(late, Err(Refused::Late));
        let mut shown = Vec::new();
        inbox.try_recv().expect("queued").open(|delivery, reply| {
            shown.push(delivery.clone());
            reply.finish(Ok(()));
        });
        assert!(shown.is_empty(), "{shown:?}");
    }

    /// A slow GTK startup still opens the window requested by the caller.
    #[tokio::test]
    async fn set_04_a_window_is_shown_after_the_call_times_out() {
        let (outbox, mut inbox) = channel();
        let window = UiCommand::ShowWindow {
            window: wye_api::actions::Window::History,
            argument: String::new(),
        };
        assert_eq!(
            outbox.show(window.clone(), Duration::ZERO).await,
            Err(Refused::Late)
        );
        let mut shown = None;
        inbox.try_recv().expect("queued").open(|delivery, reply| {
            shown = Some(delivery.clone());
            reply.finish(Ok(()));
        });
        assert_eq!(shown, Some(window.into_delivery(SURFACES)));
    }

    /// The matching delivery alone finishes each menu toggle's reply.
    #[tokio::test]
    async fn tray_08_identical_calls_are_each_answered_for_their_own_delivery() {
        let (outbox, mut inbox) = channel();
        let first = outbox.show(menu(), Duration::from_millis(10)).await;
        assert_eq!(first, Err(Refused::Late));
        let second = tokio::spawn(async move { outbox.show(menu(), SHOW_DEADLINE).await });
        let mut toggles = 0;
        while let Some(parcel) = inbox.recv().await {
            parcel.open(|_, reply| {
                toggles += 1;
                reply.finish(Ok(()));
            });
        }
        assert_eq!(second.await.expect("joined"), Ok(()));
        assert_eq!(toggles, 1, "the call that gave up toggles nothing");
    }

    /// A picker awaiting its map signal is closed if the caller gives up.
    #[test]
    fn pick_23_a_picker_nobody_waits_for_any_more_is_closed() {
        let context = gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                let (sender, answer) = oneshot::channel();
                let (_mapped, ready) = oneshot::channel();
                let (closed, mut closure) = oneshot::channel();
                Reply {
                    sender: Some(sender),
                    popup_deadline: Some(Instant::now() + SHOW_DEADLINE),
                }
                .wait(ready, move || closed.send(()).expect("observed"));
                drop(answer);
                assert!(context.iteration(false));
                assert_eq!(closure.try_recv(), Ok(()));
            })
            .expect("acquired test context");
    }

    /// The error from a picker that cannot be shown reaches the caller.
    #[tokio::test]
    async fn pick_23_a_surface_that_cannot_be_shown_fails_its_call() {
        let (outbox, mut inbox) = channel();
        let call = tokio::spawn(async move { outbox.show(picker(), SHOW_DEADLINE).await });
        let broken = Refused::Surface("broken".to_owned());
        inbox
            .recv()
            .await
            .expect("queued")
            .open(|_, reply| reply.finish(Err(broken.clone())));
        assert_eq!(call.await.expect("joined"), Err(broken));
    }

    #[test]
    fn the_channel_is_bounded() {
        let (outbox, _inbox) = channel();
        for _ in 0..MAX_WAITING {
            outbox.post(UiCommand::Quit).expect("kept");
        }
        assert_eq!(outbox.post(UiCommand::Quit), Err(Refused::Full));
    }
}
