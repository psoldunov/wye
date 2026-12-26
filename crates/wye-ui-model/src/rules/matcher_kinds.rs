//! The kinds of URL matcher (RUL-14) as the rule editor offers them and the
//! rules help explains them (19-help-texts.md, "URL matchers").

use serde::Serialize;

/// One kind of URL matcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MatcherKind {
    /// The kind as stored.
    pub value: &'static str,
    /// Its name in the GTK host; `MatcherKinds.qml` has the translatable one.
    #[serde(skip)]
    pub label: &'static str,
    /// An example pattern.
    pub example: &'static str,
    /// Links `example` matches.
    pub matches: &'static str,
    /// A link it does not match.
    pub misses: &'static str,
}

/// The kinds in the order they are listed.
pub const MATCHER_KINDS: [MatcherKind; 5] = [
    MatcherKind {
        value: "domain",
        label: "Domain",
        example: "github.com",
        matches: "github.com/x, gist.github.com/y",
        misses: "notgithub.com",
    },
    MatcherKind {
        value: "prefix",
        label: "Starts with",
        example: "docs.google.com/spreadsheets",
        matches: "docs.google.com/spreadsheets/d/1",
        misses: "docs.google.com/document/d/1",
    },
    MatcherKind {
        value: "contains",
        label: "Contains",
        example: "/pull/",
        matches: "github.com/a/b/pull/7",
        misses: "github.com/a/b/issues/7",
    },
    MatcherKind {
        value: "wildcard",
        label: "Wildcard",
        example: "*.atlassian.net/browse/*",
        matches: "team.atlassian.net/browse/ABC-1",
        misses: "atlassian.net/wiki",
    },
    MatcherKind {
        value: "regex",
        label: "Regular expression",
        example: "^meet\\.google\\.com/[a-z]{3}-",
        matches: "meet.google.com/abc-defg-hij",
        misses: "meet.google.com/landing",
    },
];

#[cfg(test)]
mod tests {
    use serde_json::json;
    use url::Url;
    use wye_core::matcher::UrlMatcher;
    use wye_core::normalize::MatchUrl;

    use super::*;

    /// Whether the example pattern of `kind` matches the web link `link`,
    /// written without its scheme.
    fn example_matches(kind: &MatcherKind, link: &str) -> bool {
        let matcher: UrlMatcher =
            serde_json::from_value(json!({"kind": kind.value, "pattern": kind.example}))
                .expect("a stored kind");
        let link = Url::parse(&format!("https://{link}")).expect("a link");
        matcher
            .compile()
            .expect("a valid example")
            .matches(&MatchUrl::new(&link))
    }

    #[test]
    fn rul_14_the_kinds_are_the_stored_names_in_order() {
        assert_eq!(
            MATCHER_KINDS.map(|kind| kind.value),
            ["domain", "prefix", "contains", "wildcard", "regex"]
        );
    }

    #[test]
    fn rul_14_rul_19_each_example_matches_what_the_help_says() {
        for kind in &MATCHER_KINDS {
            for link in kind.matches.split(", ") {
                assert!(example_matches(kind, link), "{link}");
            }
            assert!(!example_matches(kind, kind.misses), "{}", kind.misses);
        }
    }
}
