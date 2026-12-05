//! The GTK host on the session bus: `dev.soldunov.wye.PickerHost1` and
//! `dev.soldunov.wye.Windows1` at `/dev/soldunov/wye/Gtk`, and single
//! instance by owning `dev.soldunov.wye.Gtk` (SET-04, `docs/dbus-api.md` "UI
//! host"). The service routes `ShowWindow` here for the GNOME frontend, and
//! the picker and the tray-menu popup when the Shell extension does not
//! serve them (ADV-12, `crates/wye-service/src/api/picker/host.rs`).
//!
//! The interface only validates and forwards: each call becomes a
//! [`UiCommand`] in the [`Outbox`], which the GTK main thread hands to the
//! surface (see `crate::route`). A call that shows something answers once
//! the GTK thread says whether it did (`crate::delivery`). Mirrors
//! crates/wye-ui/src/host.rs; keep the two in step.

use wye_api::Error;
use wye_api::actions::Window;
use wye_api::names::{GTK_BUS_NAME, GTK_OBJECT_PATH};
use wye_api::proxy::Windows1Proxy;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};

use crate::delivery::{Outbox, SHOW_DEADLINE, Shown};
use crate::live_argument::live_argument;
use crate::picker::view::PickerView;
use crate::route::UiCommand;
use crate::tray_menu::model::MenuView;

/// `dev.soldunov.wye.PickerHost1`.
pub struct PickerHost {
    outbox: Outbox,
}

/// `dev.soldunov.wye.Windows1`.
pub struct Windows {
    outbox: Outbox,
}

/// `done` as the D-Bus caller reads it.
///
/// # Errors
///
/// `Failed` with the reason it was refused.
fn answer(done: Shown) -> Result<(), Error> {
    done.map_err(|error| Error::failed(error.to_string()))
}

/// Queue `command` and answer once the GTK thread took its surface, so a
/// surface that cannot be shown fails the call (PICK-23).
///
/// # Errors
///
/// When it cannot be queued or shown, or not within [`SHOW_DEADLINE`].
async fn show(outbox: &Outbox, command: UiCommand) -> Result<(), Error> {
    answer(outbox.show(command, SHOW_DEADLINE).await)
}

/// A request ID the picker can answer with: `id`, never empty.
///
/// # Errors
///
/// `InvalidArgs` for an empty one.
fn request_id(id: &str) -> Result<String, Error> {
    (!id.is_empty())
        .then(|| id.to_owned())
        .ok_or_else(|| Error::invalid_args("request_id is empty"))
}

#[zbus::interface(name = "dev.soldunov.wye.PickerHost1")]
impl PickerHost {
    /// Show the picker, or replace the request it shows (PICK-27).
    ///
    /// The request is read here as the picker reads it: one it cannot show
    /// is refused at once, so the service opens the link through its
    /// stand-in (PICK-23) instead of waiting for an answer.
    async fn show_picker(&self, request_id: &str, request: &str) -> Result<(), Error> {
        let request_id = self::request_id(request_id)?;
        PickerView::parse(request).map_err(|error| Error::invalid_args(error.to_string()))?;
        let request_json = live_argument(request);
        show(
            &self.outbox,
            UiCommand::ShowPicker {
                request_id,
                request_json,
            },
        )
        .await
    }

    /// Close the picker showing `request_id` (superseded, or the screen
    /// locked); no answer follows.
    ///
    /// # Errors
    ///
    /// `InvalidArgs` for an empty ID, `Failed` when it cannot be queued.
    fn close_picker(&self, request_id: &str) -> Result<(), Error> {
        let request_id = self::request_id(request_id)?;
        answer(self.outbox.post(UiCommand::ClosePicker { request_id }))
    }

    /// Toggle the tray-menu popup (TRAY-08). The payload `menu` is read here
    /// as the popup reads it, placement included, so success is never
    /// answered for a menu that cannot open.
    async fn show_menu(&self, menu: &str) -> Result<(), Error> {
        MenuView::parse(menu).map_err(|error| Error::invalid_args(error.to_string()))?;
        show(
            &self.outbox,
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
    ///
    /// # Errors
    ///
    /// `InvalidArgs` for an unknown window, `Failed` when it cannot be shown.
    async fn show_window(&self, window: &str, argument: &str) -> Result<(), Error> {
        let window = window
            .parse::<Window>()
            .map_err(|error| Error::invalid_args(error.to_string()))?;
        show(
            &self.outbox,
            UiCommand::ShowWindow {
                window,
                argument: live_argument(argument),
            },
        )
        .await
    }

    /// Quit the GTK host.
    ///
    /// # Errors
    ///
    /// `Failed` when it cannot be queued.
    fn quit(&self) -> Result<(), Error> {
        answer(self.outbox.post(UiCommand::Quit))
    }
}

/// How the start went.
#[derive(Debug)]
pub enum Claim {
    /// This process owns [`GTK_BUS_NAME`] and serves the interfaces.
    Owner(zbus::Connection),
    /// Another `wye-gtk` owns it and got this start's window, if any.
    Forwarded,
}

/// Serve the interfaces on `builder`'s bus, then take [`GTK_BUS_NAME`].
/// When another process owns it, hand it `forward` with
/// `Windows1.ShowWindow`.
///
/// The objects are served first, so the call that bus-activated this
/// process is received; until the application runs, `outbox`'s channel
/// keeps it.
///
/// # Errors
///
/// When the bus is unreachable, the object cannot be served, or the
/// forwarded call fails.
pub async fn claim(
    builder: zbus::connection::Builder<'_>,
    outbox: &Outbox,
    forward: Option<(Window, &str)>,
) -> anyhow::Result<Claim> {
    let connection = builder
        .serve_at(
            GTK_OBJECT_PATH,
            PickerHost {
                outbox: outbox.clone(),
            },
        )?
        .serve_at(
            GTK_OBJECT_PATH,
            Windows {
                outbox: outbox.clone(),
            },
        )?
        .build()
        .await?;
    let reply = DBusProxy::new(&connection)
        .await?
        .request_name(
            GTK_BUS_NAME.try_into()?,
            RequestNameFlags::DoNotQueue.into(),
        )
        .await?;
    match reply {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {
            Ok(Claim::Owner(connection))
        }
        RequestNameReply::Exists | RequestNameReply::InQueue => {
            if let Some((window, argument)) = forward {
                hand_over(&connection, window, argument).await?;
            }
            Ok(Claim::Forwarded)
        }
    }
}

/// Hand `window` and its `argument` to the `wye-gtk` behind [`GTK_BUS_NAME`]
/// on `builder`'s bus (D-Bus starts one when none runs), without taking the
/// name: for a start that cannot draw.
///
/// # Errors
///
/// When the bus is unreachable or no host shows the window.
pub async fn forward(
    builder: zbus::connection::Builder<'_>,
    window: Window,
    argument: &str,
) -> anyhow::Result<()> {
    hand_over(&builder.build().await?, window, argument).await
}

/// `Windows1.ShowWindow(window, argument)` on the running GTK host.
///
/// # Errors
///
/// When the call fails.
async fn hand_over(
    connection: &zbus::Connection,
    window: Window,
    argument: &str,
) -> anyhow::Result<()> {
    windows_proxy(connection)
        .await?
        .show_window(window.as_str(), argument)
        .await?;
    Ok(())
}

/// `Windows1` of the running GTK host on `connection` (the proxy's defaults
/// name `wye-ui`).
///
/// # Errors
///
/// When the proxy cannot be built.
async fn windows_proxy(connection: &zbus::Connection) -> zbus::Result<Windows1Proxy<'static>> {
    Windows1Proxy::builder(connection)
        .destination(GTK_BUS_NAME)?
        .path(GTK_OBJECT_PATH)?
        .build()
        .await
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::delivery::{self, Inbox};
    use crate::route::{Action, Delivery};
    use crate::surface::Surface;
    use crate::test_bus::PrivateBus;

    /// Takes `inbox`'s parcels as a running application would, and returns
    /// where it records each delivery.
    fn serve(mut inbox: Inbox) -> Arc<Mutex<Vec<Delivery>>> {
        let seen: Arc<Mutex<Vec<Delivery>>> = Arc::default();
        let record = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Some(parcel) = inbox.recv().await {
                parcel.open(|delivery| {
                    record.lock().expect("not poisoned").push(delivery.clone());
                    Ok(())
                });
            }
        });
        seen
    }

    /// The routes recorded in `seen`, as surface, action, key and argument.
    fn routes(seen: &Mutex<Vec<Delivery>>) -> Vec<(Surface, Action, String, String)> {
        seen.lock()
            .expect("not poisoned")
            .iter()
            .filter_map(|delivery| match delivery {
                Delivery::Route(route) => Some((
                    route.surface,
                    route.action,
                    route.key.clone(),
                    route.argument.clone(),
                )),
                Delivery::Quit => None,
            })
            .collect()
    }

    /// SET-04: one GTK host; starting it again raises the window asked for,
    /// once the first one takes it.
    #[tokio::test]
    async fn set_04_a_second_start_forwards_its_window_to_the_first() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (first, mut inbox) = delivery::channel();
        let owner = claim(bus.builder(), &first, None).await.expect("first");
        assert!(matches!(owner, Claim::Owner(_)));

        let (second, _unused) = delivery::channel();
        let mut seen = Vec::new();
        let (forwarded, ()) = tokio::join!(
            claim(bus.builder(), &second, Some((Window::History, ""))),
            async {
                inbox.recv().await.expect("queued").open(|delivery| {
                    seen.push(delivery.clone());
                    Ok(())
                });
            }
        );
        assert!(matches!(forwarded.expect("second"), Claim::Forwarded));
        let [Delivery::Route(route)] = seen.as_slice() else {
            panic!("expected one route, got {seen:?}");
        };
        assert_eq!(route.key, "history");
    }

    #[tokio::test]
    async fn set_04_windows_calls_are_checked_and_lose_their_fixture_keys() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (outbox, inbox) = delivery::channel();
        let Claim::Owner(_owner) = claim(bus.builder(), &outbox, None).await.expect("claim") else {
            panic!("expected to own the name");
        };
        let seen = serve(inbox);
        let client = bus.builder().build().await.expect("client");
        let windows = windows_proxy(&client).await.expect("proxy");
        let error = windows.show_window("nope", "").await.expect_err("rejected");
        assert!(matches!(error, Error::InvalidArgs(_)), "{error:?}");
        windows
            .show_window("settings", r#"{"fixture":{},"page":"rules"}"#)
            .await
            .expect("a valid request");
        assert_eq!(
            routes(&seen),
            [(
                Surface::Settings,
                Action::Show,
                "settings".to_owned(),
                r#"{"page":"rules"}"#.to_owned()
            )]
        );
        windows.quit().await.expect("quit is accepted");
    }

    /// docs/dbus-api.md, `PickerHost1`: what the picker or the tray-menu
    /// popup cannot show is refused now, so the service opens the link
    /// through its stand-in (PICK-23); what they can show reaches them
    /// (TRAY-08: a menu with a malformed placement cannot be shown).
    #[tokio::test]
    async fn pick_23_tray_08_picker_calls_are_validated_as_the_surfaces_read_them() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (outbox, inbox) = delivery::channel();
        let Claim::Owner(_owner) = claim(bus.builder(), &outbox, None).await.expect("claim") else {
            panic!("expected to own the name");
        };
        let seen = serve(inbox);
        let client = bus.builder().build().await.expect("client");
        let picker = wye_api::proxy::PickerHost1Proxy::builder(&client)
            .destination(GTK_BUS_NAME)
            .and_then(|builder| builder.path(GTK_OBJECT_PATH))
            .expect("address")
            .build()
            .await
            .expect("proxy");
        for (id, request) in [
            ("1", "["),
            ("", "{}"),
            (
                "1",
                r#"{"keys": {"actions": {"private-modifier": ["Return"]}}}"#,
            ),
        ] {
            let error = picker.show_picker(id, request).await.expect_err("rejected");
            assert!(
                matches!(error, Error::InvalidArgs(_)),
                "{id:?} {request}: {error:?}"
            );
        }
        let error = picker.close_picker("").await.expect_err("rejected");
        assert!(matches!(error, Error::InvalidArgs(_)), "{error:?}");
        for menu in [
            "{",
            r#"{"icon": {"kind": "app"}, "visible": true, "items": [],
                "placement": {"output": "DP-1", "x": "left", "y": 0}}"#,
        ] {
            let error = picker.show_menu(menu).await.expect_err("rejected");
            assert!(matches!(error, Error::InvalidArgs(_)), "{menu}: {error:?}");
        }

        picker
            .show_picker("7", "{}")
            .await
            .expect("a valid request");
        picker.close_picker("7").await.expect("a valid close");
        picker
            .show_menu(r#"{"icon": {"kind": "app"}, "visible": true, "items": []}"#)
            .await
            .expect("a valid menu");
        let reached: Vec<_> = routes(&seen)
            .into_iter()
            .map(|(surface, action, key, _)| (surface, action, key))
            .collect();
        assert_eq!(
            reached,
            [
                (Surface::Picker, Action::Show, "7".to_owned()),
                (Surface::Picker, Action::Close, "7".to_owned()),
                (Surface::TrayMenu, Action::Toggle, String::new()),
            ]
        );
    }
}
