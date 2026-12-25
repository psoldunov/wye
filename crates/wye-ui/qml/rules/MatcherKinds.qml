// MatcherKinds: the kinds of URL matcher in the order the editor and the help list them, each with an example pattern, what
// it matches and what it does not (19-help-texts.md, "URL matchers").
import QtQml

QtObject {
    readonly property var list: [
        {
            "value": "domain",
            "label": qsTr("Domain"),
            "example": "github.com",
            "matches": "github.com/x, gist.github.com/y",
            "misses": "notgithub.com"
        },
        {
            "value": "prefix",
            "label": qsTr("Starts with"),
            "example": "docs.google.com/spreadsheets",
            "matches": "docs.google.com/spreadsheets/d/1",
            "misses": "docs.google.com/document/d/1"
        },
        {
            "value": "contains",
            "label": qsTr("Contains"),
            "example": "/pull/",
            "matches": "github.com/a/b/pull/7",
            "misses": "github.com/a/b/issues/7"
        },
        {
            "value": "wildcard",
            "label": qsTr("Wildcard"),
            "example": "*.atlassian.net/browse/*",
            "matches": "team.atlassian.net/browse/ABC-1",
            "misses": "atlassian.net/wiki"
        },
        {
            "value": "regex",
            "label": qsTr("Regular expression"),
            "example": "^meet\\.google\\.com/[a-z]{3}-",
            "matches": "meet.google.com/abc-defg-hij",
            "misses": "meet.google.com/landing"
        }
    ]
}
