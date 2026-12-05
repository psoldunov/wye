//! Reading the `a{sv}` dictionaries callers send: the context of `OpenLink`,
//! `TestLink` and `RunScript`, and the options of `PickerChose`
//! ([`wye_api::context`]). Every method reads a key the same way; a variant
//! inside a variant, as some bindings send them, reads as the inner value.

use std::str::FromStr;

use wye_api::context as keys;
use wye_api::{Error, UnknownValue};
use wye_core::{DesktopId, EntryPoint, Force, Modifier, Modifiers, SourceApp};
use zbus::zvariant::Value;

use super::Dict;

/// The string under `key`.
///
/// # Errors
///
/// `InvalidArgs` when the value is not a string.
pub(crate) fn text<'a>(dict: &'a Dict, key: &str) -> Result<Option<&'a str>, Error> {
    dict.get(key)
        .map(|value| match unwrap(value) {
            Value::Str(text) => Ok(text.as_str()),
            _ => Err(wrong_type(key, "s")),
        })
        .transpose()
}

/// The boolean under `key`.
///
/// # Errors
///
/// `InvalidArgs` when the value is not a boolean.
pub(crate) fn flag(dict: &Dict, key: &str) -> Result<Option<bool>, Error> {
    dict.get(key)
        .map(|value| match unwrap(value) {
            Value::Bool(flag) => Ok(*flag),
            _ => Err(wrong_type(key, "b")),
        })
        .transpose()
}

/// The unsigned number under `key`.
///
/// # Errors
///
/// `InvalidArgs` when the value is not a `u`.
pub(crate) fn number(dict: &Dict, key: &str) -> Result<Option<u32>, Error> {
    dict.get(key)
        .map(|value| match unwrap(value) {
            Value::U32(number) => Ok(*number),
            _ => Err(wrong_type(key, "u")),
        })
        .transpose()
}

/// `entry`: how the link reached Wye; the handler when absent.
///
/// # Errors
///
/// `InvalidArgs` for a wrong type or an unknown spelling.
pub(crate) fn entry(dict: &Dict) -> Result<EntryPoint, Error> {
    let entry = match text(dict, keys::ENTRY)? {
        Some(value) => parse::<keys::Entry>(keys::ENTRY, value)?,
        None => keys::Entry::default(),
    };
    Ok(match entry {
        keys::Entry::Handler => EntryPoint::Handler,
        keys::Entry::Clipboard => EntryPoint::Clipboard,
        keys::Entry::Extension => EntryPoint::Extension,
        keys::Entry::Cli => EntryPoint::Cli,
    })
}

/// `force`: the caller's override of the decision; none when absent.
///
/// # Errors
///
/// `InvalidArgs` for a wrong type or an unknown spelling.
pub(crate) fn force(dict: &Dict) -> Result<Force, Error> {
    let force = match text(dict, keys::FORCE)? {
        Some(value) => parse::<keys::Force>(keys::FORCE, value)?,
        None => keys::Force::default(),
    };
    Ok(match force {
        keys::Force::None => Force::None,
        keys::Force::Picker => Force::Picker,
        keys::Force::Alternative => Force::Alternative,
    })
}

/// `held` as far as `held-known` says it is known: `None` when it is not,
/// whatever `held` holds.
///
/// # Errors
///
/// `InvalidArgs` for a wrong type or an unknown modifier name.
pub(crate) fn held(dict: &Dict) -> Result<Option<Modifiers>, Error> {
    if !flag(dict, keys::HELD_KNOWN)?.unwrap_or(false) {
        return Ok(None);
    }
    let Some(value) = dict.get(keys::HELD) else {
        return Ok(Some(Modifiers::NONE));
    };
    let Value::Array(names) = unwrap(value) else {
        return Err(wrong_type(keys::HELD, "as"));
    };
    let held: Vec<Modifier> = names
        .iter()
        .map(|name| match unwrap(name) {
            Value::Str(name) => parse::<keys::Modifier>(keys::HELD, name.as_str()).map(modifier),
            _ => Err(wrong_type(keys::HELD, "as")),
        })
        .collect::<Result<_, _>>()?;
    Ok(Some(Modifiers::from_slice(&held)))
}

/// The source app `source-desktop-id` and `source-executable` name, or
/// `None` when the caller gave neither.
///
/// # Errors
///
/// `InvalidArgs` for a wrong type or a value that is not a desktop ID.
pub(crate) fn source(dict: &Dict) -> Result<Option<SourceApp>, Error> {
    let desktop_id = text(dict, keys::SOURCE_DESKTOP_ID)?
        .map(|id| {
            DesktopId::new(id).map_err(|error| {
                Error::invalid_args(format!("{}: {error}", keys::SOURCE_DESKTOP_ID))
            })
        })
        .transpose()?;
    let executable = text(dict, keys::SOURCE_EXECUTABLE)?.map(str::to_owned);
    Ok(
        (desktop_id.is_some() || executable.is_some()).then_some(SourceApp {
            desktop_id,
            executable,
        }),
    )
}

/// The core's modifier for a wire one.
pub(crate) const fn modifier(modifier: keys::Modifier) -> Modifier {
    match modifier {
        keys::Modifier::Shift => Modifier::Shift,
        keys::Modifier::Ctrl => Modifier::Ctrl,
        keys::Modifier::Alt => Modifier::Alt,
        keys::Modifier::Super => Modifier::Super,
    }
}

/// `value`, looking through variant wrappers.
fn unwrap<'a>(value: &'a Value<'a>) -> &'a Value<'a> {
    match value {
        Value::Value(inner) => unwrap(inner),
        other => other,
    }
}

/// The wire enum `value` spells, for the key `key`.
///
/// # Errors
///
/// `InvalidArgs` for an unknown spelling.
fn parse<T: FromStr<Err = UnknownValue>>(key: &str, value: &str) -> Result<T, Error> {
    value
        .parse()
        .map_err(|error| Error::invalid_args(format!("{key}: {error}")))
}

/// The error for a value under `key` that is not of D-Bus type `signature`.
fn wrong_type(key: &str, signature: &str) -> Error {
    Error::invalid_args(format!("{key} must be of type {signature}"))
}
