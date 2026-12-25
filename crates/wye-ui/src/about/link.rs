//! Opening a link from a window through Wye's own pipeline (BLK-17): the
//! About window's homepage, the first-run window's extension links and the
//! links in Settings.

use core::pin::Pin;
use std::collections::HashMap;
use std::time::Duration;

use cxx_qt::{CxxQtThread, Threading};
use cxx_qt_lib::QString;
use tokio::sync::mpsc;
use wye_api::{Error, context};
use zbus::zvariant::Value;

use crate::bridge::shim::ffi;
use crate::service;

/// How long the compositor may take to answer with an activation token; the
/// link opens without one after that. The picker's `tokenWait` is the same.
const TOKEN_WAIT: Duration = Duration::from_millis(500);

/// Where the shim puts the activation token for a link. Dropped without an
/// answer when there is none to get.
pub struct LinkToken(mpsc::Sender<String>);

impl LinkToken {
    /// Hand over `token`, empty when the compositor refused one.
    pub fn answer(&self, token: &QString) {
        if self.0.try_send(token.to_string()).is_err() {
            tracing::debug!("an activation token came too late for its link");
        }
    }
}

/// Ask the service to open `url`, with an activation token from the click
/// that asked for it, so the browser may take the focus (LAUNCH-03);
/// `on_error` runs on the Qt thread with the failure, if there is one.
pub fn open<T>(thread: CxxQtThread<T>, url: String, on_error: fn(Pin<&mut T>, &Error))
where
    T: Threading + 'static,
{
    let (answer, token) = mpsc::channel(1);
    ffi::request_link_token(Box::new(LinkToken(answer)));
    service::request(
        thread,
        move |proxy| async move { proxy.open_link(&url, link_context(token).await).await },
        move |object, result| {
            if let Err(error) = result {
                on_error(object, &error);
            }
        },
    );
}

/// The `OpenLink` context: the activation token once `token` has it, nothing
/// when it was refused, there is none or it takes longer than [`TOKEN_WAIT`].
async fn link_context(mut token: mpsc::Receiver<String>) -> HashMap<&'static str, Value<'static>> {
    tokio::time::timeout(TOKEN_WAIT, token.recv())
        .await
        .ok()
        .flatten()
        .filter(|token| !token.is_empty())
        .map(|token| (context::ACTIVATION_TOKEN, Value::from(token)))
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn launch_03_the_link_carries_the_token_of_its_click() {
        let (answer, token) = mpsc::channel(1);
        LinkToken(answer).answer(&QString::from("token-1"));
        let link = link_context(token).await;
        assert_eq!(
            link.get(context::ACTIVATION_TOKEN),
            Some(&Value::from("token-1"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn launch_03_a_link_without_a_token_still_opens() {
        let (refused, token) = mpsc::channel(1);
        LinkToken(refused).answer(&QString::default());
        assert!(link_context(token).await.is_empty(), "refused");

        let (dropped, token) = mpsc::channel(1);
        drop(LinkToken(dropped));
        assert!(link_context(token).await.is_empty(), "not Wayland");

        let (_silent, token) = mpsc::channel(1);
        assert!(link_context(token).await.is_empty(), "no answer");
    }
}
