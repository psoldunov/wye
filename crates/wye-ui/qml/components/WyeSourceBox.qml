// WyeSourceBox: the "Source app" popup of the rule tester and the script editor (DLG-TST-01, SCR-04). It keeps its
// choice by desktop ID while the list of apps is read again, and gives it up when that app is gone, so the popup never
// shows another app than the one the test sends.
//
// API
//   model: var            [{id, name}], "None" (id "") first
//   chosen: string        the desktop ID the test sends; empty for none
//   picked(string id)     the user chose, or the chosen app left the list (then "")
import QtQuick
import QtQuick.Controls as QQC2

QQC2.ComboBox {
    id: box

    property string chosen
    signal picked(string id)

    // Show `chosen`. A list holding only "None" is not read yet, so it takes nothing away.
    function showChosen() {
        const apps = box.model ?? [];
        const at = apps.findIndex(app => app.id === box.chosen);
        if (at < 0 && apps.length > 1) {
            box.picked("");
        }
        box.currentIndex = Math.max(0, at);
    }

    textRole: "name"
    valueRole: "id"
    // Scrolling over the box must not change the source app.
    wheelEnabled: false
    Accessible.name: qsTr("Source app")

    onActivated: box.picked(box.currentValue)
    // After the box has reset itself for the new list.
    onModelChanged: Qt.callLater(box.showChosen)
    onChosenChanged: Qt.callLater(box.showChosen)
    Component.onCompleted: box.showChosen()
}
