//! What a resident UI host takes of a `ShowWindow` or `ShowPicker` argument
//! (SET-04, SET-06).

/// Argument keys only the self-test fixtures of either host use
/// (`fixtures/*.json`). On the live path they would switch a resident window
/// to fixture data, whose edits never reach the service (SET-06), or force
/// sheets, questions and colour schemes, so they are dropped there.
const SELF_TEST_KEYS: [&str; 18] = [
    "confirm",
    "confirmClose",
    "desktop",
    "edit",
    "fixture",
    "menu",
    "now",
    "query",
    "reference",
    "reopen",
    "scheme",
    "selfTest",
    "sheet",
    "shell",
    "step",
    "switchDuringSave",
    "trace",
    "type",
];

/// A window or picker argument as the live path accepts it: `argument` without
/// the keys only fixtures use. An argument that opens like an object but does
/// not parse as one here is dropped whole: the windows parse it again in
/// JavaScript, which accepts more and would find those keys. Anything else is
/// returned unchanged.
#[must_use]
pub fn live_argument(argument: &str) -> String {
    let trimmed = argument.trim_start();
    if !trimmed.starts_with('{') {
        return argument.to_owned();
    }
    let Ok(object) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(trimmed)
    else {
        return String::new();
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let surrogate = r#"{"fixture":{},"x":"\ud800"}"#;
        assert_eq!(live_argument(surrogate), "", "JavaScript would parse it");
    }
}
