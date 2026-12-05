//! From a D-Bus call to the GTK main thread, and the answer back (PICK-23).
//!
//! Every call becomes a [`Parcel`] on one bounded channel, so calls keep
//! their order, and those that arrive before the application runs wait in it.
//! A call that shows something carries its own reply: it answers once the GTK
//! thread took the surface, so a link is never left waiting on a picker that
//! did not come. A show whose caller stopped waiting is dropped before it is
//! shown, or taken back when the caller gave up while it was being shown.
//!
//! wye-ui answers the same calls through its own `outcome.rs`.

use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use crate::route::{Action, Delivery, UiCommand};
use crate::surface::Surface;

/// Parcels kept while the GTK thread takes none. A bus activation brings one
/// or two; more means the application never started.
const MAX_WAITING: usize = 32;

/// Longest a show waits for the GTK thread.
///
/// The service gives a UI host with others behind it half of the 10 s it has
/// for all of them (ADV-12), then asks the next one. The answer, and with it
/// any chance of a late picker, has to be settled before that.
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

/// One delivery, with the reply of the call that waits for it.
#[derive(Debug)]
pub struct Parcel {
    delivery: Delivery,
    reply: Option<oneshot::Sender<Shown>>,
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
        self.queue(command.into_delivery(), None)
    }

    /// Queue `command` and wait up to `within` for the GTK thread to say
    /// whether it showed it (PICK-23).
    ///
    /// # Errors
    ///
    /// [`Refused::Late`] when it did not answer in time, in which case the
    /// show never stays on screen; otherwise why it was not queued or shown.
    pub async fn show(&self, command: UiCommand, within: Duration) -> Shown {
        let (reply, mut answer) = oneshot::channel();
        self.queue(command.into_delivery(), Some(reply))?;
        let waited = tokio::time::timeout(within, &mut answer).await;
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
    fn queue(&self, delivery: Delivery, reply: Option<oneshot::Sender<Shown>>) -> Shown {
        self.0
            .try_send(Parcel { delivery, reply })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => Refused::Full,
                mpsc::error::TrySendError::Closed(_) => Refused::Closed,
            })
    }
}

impl Parcel {
    /// Carry the delivery out with `act`, on the GTK thread, and answer its
    /// caller. A show whose caller stopped waiting is dropped unshown; one
    /// whose caller gave up while `act` ran is taken back by a second `act`
    /// ([`taken_back`]).
    pub fn open(self, mut act: impl FnMut(&Delivery) -> Shown) {
        let Some(reply) = self.reply else {
            if let Err(error) = act(&self.delivery) {
                tracing::warn!(%error, "cannot do what the service asked");
            }
            return;
        };
        if reply.is_closed() {
            tracing::warn!("dropping a request its caller stopped waiting for");
            return;
        }
        let Err(Ok(())) = reply.send(act(&self.delivery)) else {
            return;
        };
        if let Some(Err(error)) = taken_back(&self.delivery).map(|undo| act(&undo)) {
            tracing::warn!(%error, "cannot take back a show nobody waits for");
        }
    }
}

/// What takes back `delivery` once nobody waits for what it showed: the
/// picker closes and the tray menu toggles again. A window stays; no link
/// waits on it.
fn taken_back(delivery: &Delivery) -> Option<Delivery> {
    let Delivery::Route(route) = delivery else {
        return None;
    };
    match (route.surface, route.action) {
        (Surface::Picker, Action::Show) => Some(
            UiCommand::ClosePicker {
                request_id: route.key.clone(),
            }
            .into_delivery(),
        ),
        (_, Action::Toggle) => Some(delivery.clone()),
        _ => None,
    }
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

    #[tokio::test]
    async fn pick_23_a_show_that_timed_out_is_never_shown() {
        let (outbox, mut inbox) = channel();
        let late = outbox.show(picker(), Duration::from_millis(10)).await;
        assert_eq!(late, Err(Refused::Late));
        let mut shown = Vec::new();
        inbox.try_recv().expect("queued").open(|delivery| {
            shown.push(delivery.clone());
            Ok(())
        });
        assert!(shown.is_empty(), "{shown:?}");
    }

    #[tokio::test]
    async fn tray_08_identical_calls_are_each_answered_for_their_own_delivery() {
        let (outbox, mut inbox) = channel();
        let first = outbox.show(menu(), Duration::from_millis(10)).await;
        assert_eq!(first, Err(Refused::Late));
        let second = tokio::spawn(async move { outbox.show(menu(), SHOW_DEADLINE).await });
        let mut toggles = 0;
        while let Some(parcel) = inbox.recv().await {
            parcel.open(|_| {
                toggles += 1;
                Ok(())
            });
        }
        assert_eq!(second.await.expect("joined"), Ok(()));
        assert_eq!(toggles, 1, "the call that gave up toggles nothing");
    }

    #[test]
    fn pick_23_a_picker_nobody_waits_for_any_more_is_closed() {
        let (reply, answer) = oneshot::channel();
        let mut answer = Some(answer);
        let mut done = Vec::new();
        Parcel {
            delivery: picker().into_delivery(),
            reply: Some(reply),
        }
        .open(|delivery| {
            done.push(delivery.clone());
            drop(answer.take());
            Ok(())
        });
        let close = UiCommand::ClosePicker {
            request_id: "1".to_owned(),
        };
        assert_eq!(done, [picker().into_delivery(), close.into_delivery()]);
    }

    #[tokio::test]
    async fn pick_23_a_surface_that_cannot_be_shown_fails_its_call() {
        let (outbox, mut inbox) = channel();
        let call = tokio::spawn(async move { outbox.show(picker(), SHOW_DEADLINE).await });
        let broken = Refused::Surface("broken".to_owned());
        inbox
            .recv()
            .await
            .expect("queued")
            .open(|_| Err(broken.clone()));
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
