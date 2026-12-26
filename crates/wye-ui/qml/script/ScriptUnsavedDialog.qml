// The question the script editor asks before it closes, or opens another script, with unsaved changes (SCR-10): Save,
// Discard or Cancel, in KDE's order. Built on WyeSheet, so it dims the window; Escape and clicking outside cancel (the
// window stays as it is).
//
// API
//   scriptName: string     what the changes are to ("Transform Script — Global")
//   canSave: bool          false while the script cannot be saved (SCR-07): Save is off, Discard and Cancel stay
//   syntaxError: bool      the reason is a syntax error, else a save still on its way; the question says which
//   failure: string        why the last save or read failed, said first while Save is on; empty for no failure
//   switching: bool        another script waits behind the question, rather than the window closing
//   saveRequested() / discardRequested()   the answer; Cancel gives none, the sheet only closes
//   open()
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import dev.soldunov.wye.ui

WyeSheet {
    id: dialog

    property string scriptName
    property bool canSave: true
    property bool syntaxError: false
    property string failure
    property bool switching: false
    signal saveRequested
    signal discardRequested

    primaryEnabled: canSave
    primaryIcon: "document-save"
    primaryText: qsTr("Save")
    secondaryIcon: "edit-delete"
    secondaryText: qsTr("Discard")
    tertiaryText: qsTr("Cancel")
    sheetWidth: Kirigami.Units.gridUnit * 26
    title: qsTr("Discard unsaved changes?")

    onPrimaryTriggered: {
        close();
        saveRequested();
    }
    onSecondaryTriggered: {
        close();
        discardRequested();
    }
    onTertiaryTriggered: close()

    QQC2.Label {
        Layout.fillWidth: true
        Layout.margins: Kirigami.Units.largeSpacing * 2
        text: {
            if (dialog.syntaxError) {
                return (dialog.switching ? qsTr("“%1” has changes that are not saved, and the script has a syntax error, so it cannot be saved. Discard the changes and open the other script, or go back and fix it.") : qsTr("“%1” has changes that are not saved, and the script has a syntax error, so it cannot be saved. Discard the changes and close the editor, or go back and fix it.")).arg(dialog.scriptName);
            }
            if (!dialog.canSave) {
                return (dialog.switching ? qsTr("“%1” has changes that are not saved, and they cannot be saved yet because Wye is still waiting for its service. Go back and try again in a moment, or discard the changes and open the other script.") : qsTr("“%1” has changes that are not saved, and they cannot be saved yet because Wye is still waiting for its service. Go back and try again in a moment, or discard the changes and close the editor.")).arg(dialog.scriptName);
            }
            const reason = dialog.failure === "" ? "" : dialog.failure + "\n\n";
            return reason + (dialog.switching ? qsTr("“%1” has changes that are not saved. Save them, or discard them and open the other script.") : qsTr("“%1” has changes that are not saved. Save them, or discard them and close the editor.")).arg(dialog.scriptName);
        }
        wrapMode: Text.WordWrap
    }
}
