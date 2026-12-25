// RuleList: the Rules page's list (RUL-03 to RUL-07). Each row: a drag handle, the rule name with a dimmed one-line
// summary under it, the target's icon and name, a switch that turns the rule off, and a delete button. A turned-off rule is
// dimmed. Clicking a row (or Return/Space on it) edits it; right-click or the Menu key opens a menu (Edit, Duplicate,
// Move Up, Move Down, Delete); Delete deletes the focused row; Alt+Up and Alt+Down move it, so the order does not need a
// mouse (RUL-04).
//
// API
//   rows: var                  RulesBackend.rows(): [{index, name, summary, enabled, target}], each with `rule`, the
//                              configured rule as JSON. When the rules change, an open row menu closes and a drag in
//                              progress is not applied: both started on rows that may hold other rules now.
//   editable: bool             false for a read-only configuration: no dragging, switching or deleting
//   editRequested(int index)   / toggled(int index, bool on) / deleteRequested(int index) / duplicateRequested(int index)
//   moved(int from, int to)    a drag ended, or Move Up / Move Down
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import dev.soldunov.wye.ui

Item {
    id: root

    property var rows: []
    property bool editable: true
    property int dragStart: -1
    // The rules shown, and whether they changed since the drag in progress began: even changed back, the rule under
    // the pointer may be another one, so the drop is refused.
    property string ruleSet
    property bool dragStale: false
    // The row that takes the keyboard focus once the rows next change: the copy Duplicate makes (RUL-04), with the
    // focus reason to give it (a keyboard one shows the focus frame, as the original had).
    property int focusAfterSync: -1
    property int focusReason: Qt.MouseFocusReason
    // The copy's row, waiting for the row menu to go: a closing menu hands the focus back to where it was.
    property int focusTarget: -1
    property bool menuShown: false

    signal editRequested(int index)
    signal toggled(int index, bool on)
    signal deleteRequested(int index)
    signal duplicateRequested(int index)
    signal moved(int from, int to)
    // The row at `at` takes the keyboard focus (the delegates listen).
    signal rowFocusRequested(int at, int reason)
    // Other rules are about to fill the rows (the delegates listen).
    signal rulesReplaced

    implicitHeight: list.contentHeight
    implicitWidth: list.implicitWidth

    /**
     * Gives the list model's roles for one rule; a ListModel row cannot hold nested objects, so the target is its JSON.
     *
     * @param {object} row An entry of `rows`.
     * @returns {object} {ruleIndex, name, summary, ruleOn, target}.
     */
    function flat(row) {
        return {
            ruleIndex: row.index,
            name: row.name,
            summary: row.summary,
            ruleOn: !!row.enabled,
            target: JSON.stringify(row.target ?? {})
        };
    }

    // Updates the model in place, row by row, rather than clearing it: a cleared model destroys every delegate, and the
    // row, switch or button that had the keyboard focus with it (RUL-04, RUL-05). A row takes the focus only in a list
    // its copy joined: a refused Duplicate leaves the rows as they were.
    function sync() {
        const list = root.rows || [];
        const rules = JSON.stringify(list.map(row => row.rule));
        if (rules !== root.ruleSet) {
            root.ruleSet = rules;
            root.dragStale = root.dragStart >= 0;
            root.rulesReplaced();
        }
        const grew = list.length > listModel.count;
        list.forEach((row, at) => {
            if (at < listModel.count) {
                listModel.set(at, root.flat(row));
            } else {
                listModel.append(root.flat(row));
            }
        });
        if (listModel.count > list.length) {
            listModel.remove(list.length, listModel.count - list.length);
        }
        const at = root.focusAfterSync;
        root.focusAfterSync = -1;
        if (grew && at >= 0 && at < listModel.count) {
            root.focusTarget = at;
            root.focusPending();
        }
    }

    function focusPending() {
        if (!root.menuShown && root.focusTarget >= 0) {
            const at = root.focusTarget;
            root.focusTarget = -1;
            // Once the view has laid out the new row and the menu has handed the focus back.
            Qt.callLater(() => root.rowFocusRequested(at, root.focusReason));
        }
    }

    // Move the rule at `from` by `step` rows (Move Up / Move Down, Alt+arrows). The model moves first, so the focused
    // delegate moves with its rule and the next Alt+arrow moves it again (RUL-04); the saved order then fills in each
    // row. The later sync puts the list back if the change was refused.
    function shift(from: int, step: int) {
        const to = from + step;
        if (root.editable && to >= 0 && to < listModel.count) {
            listModel.move(from, to, 1);
            root.moved(from, to);
            Qt.callLater(root.sync);
        }
    }

    onRowsChanged: sync()
    Component.onCompleted: sync()

    ListModel {
        id: listModel
    }

    ListView {
        id: list

        anchors.fill: parent
        implicitHeight: contentHeight
        interactive: false
        model: listModel

        moveDisplaced: Transition {
            YAnimator {
                duration: Kirigami.Units.shortDuration
                easing.type: Easing.InOutQuad
            }
        }

        delegate: Item {
            id: holder

            required property int index
            required property int ruleIndex
            required property string name
            required property string summary
            required property bool ruleOn
            required property string target

            // Reads the generation first, so the label follows the inventory.
            readonly property var shown: SettingsBackend.generation >= 0 ? JSON.parse(SettingsBackend.targetLabel("rule", holder.target, "")) : ({
                    "label": "",
                    "icon": ""
                })
            // A turned-off rule is dimmed (RUL-07); its switch and buttons are not.
            readonly property real contentOpacity: holder.ruleOn ? 1 : 0.5

            width: list.width
            height: rowItem.implicitHeight

            Connections {
                function onRowFocusRequested(at: int, reason: int) {
                    if (at === holder.index) {
                        rowItem.quietFocus = reason === Qt.MouseFocusReason;
                        rowItem.forceActiveFocus(reason);
                    }
                }

                function onRulesReplaced() {
                    rowMenu.close();
                }

                target: root
            }

            // The inset hairline between rows, as between the rows of a card (BLK-01).
            Kirigami.Separator {
                anchors {
                    top: parent.top
                    left: parent.left
                    right: parent.right
                    leftMargin: Kirigami.Units.largeSpacing
                    rightMargin: Kirigami.Units.largeSpacing
                }
                visible: holder.index > 0
            }

            QQC2.ItemDelegate {
                id: rowItem

                // The focus a click or a mouse-chosen Duplicate gave (RUL-04) draws no frame, as before it was given. A
                // closing sheet or menu hands the focus back with Qt.OtherFocusReason, which the desktop style frames like
                // keyboard focus, so it reads as the mouse focus it was; a key or a Tab ends this.
                property bool quietFocus: false

                width: holder.width
                leftPadding: Kirigami.Units.smallSpacing
                rightPadding: Kirigami.Units.largeSpacing
                topPadding: Kirigami.Units.smallSpacing
                bottomPadding: Kirigami.Units.smallSpacing
                // The row's own highlight is the keyboard focus: the list has no current item.
                highlighted: visualFocus
                Accessible.name: holder.ruleOn ? holder.name : qsTr("%1 (off)").arg(holder.name)
                Accessible.description: holder.summary

                onFocusReasonChanged: {
                    if (focusReason === Qt.TabFocusReason || focusReason === Qt.BacktabFocusReason) {
                        rowItem.quietFocus = false;
                    } else if (rowItem.quietFocus && focusReason === Qt.OtherFocusReason) {
                        rowItem.focusReason = Qt.MouseFocusReason;
                    }
                }
                // A clicked row keeps the keyboard focus, so Alt+Up and Alt+Down move it once the editor closes (RUL-04).
                onClicked: {
                    rowItem.quietFocus = true;
                    rowItem.forceActiveFocus(Qt.MouseFocusReason);
                    root.editRequested(holder.ruleIndex);
                }
                Keys.onDeletePressed: {
                    if (root.editable) {
                        root.deleteRequested(holder.ruleIndex);
                    }
                }
                Keys.onMenuPressed: {
                    rowMenu.byKeyboard = rowItem.visualFocus;
                    rowMenu.popup(rowItem, Kirigami.Units.gridUnit, rowItem.height);
                }
                Keys.onPressed: event => {
                    rowItem.quietFocus = false;
                    if (event.modifiers & Qt.AltModifier && (event.key === Qt.Key_Up || event.key === Qt.Key_Down)) {
                        root.shift(holder.ruleIndex, event.key === Qt.Key_Up ? -1 : 1);
                        event.accepted = true;
                    }
                }

                TapHandler {
                    acceptedButtons: Qt.RightButton
                    onTapped: {
                        rowMenu.byKeyboard = false;
                        rowMenu.popup();
                    }
                }

                QQC2.Menu {
                    id: rowMenu

                    // Opened with the Menu key on a row that showed its focus frame.
                    property bool byKeyboard

                    onVisibleChanged: {
                        root.menuShown = visible;
                        root.focusPending();
                    }

                    QQC2.MenuItem {
                        icon.name: "document-edit-symbolic"
                        text: qsTr("Edit…")
                        onTriggered: root.editRequested(holder.ruleIndex)
                    }
                    QQC2.MenuItem {
                        enabled: root.editable
                        icon.name: "edit-copy-symbolic"
                        text: qsTr("Duplicate")
                        // The copy sits below the original and takes the focus, so it can be moved at once (RUL-04).
                        onTriggered: {
                            root.focusReason = rowMenu.byKeyboard ? Qt.TabFocusReason : Qt.MouseFocusReason;
                            root.focusAfterSync = holder.index + 1;
                            root.duplicateRequested(holder.ruleIndex);
                        }
                    }
                    QQC2.MenuSeparator {}
                    QQC2.MenuItem {
                        enabled: root.editable && holder.index > 0
                        icon.name: "go-up-symbolic"
                        text: qsTr("Move Up")
                        onTriggered: root.shift(holder.ruleIndex, -1)
                    }
                    QQC2.MenuItem {
                        enabled: root.editable && holder.index < listModel.count - 1
                        icon.name: "go-down-symbolic"
                        text: qsTr("Move Down")
                        onTriggered: root.shift(holder.ruleIndex, 1)
                    }
                    QQC2.MenuSeparator {}
                    QQC2.MenuItem {
                        enabled: root.editable
                        icon.name: "edit-delete-symbolic"
                        text: qsTr("Delete")
                        onTriggered: root.deleteRequested(holder.ruleIndex)
                    }
                }

                // While the row's menu is open, Escape closes it and not the window (SET-07).
                WyePopupTracker {
                    popup: rowMenu
                }

                contentItem: RowLayout {
                    spacing: Kirigami.Units.largeSpacing

                    Kirigami.ListItemDragHandle {
                        enabled: root.editable
                        listItem: rowItem
                        listView: list
                        Accessible.name: qsTr("Drag to reorder")

                        onMoveRequested: (oldIndex, newIndex) => {
                            if (root.dragStart < 0) {
                                root.dragStart = oldIndex;
                                root.dragStale = false;
                            }
                            listModel.move(oldIndex, newIndex, 1);
                        }
                        onDropped: (oldIndex, newIndex) => {
                            const from = root.dragStart;
                            root.dragStart = -1;
                            if (from >= 0 && from !== newIndex && !root.dragStale) {
                                root.moved(from, newIndex);
                            }
                            // The list follows the configuration once the change is saved (or refused).
                            Qt.callLater(root.sync);
                        }
                    }

                    ColumnLayout {
                        Layout.fillWidth: true
                        Layout.minimumWidth: Kirigami.Units.gridUnit * 5
                        spacing: 0
                        opacity: holder.contentOpacity

                        QQC2.Label {
                            Layout.fillWidth: true
                            elide: Text.ElideRight
                            text: holder.name
                            textFormat: Text.PlainText
                        }
                        QQC2.Label {
                            Layout.fillWidth: true
                            visible: text !== ""
                            color: Kirigami.Theme.disabledTextColor
                            elide: Text.ElideRight
                            font: Kirigami.Theme.smallFont
                            text: holder.summary
                        }
                    }

                    // The target: its icon and name (RUL-07), in a column of one width, so the icons line up from row to
                    // row. A long name is cut; its tooltip has it in full.
                    RowLayout {
                        Layout.preferredWidth: Kirigami.Units.gridUnit * 10
                        Layout.maximumWidth: Kirigami.Units.gridUnit * 10
                        spacing: Kirigami.Units.smallSpacing
                        opacity: holder.contentOpacity

                        Kirigami.Icon {
                            Layout.preferredHeight: Kirigami.Units.iconSizes.smallMedium
                            Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
                            source: holder.shown.icon !== "" ? holder.shown.icon : "application-x-executable"
                        }
                        QQC2.Label {
                            id: targetLabel

                            Layout.fillWidth: true
                            elide: Text.ElideRight
                            text: holder.shown.label
                            textFormat: Text.PlainText

                            HoverHandler {
                                id: targetHover
                            }
                            WyeToolTip {
                                text: targetLabel.text
                                visible: targetHover.hovered && targetLabel.truncated
                            }
                        }
                    }

                    QQC2.Switch {
                        checked: holder.ruleOn
                        enabled: root.editable
                        Accessible.name: qsTr("Use “%1”").arg(holder.name)
                        QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                        QQC2.ToolTip.text: holder.ruleOn ? qsTr("Turn this rule off") : qsTr("Turn this rule on")
                        QQC2.ToolTip.visible: hovered
                        onToggled: {
                            root.toggled(holder.ruleIndex, checked);
                            checked = Qt.binding(() => holder.ruleOn);
                        }
                    }

                    QQC2.ToolButton {
                        id: deleteButton

                        display: QQC2.AbstractButton.IconOnly
                        enabled: root.editable
                        text: qsTr("Delete Rule")
                        Accessible.name: qsTr("Delete “%1”").arg(holder.name)
                        QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                        QQC2.ToolTip.text: text
                        QQC2.ToolTip.visible: hovered
                        // A neutral trash glyph: Breeze draws `edit-delete` red, which on every row is loud. It turns negative
                        // under the pointer or focus.
                        icon.color: deleteButton.hovered || deleteButton.visualFocus ? Kirigami.Theme.negativeTextColor : Kirigami.Theme.textColor
                        icon.name: "user-trash-symbolic"
                        onClicked: root.deleteRequested(holder.ruleIndex)
                    }
                }
            }
        }
    }
}
