//! Reading `PickerChose`: the target and the `a{sv}` options (PIPE-13,
//! PICK-20, PICK-21, PICK-32, PICK-33, LAUNCH-03).

use wye_api::Error;
use wye_api::context::{
    OPTION_ACTIVATION_TOKEN, OPTION_BACKGROUND, OPTION_NEW_WINDOW, OPTION_PRIVATE,
};
use wye_core::{Chosen, OpenOptions, Target};

use crate::api::{Dict, context};

/// What the picker chose, validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    /// The target as the picker sent it, before `private` applies: one of
    /// the request's targets.
    pub target: Target,
    pub chosen: Chosen,
    /// The token from the picker's own input event, for the launched app
    /// (PICK-29, LAUNCH-03).
    pub token: Option<String>,
}

/// Parse `target` (configuration JSON) and `options`.
///
/// # Errors
///
/// `InvalidArgs` for a target that is not JSON of a concrete target, or an
/// option of the wrong type.
pub(crate) fn parse(target: &str, options: &Dict) -> Result<Choice, Error> {
    let target: Target = serde_json::from_str(target)
        .map_err(|error| Error::invalid_args(format!("target: {error}")))?;
    if !target.is_concrete() {
        return Err(Error::invalid_args(format!(
            "target: {target} is not something to open"
        )));
    }
    let private = switch(options, OPTION_PRIVATE)?;
    let chosen = Chosen {
        target: private_variant(target.clone(), private),
        options: OpenOptions {
            background: switch(options, OPTION_BACKGROUND)?,
            new_window: switch(options, OPTION_NEW_WINDOW)?,
        },
    };
    let token = context::text(options, OPTION_ACTIVATION_TOKEN)?
        .filter(|token| !token.is_empty())
        .map(str::to_owned);
    Ok(Choice {
        target,
        chosen,
        token,
    })
}

/// The `PickerChose` option `key`; off when absent.
///
/// # Errors
///
/// `InvalidArgs` when the value is not a boolean.
fn switch(options: &Dict, key: &str) -> Result<bool, Error> {
    Ok(context::flag(options, key)?.unwrap_or(false))
}

/// KEY-13: a private window is the browser's private target. Targets
/// without one open as they are (the UI dims them, PICK-14).
fn private_variant(target: Target, private: bool) -> Target {
    match target {
        Target::App(app) if private => Target::Private(app),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::{OwnedValue, Value};

    use super::*;

    /// An `a{sv}` holding `entries`.
    fn dict(entries: &[(&str, Value<'_>)]) -> Dict {
        entries
            .iter()
            .map(|(key, value)| {
                (
                    (*key).to_owned(),
                    OwnedValue::try_from(value.try_clone().expect("clone")).expect("owned"),
                )
            })
            .collect()
    }

    const FIREFOX: &str = r#"{"app":"firefox.desktop"}"#;

    #[test]
    fn a_plain_choice_opens_the_target_as_it_is() {
        let choice = parse(FIREFOX, &Dict::new()).expect("valid");
        assert_eq!(choice.chosen.target.to_string(), "firefox.desktop");
        assert_eq!(choice.chosen.options, OpenOptions::default());
        assert_eq!(choice.token, None);
    }

    #[test]
    fn held_modifier_options_apply_to_the_choice() {
        // PICK-33: private becomes the private target; background and new
        // window become open options; the token travels (PICK-29).
        let options = dict(&[
            (OPTION_PRIVATE, Value::from(true)),
            (OPTION_BACKGROUND, Value::from(true)),
            (OPTION_ACTIVATION_TOKEN, Value::from("token-7")),
        ]);
        let choice = parse(FIREFOX, &options).expect("valid");
        assert!(matches!(choice.chosen.target, Target::Private(_)));
        assert!(choice.chosen.options.background);
        assert!(!choice.chosen.options.new_window);
        assert_eq!(choice.token.as_deref(), Some("token-7"));
    }

    #[test]
    fn a_double_wrapped_option_reads_as_for_open_link() {
        let options = dict(&[(OPTION_PRIVATE, Value::new(Value::from(true)))]);
        let choice = parse(FIREFOX, &options).expect("valid");
        assert!(matches!(choice.chosen.target, Target::Private(_)));
    }

    #[test]
    fn a_profile_ignores_the_private_option() {
        let profile = r#"{"profile":{"app":"google-chrome.desktop","id":"Profile 1"}}"#;
        let options = dict(&[(OPTION_PRIVATE, Value::from(true))]);
        let choice = parse(profile, &options).expect("valid");
        assert!(matches!(choice.chosen.target, Target::Profile { .. }));
    }

    #[test]
    fn the_picker_itself_and_bad_input_are_rejected() {
        for target in [r#"{"picker":true}"#, "not json", r#"{"app":""}"#] {
            let error = parse(target, &Dict::new()).expect_err(target);
            assert!(
                matches!(error, Error::InvalidArgs(_)),
                "{target}: {error:?}"
            );
        }
        let options = dict(&[(OPTION_PRIVATE, Value::from("yes"))]);
        assert!(matches!(
            parse(FIREFOX, &options),
            Err(Error::InvalidArgs(_))
        ));
    }
}
