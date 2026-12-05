//! The link `TestLink` traces, from its `a{sv}` context (IN-08). The keys
//! are `OpenLink`'s (`docs/dbus-api.md`) and read the same way; nothing is
//! probed or detected, since the tester describes the situation it wants to
//! see: held keys that are not `held-known` are none, and `source-pid` is
//! not followed.

use wye_api::Error;
use wye_api::context as keys;
use wye_core::{LinkRequest, Modifiers};

use crate::api::link::Incoming;
use crate::api::{Dict, context};

/// `skip-network` (`b`): trace without contacting short-link services.
///
/// # Errors
///
/// `InvalidArgs` when the value is not a boolean.
pub(crate) fn skip_network(dict: &Dict) -> Result<bool, Error> {
    Ok(context::flag(dict, keys::SKIP_NETWORK)?.unwrap_or(false))
}

/// The request `TestLink` routes for `url`.
///
/// # Errors
///
/// `InvalidArgs` for a value of the wrong type or an unknown spelling, as
/// for `OpenLink`.
pub(crate) fn from_context(url: &str, dict: &Dict) -> Result<LinkRequest, Error> {
    let incoming = Incoming::from_context(dict)?;
    Ok(LinkRequest {
        source: incoming.source.unwrap_or_default(),
        held: incoming.held.unwrap_or(Modifiers::NONE),
        force: incoming.force,
        ..LinkRequest::new(url, incoming.entry)
    })
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::{OwnedValue, Value};

    use super::*;

    /// IN-08: `held` counts only when `held-known`, as for `OpenLink`.
    #[test]
    fn in_08_held_keys_count_only_when_known() {
        let held = Value::from(vec!["Shift"]);
        let dict = Dict::from([(
            keys::HELD.to_owned(),
            OwnedValue::try_from(held).expect("owned"),
        )]);
        let request = from_context("https://example.com/", &dict).expect("valid");
        assert_eq!(request.held, Modifiers::NONE);
    }
}
