// The History window (17-dialogs.md, DLG-HIS-01 to DLG-HIS-04): the last opened links, newest first, with a search toggle
// and Clear History in the header, a context menu per row, and an empty state that says why the list is empty. It reloads
// when the service's HistoryRevision moves. Surface contract (crates/wye-ui-model/src/route.rs):
//   handle("show", "history", argument)  open, or raise, the one window (SET-04)
// Under `wye-ui --self-test` the argument is a JSON object: {fixture, scheme, query} (fixtures/history.json). The data is
// `HistoryBackend` (crates/wye-ui/src/bridge/history.rs).
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import dev.soldunov.wye.ui

Kirigami.ApplicationWindow {
    id: window

    readonly property var view: backend.viewJson === "" ? ({
            "enabled": false,
            "total": 0,
            "rows": []
        }) : JSON.parse(backend.viewJson)

    /**
     * Forgets the refusals made so far when a quit starts, so `quitFailure` reports only one made after it (SET-06).
     */
    function beginQuit() {
        backend.writeRefusal = "";
        backend.writeRefusalKind = "";
    }

    /**
     * Says whether every change asked for in this window is answered, which a quit waits for (SET-06).
     *
     * @returns {bool} Whether none is on its way.
     */
    function writesIdle() {
        return backend.writesIdle();
    }

    /**
     * Gives the reason of the last change the service refused since `beginQuit`.
     *
     * @returns {string} The refusal's text, or "".
     */
    function quitFailure() {
        return errors.describe(backend.writeRefusalKind, backend.writeRefusal);
    }

    /**
     * The surface contract's call (see the top of this file).
     *
     * @param {string} action Anything but "show" is ignored.
     * @param {string} key The window's name.
     * @param {string} argument Empty or, under the self-test, the JSON described above.
     */
    function handle(action, key, argument) {
        if (action !== "show") {
            return;
        }
        const request = selfTest.parse("history", argument);
        if (request.fixture !== undefined) {
            if (!backend.loadFixture(JSON.stringify(request.fixture))) {
                console.error("history: the fixture is not valid service data");
            }
        }
        if (request.scheme !== undefined) {
            Application.styleHints.colorScheme = request.scheme === "dark" ? Qt.Dark : Qt.Light;
        }
        if (request.query !== undefined) {
            searchField.text = request.query;
            page.searching = request.query !== "";
        }
        backend.refresh();
        show();
        raise();
        requestActivate();
    }

    // DLG-HIS-01: about 560 × 480 px, resizable.
    title: qsTr("History")
    width: 560
    height: 480
    minimumWidth: Kirigami.Units.gridUnit * 20
    minimumHeight: Kirigami.Units.gridUnit * 16

    WyeArgument {
        id: selfTest
    }

    HistoryBackend {
        id: backend

        // DLG-HIS-01: while the window is on screen, changes made elsewhere
        // (a link opened, another window's Clear) show as the service
        // announces them.
        live: window.visible
    }

    CopyHelper {
        id: clipboard
    }

    WyeErrorText {
        id: errors
    }

    onVisibleChanged: {
        if (visible) {
            backend.refresh();
        }
    }
    // Anything the service changed without announcing it shows once the
    // user returns to the window.
    onActiveChanged: {
        if (active && !backend.offline) {
            backend.poll();
        }
    }

    Shortcut {
        enabled: !clearDialog.opened
        sequence: "Ctrl+W"

        onActivated: window.close()
    }

    Shortcut {
        enabled: !clearDialog.opened
        sequence: "Escape"

        // The search first, wherever the focus is, then the window (SET-07).
        onActivated: {
            if (page.searching) {
                page.searching = false;
            } else {
                window.close();
            }
        }
    }

    Shortcut {
        enabled: page.hasHistory
        sequence: "Ctrl+F"

        onActivated: page.searching = !page.searching
    }

    // DLG-HIS-01: Clear History asks first.
    Kirigami.PromptDialog {
        id: clearDialog

        dialogType: Kirigami.PromptDialog.Warning
        title: qsTr("Clear History?")
        subtitle: qsTr("Wye forgets every link in the history. This cannot be undone.")
        standardButtons: Kirigami.Dialog.NoButton
        customFooterActions: [
            Kirigami.Action {
                icon.name: "edit-clear-history"
                text: qsTr("Clear History")

                onTriggered: {
                    backend.clearHistory();
                    clearDialog.close();
                }
            },
            Kirigami.Action {
                icon.name: "dialog-cancel"
                text: qsTr("Cancel")

                onTriggered: clearDialog.close()
            }
        ]
    }

    pageStack.initialPage: Kirigami.Page {
        id: page

        property bool searching: false
        // Whether there is anything to search or clear.
        readonly property bool hasHistory: window.view.total > 0

        title: window.title
        globalToolBarStyle: Kirigami.ApplicationHeaderStyle.None
        padding: 0

        // History cleared or turned off while searching: the search field goes with the actions.
        onHasHistoryChanged: {
            if (!hasHistory) {
                searching = false;
            }
        }
        onSearchingChanged: {
            if (searching) {
                searchField.forceActiveFocus();
            } else {
                searchField.text = "";
            }
        }

        header: ColumnLayout {
            spacing: 0

            // DLG-HIS-01: title, search toggle, Clear History. With nothing to search or clear the buttons are hidden
            // rather than greyed out: the placeholder below says why the list is empty. (Plain tool buttons, not page
            // actions: Kirigami's action tool bar warns when an action's visibility flips while it builds its buttons.)
            QQC2.ToolBar {
                Layout.fillWidth: true
                position: QQC2.ToolBar.Header

                contentItem: RowLayout {
                    spacing: Kirigami.Units.smallSpacing

                    Kirigami.Heading {
                        Layout.fillWidth: true
                        Layout.leftMargin: Kirigami.Units.smallSpacing
                        elide: Text.ElideRight
                        level: 1
                        text: page.title
                    }

                    QQC2.ToolButton {
                        checkable: true
                        checked: page.searching
                        display: QQC2.AbstractButton.TextBesideIcon
                        icon.name: "edit-find"
                        text: qsTr("Search")
                        visible: page.hasHistory
                        QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                        QQC2.ToolTip.text: qsTr("Search the history (Ctrl+F)")
                        QQC2.ToolTip.visible: hovered

                        onToggled: page.searching = checked
                    }

                    QQC2.ToolButton {
                        display: QQC2.AbstractButton.TextBesideIcon
                        icon.name: "edit-clear-history"
                        text: qsTr("Clear History")
                        visible: page.hasHistory
                        QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                        QQC2.ToolTip.text: qsTr("Forget every link in the history")
                        QQC2.ToolTip.visible: hovered

                        onClicked: clearDialog.open()
                    }
                }
            }

            Kirigami.SearchField {
                id: searchField

                Accessible.name: qsTr("Search the history")
                Layout.fillWidth: true
                Layout.margins: Kirigami.Units.largeSpacing
                Layout.bottomMargin: Kirigami.Units.smallSpacing
                placeholderText: qsTr("Search links, apps and browsers…")
                visible: page.searching && page.hasHistory

                onTextChanged: backend.search(text)
            }

            Kirigami.InlineMessage {
                Layout.fillWidth: true
                showCloseButton: true
                text: errors.describe(backend.errorKind, backend.error)
                type: Kirigami.MessageType.Error
                visible: backend.errorKind !== "" || backend.error !== ""

                // The close button sets `visible` outright, which ends the binding: put it back, or the next
                // error would never show.
                onVisibleChanged: if (!visible) {
                    backend.clearError();
                    visible = Qt.binding(() => backend.errorKind !== "" || backend.error !== "");
                }
            }
        }

        ListView {
            id: list

            anchors.fill: parent
            activeFocusOnTab: true
            clip: true
            currentIndex: -1
            keyNavigationEnabled: true
            model: window.view.rows

            delegate: HistoryRow {
                highlighted: ListView.isCurrentItem && list.activeFocus

                onCopyRequested: text => clipboard.copyText(text)
                onDeleteRequested: id => backend.deleteEntry(id)
                onPickerRequested: id => backend.reopen(id, "picker")
                onRuleRequested: id => backend.createRule(id)
                onSameTargetRequested: id => backend.reopen(id, "same-target")
            }

            // DLG-HIS-04: why the list is empty.
            Kirigami.PlaceholderMessage {
                anchors.centerIn: parent
                helpfulAction: Kirigami.Action {
                    text: qsTr("Turn On")

                    onTriggered: backend.turnOn()
                }
                icon.name: "view-history-symbolic"
                text: qsTr("History Is Off")
                explanation: qsTr("Wye does not keep the links you open.")
                visible: backend.loaded && !window.view.enabled
                width: parent.width - Kirigami.Units.gridUnit * 4
            }

            Kirigami.PlaceholderMessage {
                anchors.centerIn: parent
                explanation: qsTr("Links you open appear here.")
                icon.name: "view-history-symbolic"
                text: qsTr("No History")
                visible: backend.loaded && window.view.enabled && window.view.total === 0
                width: parent.width - Kirigami.Units.gridUnit * 4
            }

            Kirigami.PlaceholderMessage {
                anchors.centerIn: parent
                explanation: qsTr("No link matches “%1”.").arg(searchField.text)
                icon.name: "edit-find-symbolic"
                text: qsTr("No Matches")
                visible: window.view.total > 0 && window.view.rows.length === 0
                width: parent.width - Kirigami.Units.gridUnit * 4
            }
        }
    }
}
