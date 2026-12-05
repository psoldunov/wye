//! How `--snapshots` names a case's files, the same on both frontends:
//! wye-gtk compiles this file too, so the two galleries read alike.

use serde_json::Value;

/// Longest slug in a file name.
pub const MAX_SLUG: usize = 48;

/// Fields of a JSON argument that name what the case shows, in file-name
/// order.
const NAMING_FIELDS: [&str; 4] = ["page", "sheet", "scope", "scheme"];

/// The words of a case's `argument` that name what it shows: a plain string,
/// or the naming fields of a JSON object.
pub fn argument_words(argument: &str) -> Vec<String> {
    match serde_json::from_str::<Value>(argument) {
        Ok(Value::Object(object)) => NAMING_FIELDS
            .iter()
            .filter_map(|field| object.get(*field).and_then(Value::as_str))
            .map(str::to_owned)
            .collect(),
        Ok(Value::String(text)) => vec![text],
        Ok(_) => Vec::new(),
        Err(_) => vec![argument.to_owned()],
    }
}

/// `text` as lowercase ASCII letters and digits, runs of anything else as
/// one `-`, at most [`MAX_SLUG`] characters.
pub fn sanitize(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let short: String = words.join("-").chars().take(MAX_SLUG).collect();
    short.trim_end_matches('-').to_owned()
}

/// What a case of the surface `surface` shows, as a file-name part: `action`
/// unless it is `show`, `key` unless it is the surface's own name, then the
/// words of `argument` ([`argument_words`]); the action alone when that
/// leaves nothing.
pub fn slug(surface: &str, action: &str, key: &str, argument: &str) -> String {
    let words: Vec<String> = Some(action)
        .filter(|action| *action != "show")
        .into_iter()
        .chain(Some(key).filter(|key| *key != surface))
        .map(str::to_owned)
        .chain(argument_words(argument))
        .collect();
    let slug = sanitize(&words.join("-"));
    if slug.is_empty() {
        sanitize(action)
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_actions_and_keys_name_the_file() {
        assert_eq!(slug("picker", "close", "4", ""), "close-4");
        assert_eq!(slug("tray-menu", "toggle", "", "{}"), "toggle");
        assert_eq!(
            slug("script-editor", "show", "script-editor", "rule:unsaved"),
            "rule-unsaved"
        );
        assert_eq!(slug("settings", "show", "settings", ""), "show");
    }

    #[test]
    fn slugs_are_short_and_plain() {
        let long = "A".repeat(100);
        let slug = sanitize(&format!("--Ünïcode {long}"));
        assert!(slug.len() <= MAX_SLUG);
        assert!(slug.starts_with("n-code-aaa"));
        assert!(!slug.ends_with('-'));
        assert!(!sanitize(&format!("{} b", "a".repeat(MAX_SLUG - 1))).ends_with('-'));
        assert_eq!(sanitize("München"), "m-nchen");
        assert_eq!(sanitize("  -- "), "");
    }
}
