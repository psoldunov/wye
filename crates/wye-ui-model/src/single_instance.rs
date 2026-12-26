//! One UI host per bus name (SET-04): the first start owns the name, and a
//! later one hands its window to the owner. Each host serves its interfaces
//! on the connection before it claims its name.

use wye_api::Error;
use wye_api::actions::Window;
use wye_api::proxy::Windows1Proxy;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::names::WellKnownName;

/// How the start went.
#[derive(Debug)]
pub enum Claim {
    /// This process owns the host's name and serves the interfaces.
    Owner(zbus::Connection),
    /// Another process owns it and got this start's window, if any.
    Forwarded,
}

/// Where a host is on the session bus.
#[derive(Debug, Clone, Copy)]
pub struct Address {
    /// The well-known name it owns.
    pub name: &'static str,
    /// The object its interfaces are at.
    pub path: &'static str,
}

impl Address {
    /// Take this name for `connection`. When another process owns it, hand it
    /// `forward`, a window and its argument.
    ///
    /// # Errors
    ///
    /// When the bus does not answer or the owner does not show the window.
    pub async fn claim(
        self,
        connection: zbus::Connection,
        forward: Option<(Window, &str)>,
    ) -> Result<Claim, Error> {
        let name = WellKnownName::from_static_str_unchecked(self.name);
        let reply = DBusProxy::new(&connection)
            .await?
            .request_name(name, RequestNameFlags::DoNotQueue.into())
            .await?;
        match reply {
            RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {
                Ok(Claim::Owner(connection))
            }
            RequestNameReply::Exists | RequestNameReply::InQueue => {
                if let Some((window, argument)) = forward {
                    self.show_window(&connection, window, argument).await?;
                }
                Ok(Claim::Forwarded)
            }
        }
    }

    /// `Windows1.ShowWindow(window, argument)` on the host at this address,
    /// called over `connection`. D-Bus starts one when none runs.
    ///
    /// # Errors
    ///
    /// When the call fails.
    pub async fn show_window(
        self,
        connection: &zbus::Connection,
        window: Window,
        argument: &str,
    ) -> Result<(), Error> {
        self.windows(connection)
            .await?
            .show_window(window.as_str(), argument)
            .await
    }

    /// `Windows1` of the host at this address, for calls over `connection`.
    ///
    /// # Errors
    ///
    /// When the proxy cannot be built.
    pub async fn windows(
        self,
        connection: &zbus::Connection,
    ) -> zbus::Result<Windows1Proxy<'static>> {
        Windows1Proxy::builder(connection)
            .destination(self.name)?
            .path(self.path)?
            .build()
            .await
    }
}
