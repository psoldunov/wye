// MatcherKinds: the kinds of URL matcher in the order the editor and the help list them, each with its name, an example
// pattern, what it matches and what it does not (19-help-texts.md, "URL matchers"). All but the name come from
// crates/wye-ui-model/src/rules/matcher_kinds.rs.
import QtQml
import dev.soldunov.wye.ui

QtObject {
    id: root

    readonly property var labels: ({
            "domain": qsTr("Domain"),
            "prefix": qsTr("Starts with"),
            "contains": qsTr("Contains"),
            "wildcard": qsTr("Wildcard"),
            "regex": qsTr("Regular expression")
        })
    readonly property var list: JSON.parse(RulesBackend.matcherKinds()).map(kind => Object.assign({
            "label": root.labels[kind.value]
        }, kind))
}
