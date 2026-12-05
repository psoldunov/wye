//! A chosen tray row, sent to the service with the modifiers of the input
//! that chose it (TRAY-20), as the GNOME Shell extension sends them
//! (`docs/dbus-api.md`, `ActivateTrayItemHeld`).

use wye_api::Error;
use wye_api::proxy::Wye1Proxy;
use wye_core::{Modifier, Modifiers};

/// What a service older than this host answers for a method it lacks.
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";

/// Carry out row `id`, chosen with `held`, through `proxy`.
///
/// The list goes even when it is empty: the service then takes the host's
/// word instead of asking the keyboard, by which time a key may be up. A
/// service without `ActivateTrayItemHeld` gets `ActivateTrayItem`.
///
/// # Errors
///
/// The call's.
pub async fn activate(proxy: Wye1Proxy<'static>, id: String, held: Modifiers) -> Result<(), Error> {
    let names: Vec<&str> = held.iter().map(Modifier::name).collect();
    match proxy.activate_tray_item_held(&id, &names).await {
        Err(error) if is_unknown_method(&error) => proxy.activate_tray_item(&id).await,
        answered => answered,
    }
}

/// Whether `error` says the service has no such method.
fn is_unknown_method(error: &Error) -> bool {
    match error {
        Error::Bus(zbus::Error::MethodError(name, _, _)) => name.as_str() == UNKNOWN_METHOD,
        Error::Bus(zbus::Error::FDO(error)) => {
            matches!(**error, zbus::fdo::Error::UnknownMethod(_))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use wye_api::names::{BUS_NAME, OBJECT_PATH};
    use zbus::proxy::CacheProperties;

    use super::*;
    use crate::test_bus::PrivateBus;

    /// The calls a fake service got: the row and, when sent, the modifiers.
    type Calls = Arc<Mutex<Vec<(String, Option<Vec<String>>)>>>;

    /// A service with `ActivateTrayItemHeld`.
    struct Current(Calls);

    #[zbus::interface(name = "dev.soldunov.wye1")]
    impl Current {
        /// Records `id` chosen with `held`.
        fn activate_tray_item_held(&self, id: String, held: Vec<String>) {
            self.0.lock().expect("not poisoned").push((id, Some(held)));
        }
    }

    /// A service from before `ActivateTrayItemHeld`.
    struct Older(Calls);

    #[zbus::interface(name = "dev.soldunov.wye1")]
    impl Older {
        /// Records `id`.
        fn activate_tray_item(&self, id: String) {
            self.0.lock().expect("not poisoned").push((id, None));
        }
    }

    /// Chooses the Picker row with `held` against `service` on `bus`.
    async fn choose(
        bus: &PrivateBus,
        service: impl zbus::object_server::Interface,
        held: Modifiers,
    ) {
        let _server = bus
            .builder()
            .serve_at(OBJECT_PATH, service)
            .and_then(|builder| builder.name(BUS_NAME))
            .expect("addressed")
            .build()
            .await
            .expect("serving");
        let client = bus.builder().build().await.expect("client");
        let proxy = Wye1Proxy::builder(&client)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .expect("proxy");
        activate(proxy, "primary:picker".to_owned(), held)
            .await
            .expect("activated");
    }

    #[tokio::test]
    async fn tray_20_a_choice_carries_the_modifiers_held_or_none() {
        for (held, names) in [
            (Modifiers::NONE, Vec::new()),
            (
                Modifiers::from_slice(&[Modifier::Ctrl, Modifier::Shift]),
                vec!["Shift".to_owned(), "Ctrl".to_owned()],
            ),
        ] {
            let Some(bus) = PrivateBus::start() else {
                return;
            };
            let calls = Calls::default();
            choose(&bus, Current(Arc::clone(&calls)), held).await;
            assert_eq!(
                *calls.lock().expect("not poisoned"),
                [("primary:picker".to_owned(), Some(names))]
            );
        }
    }

    #[tokio::test]
    async fn tray_20_an_older_service_still_runs_the_choice() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let calls = Calls::default();
        choose(&bus, Older(Arc::clone(&calls)), Modifiers::NONE).await;
        assert_eq!(
            *calls.lock().expect("not poisoned"),
            [("primary:picker".to_owned(), None)]
        );
    }
}
