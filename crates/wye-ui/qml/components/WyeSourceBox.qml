// WyeSourceBox: the "Source app" popup of the rule tester and the script editor (DLG-TST-01, SCR-04). It keeps its
// choice by desktop ID while the list of apps is read again, and gives it up when that app is gone, so the popup never
// shows another app than the one the test sends.
//
// API
//   appsJson: string      the apps to list after "None" (id ""), as JSON: [{id, name}], or an object with that as `apps`.
//                         Empty while it is still being read, when the list holds "None" alone; once there is an answer
//                         (an empty list or an unreadable text included), an app missing from it is gone
//   chosen: string        the desktop ID the test sends; empty for none
//   picked(string id)     the user chose, or the chosen app left the list (then "")
import QtQuick
import QtQuick.Controls as QQC2

QQC2.ComboBox {
    id: box

    property string chosen
    property string appsJson
    readonly property bool loaded: appsJson !== ""
    signal picked(string id)

    /**
     * Reads the apps out of `json`.
     *
     * @param {string} json The `appsJson` property's text.
     * @returns {Array} The apps, none when the text cannot be read.
     */
    function parseApps(json: string): var {
        try {
            const answer = JSON.parse(json);
            return Array.isArray(answer) ? answer : answer.apps ?? [];
        } catch (error) {
            return [];
        }
    }

    // Show `chosen`. A list not read yet takes nothing away; one that was read, empty or failed too, does.
    function showChosen() {
        const apps = box.model ?? [];
        const at = apps.findIndex(app => app.id === box.chosen);
        if (at < 0 && box.loaded) {
            box.picked("");
        }
        box.currentIndex = Math.max(0, at);
    }

    model: [
        {
            "id": "",
            "name": qsTr("None")
        }
    ].concat(parseApps(appsJson))
    textRole: "name"
    valueRole: "id"
    // Scrolling over the box must not change the source app.
    wheelEnabled: false
    Accessible.name: qsTr("Source app")

    onActivated: box.picked(box.currentValue)
    // After the box has reset itself for the new list.
    onModelChanged: Qt.callLater(box.showChosen)
    onChosenChanged: Qt.callLater(box.showChosen)
    onLoadedChanged: Qt.callLater(box.showChosen)
    Component.onCompleted: box.showChosen()
}
