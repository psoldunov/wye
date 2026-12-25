//! Icons as the host's toolkit takes them (TGT-03, SHOWN-03).

/// How one host names icons.
#[derive(Debug, Clone, Copy)]
pub struct Icons {
    /// The Picker's glyph (TGT-03, SET-02): the bulleted list.
    pub picker: &'static str,
    /// What the toolkit takes for the file at an absolute path.
    pub file: fn(&str) -> String,
}

impl Icons {
    /// What to draw for `icon`, a theme name or an absolute path as the
    /// service reports it; empty when there is none.
    #[must_use]
    pub fn source(self, icon: Option<&str>) -> String {
        match icon {
            Some(path) if path.starts_with('/') => (self.file)(path),
            name => name.unwrap_or_default().to_owned(),
        }
    }
}

/// Icons that say which of the two conversions a test went through.
#[cfg(test)]
pub(crate) const TEST_ICONS: Icons = Icons {
    picker: "picker-glyph",
    file: |path| format!("file:{path}"),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_absolute_path_is_converted() {
        assert_eq!(TEST_ICONS.source(Some("firefox")), "firefox");
        assert_eq!(TEST_ICONS.source(Some("/tmp/a.png")), "file:/tmp/a.png");
        assert_eq!(TEST_ICONS.source(None), "");
    }
}
