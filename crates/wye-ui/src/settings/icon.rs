//! Icons as `Kirigami.Icon` takes them (TGT-03, SHOWN-03): a theme name as it
//! is, a file as a URL.

use wye_ui_model::icons::Icons;

pub const ICONS: Icons = Icons {
    picker: "view-list-text",
    file: file_url,
};

/// The `file://` URL of the absolute `path`, escaped, so that `#` or `%` in a
/// folder name is not read as a fragment or an escape.
fn file_url(path: &str) -> String {
    url::Url::from_file_path(path).map_or_else(|()| String::new(), String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_escaped_in_its_url() {
        assert_eq!(
            ICONS.source(Some("/home/a/C#/100%/i.png")),
            "file:///home/a/C%23/100%25/i.png"
        );
    }
}
