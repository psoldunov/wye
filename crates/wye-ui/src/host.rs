//! The UI host on the session bus: `dev.soldunov.wye.PickerHost1` and
//! `dev.soldunov.wye.Windows1` at `/dev/soldunov/wye/Ui`, and single
//! instance by owning `dev.soldunov.wye.Ui` (SET-04, `docs/dbus-api.md`
//! "UI host").
//!
//! The interfaces only validate and forward: each call becomes a
//! [`UiCommand`] for the [`Dispatcher`], which the Qt thread turns into a
//! call on the surface's QML (see `crate::route`). A call that shows
//! something answers once the Qt thread says whether it did (`crate::outcome`).

use std::time::Duration;

use wye_api::Error;
use wye_api::actions::Window;
use wye_api::names::{UI_BUS_NAME, UI_OBJECT_PATH};
use wye_api::proxy::Windows1Proxy;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};

use crate::dispatch::Dispatcher;
use crate::outcome;
use crate::picker::view::PickerView;
use crate::route::{Delivery, UiCommand};
use crate::tray_menu::MenuView;

/// Longest a call waits for the Qt thread to show something: the service's
/// whole budget for a lone UI host. With another host behind this one the
/// service gives up sooner and closes the picker here (ADV-12).
const SHOW_DEADLINE: Duration = Duration::from_secs(10);

/// Argument keys only the self-test fixtures use (`fixtures/*.json`). On the
/// live path they would switch a resident window to fixture data, whose edits
/// never reach the service (SET-06), so they are dropped there.
const SELF_TEST_KEYS: [&str; 11] = [
    "confirmClose",
    "desktop",
    "edit",
    "fixture",
    "query",
    "reference",
    "scheme",
    "selfTest",
    "sheet",
    "step",
    "trace",
];

/// `dev.soldunov.wye.PickerHost1`.
pub struct PickerHost {
    dispatcher: &'static Dispatcher,
}

/// `dev.soldunov.wye.Windows1`.
pub struct Windows {
    dispatcher: &'static Dispatcher,
}

/// A window or picker argument as the live path accepts it: `argument` without
/// the keys only fixtures use. Anything but a JSON object holding one of them
/// is returned unchanged.
pub fn live_argument(argument: &str) -> String {
    let Ok(object) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(argument)
    else {
        return argument.to_owned();
    };
    if !object
        .keys()
        .any(|key| SELF_TEST_KEYS.contains(&key.as_str()))
    {
        return argument.to_owned();
    }
    let live: serde_json::Map<_, _> = object
        .into_iter()
        .filter(|(key, _)| !SELF_TEST_KEYS.contains(&key.as_str()))
        .collect();
    serde_json::Value::Object(live).to_string()
}

/// Queues `command` for the Qt thread without waiting for it.
///
/// # Errors
///
/// When the dispatcher refuses it.
fn send(dispatcher: &Dispatcher, command: UiCommand) -> Result<(), Error> {
    dispatcher
        .send(command.into_delivery())
        .map_err(|error| Error::failed(error.to_string()))
}

/// Queues `command` and waits until the Qt thread says whether its surface
/// took it, so a window that cannot load fails the call (PICK-23). A picker
/// still loading when the wait ends is closed behind it, so the link the
/// caller then opens another way leaves no picker.
///
/// # Errors
///
/// When the dispatcher refuses it, the surface cannot be shown, or the Qt
/// thread does not answer within [`SHOW_DEADLINE`].
async fn show(dispatcher: &Dispatcher, command: UiCommand) -> Result<(), Error> {
    let give_up = match &command {
        UiCommand::ShowPicker { request_id, .. } => Some(UiCommand::ClosePicker {
            request_id: request_id.clone(),
        }),
        _ => None,
    };
    let delivery = command.into_delivery();
    let waiting = match &delivery {
        Delivery::Route(route) => Some((route.clone(), outcome::global().expect(route))),
        Delivery::Quit => None,
    };
    if let Err(error) = dispatcher.send(delivery) {
        if let Some((route, _)) = &waiting {
            outcome::global().withdraw(route);
        }
        return Err(Error::failed(error.to_string()));
    }
    let Some((_, shown)) = waiting else {
        return Ok(());
    };
    match tokio::time::timeout(SHOW_DEADLINE, shown).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err(Error::failed("the window could not be shown")),
        Ok(Err(_)) | Err(_) => {
            if let Some(close) = give_up {
                send(dispatcher, close)?;
            }
            Err(Error::failed("the UI did not show the window in time"))
        }
    }
}

fn require_id(request_id: &str) -> Result<(), Error> {
    if request_id.is_empty() {
        Err(Error::invalid_args("request_id is empty"))
    } else {
        Ok(())
    }
}

#[zbus::interface(name = "dev.soldunov.wye.PickerHost1")]
impl PickerHost {
    /// Show the picker, or replace the request it shows (PICK-27).
    ///
    /// The request is read here exactly as the picker reads it, so one it
    /// cannot show is refused now and the service opens the link through its
    /// stand-in, instead of waiting for an answer that never comes.
    async fn show_picker(&self, request_id: &str, request: &str) -> Result<(), Error> {
        require_id(request_id)?;
        PickerView::parse(request).map_err(|error| Error::invalid_args(error.to_string()))?;
        show(
            self.dispatcher,
            UiCommand::ShowPicker {
                request_id: request_id.to_owned(),
                request_json: live_argument(request),
            },
        )
        .await
    }

    /// Close the picker showing `request_id` (superseded, or the screen
    /// locked).
    fn close_picker(&self, request_id: &str) -> Result<(), Error> {
        require_id(request_id)?;
        send(
            self.dispatcher,
            UiCommand::ClosePicker {
                request_id: request_id.to_owned(),
            },
        )
    }

    /// Toggle the tray-menu popup (TRAY-08).
    async fn show_menu(&self, menu: &str) -> Result<(), Error> {
        MenuView::parse(menu).map_err(|error| Error::invalid_args(error.to_string()))?;
        show(
            self.dispatcher,
            UiCommand::ShowMenu {
                menu_json: menu.to_owned(),
            },
        )
        .await
    }
}

#[zbus::interface(name = "dev.soldunov.wye.Windows1")]
impl Windows {
    /// Open or raise a window (SET-04: one of each).
    async fn show_window(&self, window: &str, argument: &str) -> Result<(), Error> {
        let window = window
            .parse::<Window>()
            .map_err(|error| Error::invalid_args(error.to_string()))?;
        show(
            self.dispatcher,
            UiCommand::ShowWindow {
                window,
                argument: live_argument(argument),
            },
        )
        .await
    }

    /// Quit the UI host.
    fn quit(&self) -> Result<(), Error> {
        send(self.dispatcher, UiCommand::Quit)
    }
}

/// How the start went.
#[derive(Debug)]
pub enum Claim {
    /// This process owns [`UI_BUS_NAME`] and serves the interfaces.
    Owner(zbus::Connection),
    /// Another `wye-ui` owns it and got this start's window, if any.
    Forwarded,
}

/// Serve the interfaces on `builder`'s bus, then take [`UI_BUS_NAME`]. When
/// another process owns it, hand it `forward` with `Windows1.ShowWindow`.
///
/// The objects are served first, so the call that bus-activated this
/// process is answered; until QML attaches, the dispatcher keeps it.
///
/// # Errors
///
/// When the bus is unreachable, the objects cannot be served, or the
/// forwarded call fails.
pub async fn claim(
    builder: zbus::connection::Builder<'_>,
    dispatcher: &'static Dispatcher,
    forward: Option<(Window, &str)>,
) -> anyhow::Result<Claim> {
    let connection = builder
        .serve_at(UI_OBJECT_PATH, PickerHost { dispatcher })?
        .serve_at(UI_OBJECT_PATH, Windows { dispatcher })?
        .build()
        .await?;
    let reply = DBusProxy::new(&connection)
        .await?
        .request_name(UI_BUS_NAME.try_into()?, RequestNameFlags::DoNotQueue.into())
        .await?;
    match reply {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {
            Ok(Claim::Owner(connection))
        }
        RequestNameReply::Exists | RequestNameReply::InQueue => {
            if let Some((window, argument)) = forward {
                Windows1Proxy::new(&connection)
                    .await?
                    .show_window(window.as_str(), argument)
                    .await?;
            }
            Ok(Claim::Forwarded)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::Delivery;
    use crate::test_bus::PrivateBus;

    fn leak() -> &'static Dispatcher {
        Box::leak(Box::default())
    }

    #[tokio::test]
    async fn a_second_start_forwards_its_window_to_the_first() {
        // SET-04: one UI host; starting it again raises the window asked for.
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let first = leak();
        let owner = claim(bus.builder(), first, None).await.expect("first");
        assert!(matches!(owner, Claim::Owner(_)));
        let recorder = Recorder::default();
        first.attach(Box::new(recorder.clone())).expect("attached");

        let second = leak();
        let forwarded = claim(bus.builder(), second, Some((Window::History, "")))
            .await
            .expect("second");
        assert!(matches!(forwarded, Claim::Forwarded));

        let seen = recorder.seen();
        let [Delivery::Route(route)] = seen.as_slice() else {
            panic!("expected one route, got {seen:?}");
        };
        assert_eq!(route.key, "history");
    }

    #[tokio::test]
    async fn malformed_requests_are_the_callers_mistake() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let dispatcher = leak();
        let Claim::Owner(_owner) = claim(bus.builder(), dispatcher, None).await.expect("claim")
        else {
            panic!("expected to own the name");
        };
        dispatcher
            .attach(Box::new(Recorder::default()))
            .expect("attached");
        let client = bus.builder().build().await.expect("client");
        let picker = wye_api::proxy::PickerHost1Proxy::new(&client)
            .await
            .expect("proxy");
        let error = picker.show_picker("1", "[").await.expect_err("rejected");
        assert!(matches!(error, Error::InvalidArgs(_)), "{error:?}");
        let error = picker.show_picker("", "{}").await.expect_err("rejected");
        assert!(matches!(error, Error::InvalidArgs(_)), "{error:?}");
        // A request the picker could not show: refused now, so the service
        // opens the link through its stand-in (PICK-23).
        let unreadable = r#"{"keys": {"actions": {"private-modifier": ["Return"]}}}"#;
        let error = picker
            .show_picker("1", unreadable)
            .await
            .expect_err("rejected");
        assert!(matches!(error, Error::InvalidArgs(_)), "{error:?}");
        let windows = Windows1Proxy::new(&client).await.expect("proxy");
        let error = windows.show_window("nope", "").await.expect_err("rejected");
        assert!(matches!(error, Error::InvalidArgs(_)), "{error:?}");
        picker
            .show_picker("1", "{}")
            .await
            .expect("a valid request");
    }

    #[derive(Clone, Default)]
    struct Recorder(std::sync::Arc<std::sync::Mutex<Vec<Delivery>>>);

    impl Recorder {
        fn seen(&self) -> Vec<Delivery> {
            self.0.lock().expect("not poisoned").clone()
        }
    }

    impl crate::dispatch::Sink for Recorder {
        /// Records `delivery` and reports it shown, as a loaded window would.
        fn deliver(&self, delivery: Delivery) -> Result<(), crate::dispatch::SinkClosed> {
            if let Delivery::Route(route) = &delivery {
                outcome::global().report(route, true);
            }
            self.0.lock().expect("not poisoned").push(delivery);
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_picker_not_shown_in_time_is_closed_behind_the_refusal() {
        // PICK-23: the service opens the link another way, so no picker for
        // it may stay.
        let dispatcher = leak();
        let recorder = Silent::default();
        dispatcher
            .attach(Box::new(recorder.clone()))
            .expect("attached");
        let command = UiCommand::ShowPicker {
            request_id: "late".into(),
            request_json: "{}".into(),
        };
        show(dispatcher, command)
            .await
            .expect_err("nobody showed it");
        let seen = recorder.0.lock().expect("not poisoned").clone();
        let actions: Vec<_> = seen
            .iter()
            .map(|delivery| match delivery {
                Delivery::Route(route) => (route.action.as_str(), route.key.as_str()),
                Delivery::Quit => ("quit", ""),
            })
            .collect();
        assert_eq!(actions, [("show", "late"), ("close", "late")]);
    }

    /// A sink that takes deliveries and never says what became of them.
    #[derive(Clone, Default)]
    struct Silent(std::sync::Arc<std::sync::Mutex<Vec<Delivery>>>);

    impl crate::dispatch::Sink for Silent {
        /// Records `delivery`.
        fn deliver(&self, delivery: Delivery) -> Result<(), crate::dispatch::SinkClosed> {
            self.0.lock().expect("not poisoned").push(delivery);
            Ok(())
        }
    }

    #[test]
    fn fixture_keys_never_reach_a_resident_window() {
        // SET-06: a fixture would take Settings offline until a restart.
        assert_eq!(
            live_argument(r#"{"fixture":{},"page":"rules","scheme":"dark","trace":{}}"#),
            r#"{"page":"rules"}"#
        );
        for argument in ["", "general", r#"{"domain": "example.org"}"#] {
            assert_eq!(live_argument(argument), argument);
        }
    }
}
