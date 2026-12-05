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
