// WyeAlert: a small window of its own for a failure that cannot be shown where it happened: a first-run change refused
// after that window closed (ONB-06), or a change Wye could not save while quitting (SET-06).
//
// API
//   text: string         what failed
//   buttonText: string   the one button
//   answered()           the button was pressed or the window closed
import QtQuick
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami

QQC2.ApplicationWindow {
    id: alert

    property alias text: body.text
    property alias buttonText: button.text
    signal answered

    // Its opener may be hidden; a transient child would wait for it to show.
    transientParent: null
    width: Kirigami.Units.gridUnit * 24
    height: body.implicitHeight + alert.footer.implicitHeight + Kirigami.Units.largeSpacing * 4

    onClosing: alert.answered()

    QQC2.Label {
        id: body

        anchors.fill: parent
        anchors.margins: Kirigami.Units.largeSpacing * 2
        textFormat: Text.PlainText
        wrapMode: Text.WordWrap
    }

    footer: QQC2.DialogButtonBox {
        QQC2.Button {
            id: button

            QQC2.DialogButtonBox.buttonRole: QQC2.DialogButtonBox.AcceptRole
        }

        onAccepted: alert.close()
    }
}
