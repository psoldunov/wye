// The transform script editor (16-script-editor.md, SCR-01 to SCR-09).
// Surface contract (crates/wye-ui-model/src/route.rs):
//   handle("show", window name, argument)  open, or raise the one window (SET-04)
// The argument is a scope (`global`, `rule:<id>`) or JSON with `scope`,
// `ruleName` and, for the self-test, `fixture` (its `reference` opens the
// Reference too).
//
// Closing with unsaved changes (Cancel, the window's close button) asks first: Save, Discard or Cancel (SCR-10), and so
// does asking for another script while the window is open. Asking for the script on screen only raises the window.
// Quitting Wye closes without asking.
//
// Layout: a tool bar over the code (Undo, Redo, and the Reference, SCR-06),
// the code area, the Test group (SCR-04) as a form with right-aligned
// labels, and the dialog buttons in KDE's order: Revert at the left, Save
// (the default button) then Cancel at the right. The page has no title bar
// of its own: the window's title already names the script (SCR-01).
import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import dev.soldunov.wye.ui

Kirigami.ApplicationWindow {
    id: window

    // Debounce before a test run (SCR-04).
    readonly property int runDelay: 300
    // SCR-10: an answer was given, so the close that follows is not asked about again.
    property bool closeConfirmed: false
    // SCR-10: Save was chosen in the question; what the question stood before follows once the save has gone through.
    property bool proceedAfterSave: false
    // SCR-10: the question is up and not answered yet.
    property bool asking: false
    // SCR-10, SET-04: the argument of the script waiting behind the question; null when the question is about closing.
    property var pendingArgument: null
    // SCR-10: Wye is quitting (Main.qml `quitApp`). No question is asked, since a window that refuses to close would
    // abort the quit; a save already on its way is waited for (`writesIdle`) and its refusal reported (`quitFailure`).
    property bool quitting: false
    // The saves refused when the quit began, so only a refusal that came since is the quit's to report.
    property int refusalsAtQuit: 0

    // Quitting waits for these (Main.qml `settleQuit`): whether the save or read on its way is answered, and the
    // refusal that came since.
    function beginQuit() {
        refusalsAtQuit = backend.saveRefusals;
    }

    function writesIdle() {
        return !backend.busy;
    }

    /**
     * Gives the reason of the last save the service refused since the quit began (SET-06).
     *
     * @returns {string} The refusal's text, or "".
     */
    function quitFailure() {
        return backend.saveRefusals > refusalsAtQuit ? qsTr("The script was not saved: %1").arg(errors.describe(backend.saveRefusalKind, backend.saveRefusal)) : "";
    }

    // The surface contract's entry: `show` presents `argument`'s script, other actions do nothing; `key` is not used.
    function handle(action, key, argument) {
        if (action === "show") {
            present(argument, window.visible);
        }
    }

    /**
     * Shows the window on a script (SET-04, SCR-10). A self-test fixture replaces the script at once, so a question about
     * the last one goes.
     *
     * @param {string} argument Names the script, as in `handle`.
     * @param {bool} shown False when nothing in the window needs keeping.
     */
    function present(argument: string, shown: bool) {
        closeConfirmed = false;
        proceedAfterSave = false;
        const fixture = window.fixtureOf(argument);
        if (fixture.source !== undefined) {
            unsaved.close();
        }
        backend.open(argument, shown);
        show();
        raise();
        requestActivate();
        if (fixture.edit !== undefined) {
            editor.type(fixture.edit);
        }
        if (fixture.reference === true) {
            reference.open();
        }
        if (fixture.confirmClose === true) {
            close();
        }
        if (fixture.switchDuringSave !== undefined) {
            backend.open(fixture.switchDuringSave, true);
            backend.save();
        }
    }

    /**
     * Reads the self-test's `fixture` (crates/wye-ui-model/src/script_editor/opening.rs): `edit`, `reference`,
     * `confirmClose` and `switchDuringSave` are the window's.
     *
     * @param {string} argument The argument of `handle`.
     * @returns {var} The fixture, or an empty object without one.
     */
    function fixtureOf(argument: string): var {
        if (!argument.startsWith("{")) {
            return {};
        }
        try {
            return JSON.parse(argument).fixture ?? {};
        } catch (error) {
            return {};
        }
    }

    /**
     * The self-test's check after rendering a case: the question about unsaved changes is open when the case asked for it,
     * and gone when a save should have settled it (SCR-10).
     *
     * @param {string} argument The case's argument of `handle`.
     * @returns {string} What is wrong, or "".
     */
    function selfTestUnmet(argument: string): string {
        const fixture = window.fixtureOf(argument);
        if (fixture.switchDuringSave !== undefined) {
            return pendingArgument !== null || unsaved.visible ? "still asks about changes that are saved" : "";
        }
        return fixture.confirmClose === true && !unsaved.visible ? "does not ask about the unsaved changes" : "";
    }

    // SCR-10: the changes are saved or discarded: open the script that was waiting, else close.
    function proceed() {
        const argument = pendingArgument;
        pendingArgument = null;
        if (argument === null) {
            closeConfirmed = true;
            close();
        } else {
            present(argument, false);
        }
    }

    /**
     * Asks about the unsaved changes (SCR-10).
     *
     * @param {var} argument The script to open after it, or null to close.
     */
    function ask(argument: var) {
        pendingArgument = argument;
        asking = true;
        unsaved.open();
    }

    /**
     * Goes on after a save's state settled, once nothing is left unsaved (SCR-10), whether Save was chosen in the question
     * or the save was already on its way when the question came up. Otherwise stays: a question still up follows the
     * backend, with Save on again and the reason.
     */
    function finishSave() {
        if (quitting || backend.busy || !(proceedAfterSave || asking)) {
            return;
        }
        proceedAfterSave = false;
        if (!backend.dirty) {
            unsaved.close();
            proceed();
        }
    }

    // The result link as rich text, changed parts marked (SCR-04).
    function resultHtml(segmentsJson: string): string {
        const escape = text => text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
        let segments = [];
        try {
            segments = JSON.parse(segmentsJson);
        } catch (error) {
            return "";
        }
        const mark = "<span style=\"background-color: " + Kirigami.Theme.positiveBackgroundColor + "; color: " + Kirigami.Theme.positiveTextColor + "; font-weight: bold\">";
        return segments.map(segment => segment.changed ? mark + escape(segment.text) + "</span>" : escape(segment.text)).join("");
    }

    title: backend.title !== "" ? backend.title : qsTr("Transform Script")
    // SCR-01: about 680 × 520, resizable.
    width: 680
    height: 520
    minimumWidth: Kirigami.Units.gridUnit * 24
    minimumHeight: Kirigami.Units.gridUnit * 20

    // SCR-10: Cancel and the close button both end here; unsaved changes are asked about first. Quitting Wye does not ask.
    onClosing: close => {
        if (!closeConfirmed && !quitting && backend.dirty) {
            close.accepted = false;
            ask(null);
        }
    }

    WyeErrorText {
        id: errors
    }

    ScriptEditorBackend {
        id: backend

        onSourceLoaded: text => editor.load(text)
        onSwitchAsked: argument => window.ask(argument)
        // Save answers later (busy, then dirty), so look once the change is done.
        onBusyChanged: Qt.callLater(window.finishSave)
        onDirtyChanged: Qt.callLater(window.finishSave)
    }

    ScriptUnsavedDialog {
        id: unsaved

        canSave: backend.canSave
        syntaxError: backend.syntaxError
        switching: window.pendingArgument !== null
        scriptName: window.title
        failure: errors.describe(backend.errorKind, backend.error)
        onAboutToHide: window.asking = false
        onDiscardRequested: window.proceed()
        onSaveRequested: {
            window.proceedAfterSave = true;
            backend.save();
        }
    }

    Timer {
        id: runLater
        interval: window.runDelay
        onTriggered: backend.runTest()
    }

    Shortcut {
        sequences: [StandardKey.Save]
        onActivated: backend.save()
    }

    Shortcut {
        sequence: "F1"
        onActivated: reference.open()
    }

    ScriptReference {
        id: reference
    }

    pageStack.initialPage: Kirigami.Page {
        title: window.title
        globalToolBarStyle: Kirigami.ApplicationHeaderStyle.None
        padding: Kirigami.Units.largeSpacing
        topPadding: Kirigami.Units.smallSpacing

        header: QQC2.ToolBar {
            contentItem: RowLayout {
                spacing: Kirigami.Units.smallSpacing

                QQC2.ToolButton {
                    display: QQC2.AbstractButton.IconOnly
                    enabled: editor.canUndo && backend.editable
                    icon.name: "edit-undo-symbolic"
                    text: qsTr("Undo")
                    QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                    QQC2.ToolTip.text: qsTr("Undo (Ctrl+Z)")
                    QQC2.ToolTip.visible: hovered
                    onClicked: editor.undo()
                }

                QQC2.ToolButton {
                    display: QQC2.AbstractButton.IconOnly
                    enabled: editor.canRedo && backend.editable
                    icon.name: "edit-redo-symbolic"
                    text: qsTr("Redo")
                    QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                    QQC2.ToolTip.text: qsTr("Redo (Ctrl+Shift+Z)")
                    QQC2.ToolTip.visible: hovered
                    onClicked: editor.redo()
                }

                Item {
                    Layout.fillWidth: true
                }

                // SCR-06
                QQC2.ToolButton {
                    display: QQC2.AbstractButton.TextBesideIcon
                    icon.name: "help-contents-symbolic"
                    text: qsTr("Reference")
                    QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                    QQC2.ToolTip.text: qsTr("The script API and examples (F1)")
                    QQC2.ToolTip.visible: hovered
                    onClicked: reference.open()
                }
            }
        }

        ColumnLayout {
            anchors.fill: parent
            spacing: Kirigami.Units.largeSpacing

            // SCR-08: the file changed elsewhere.
            Kirigami.InlineMessage {
                Layout.fillWidth: true
                type: Kirigami.MessageType.Warning
                visible: backend.externalChange
                text: backend.dirty ? qsTr("The script changed on disk. Reloading discards your changes.") : qsTr("The script changed on disk.")
                actions: [
                    Kirigami.Action {
                        text: qsTr("Reload")
                        icon.name: "view-refresh"
                        enabled: !backend.busy
                        onTriggered: backend.reload()
                    }
                ]
            }

            Kirigami.InlineMessage {
                Layout.fillWidth: true
                type: Kirigami.MessageType.Error
                visible: backend.errorKind !== "" || backend.error !== ""
                text: errors.describe(backend.errorKind, backend.error)
            }

            ScriptCodeEditor {
                id: editor
                Layout.fillWidth: true
                Layout.fillHeight: true
                backend: backend
                enabled: backend.editable
                errorLine: backend.errorLine
                onEdited: text => {
                    backend.edit(text);
                    runLater.restart();
                }
            }

            // SCR-04
            ColumnLayout {
                Layout.fillWidth: true
                spacing: Kirigami.Units.smallSpacing

                Kirigami.Heading {
                    level: 5
                    font.weight: Font.DemiBold
                    text: qsTr("Test")
                }

                GridLayout {
                    Layout.fillWidth: true
                    columns: 2
                    columnSpacing: Kirigami.Units.largeSpacing
                    rowSpacing: Kirigami.Units.smallSpacing

                    QQC2.Label {
                        Layout.alignment: Qt.AlignRight | Qt.AlignVCenter
                        text: qsTr("Link:")
                    }
                    QQC2.TextField {
                        Layout.fillWidth: true
                        text: backend.testUrl
                        placeholderText: "https://example.com/"
                        Accessible.name: qsTr("Test link")
                        onTextEdited: {
                            backend.testUrl = text;
                            runLater.restart();
                        }
                    }

                    QQC2.Label {
                        Layout.alignment: Qt.AlignRight | Qt.AlignVCenter
                        text: qsTr("Source app:")
                    }
                    WyeSourceBox {
                        Layout.fillWidth: true
                        appsJson: backend.sourcesJson
                        chosen: backend.sourceApp
                        onPicked: id => {
                            backend.sourceApp = id;
                            runLater.restart();
                        }
                    }

                    QQC2.Label {
                        Layout.alignment: Qt.AlignRight | Qt.AlignTop
                        text: qsTr("Result:")
                    }
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Kirigami.Units.smallSpacing

                        Kirigami.Icon {
                            Layout.alignment: Qt.AlignTop
                            implicitWidth: Kirigami.Units.iconSizes.small
                            implicitHeight: Kirigami.Units.iconSizes.small
                            visible: backend.status !== "idle" && backend.status !== ""
                            source: backend.status === "failed" ? "dialog-error" : "dialog-ok"
                        }
                        QQC2.Label {
                            Layout.fillWidth: true
                            Accessible.name: qsTr("Result")
                            wrapMode: Text.WrapAnywhere
                            textFormat: backend.status === "changed" ? Text.RichText : Text.PlainText
                            color: backend.status === "failed" ? Kirigami.Theme.negativeTextColor : backend.status === "unchanged" ? Kirigami.Theme.disabledTextColor : Kirigami.Theme.textColor
                            text: {
                                switch (backend.status) {
                                case "changed":
                                    return window.resultHtml(backend.segmentsJson);
                                case "unchanged":
                                    return qsTr("Unchanged");
                                case "failed":
                                    return backend.errorLine > 0 ? qsTr("Line %1: %2").arg(backend.errorLine).arg(backend.resultMessage) : backend.resultMessage;
                                default:
                                    return "";
                                }
                            }
                        }
                        QQC2.Label {
                            Layout.alignment: Qt.AlignTop
                            visible: backend.resultTime !== ""
                            text: backend.resultTime
                            color: Kirigami.Theme.disabledTextColor
                            font: Kirigami.Theme.smallFont
                            Accessible.name: qsTr("Run time: %1").arg(backend.resultTime)
                        }
                    }

                    QQC2.Label {
                        Layout.alignment: Qt.AlignRight | Qt.AlignTop
                        visible: backend.logs !== ""
                        text: qsTr("Log:")
                    }
                    QQC2.Label {
                        Layout.fillWidth: true
                        visible: backend.logs !== ""
                        wrapMode: Text.WrapAnywhere
                        maximumLineCount: 6
                        elide: Text.ElideRight
                        font: Kirigami.Theme.fixedWidthFont
                        color: Kirigami.Theme.disabledTextColor
                        text: backend.logs
                        textFormat: Text.PlainText
                        Accessible.name: qsTr("Log")
                    }
                }
            }
        }

        // KDE's button order: Revert (a reset) at the left; Save, the default button, then Cancel at the right.
        footer: QQC2.ToolBar {
            position: QQC2.ToolBar.Footer

            contentItem: RowLayout {
                spacing: Kirigami.Units.smallSpacing

                QQC2.Button {
                    text: qsTr("Revert")
                    icon.name: "document-revert"
                    enabled: backend.dirty && !backend.busy
                    QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                    QQC2.ToolTip.text: qsTr("Discard the changes and read the saved script again")
                    QQC2.ToolTip.visible: hovered
                    onClicked: backend.reload()
                }

                // SCR-07: why Save is off. The error itself, with its icon, is in the Result row above.
                QQC2.Label {
                    Layout.fillWidth: true
                    Layout.leftMargin: Kirigami.Units.largeSpacing
                    horizontalAlignment: Text.AlignRight
                    color: Kirigami.Theme.negativeTextColor
                    text: backend.syntaxError ? qsTr("Fix the syntax error to save.") : ""
                    elide: Text.ElideRight
                }

                QQC2.Button {
                    Accessible.defaultButton: true
                    text: qsTr("Save")
                    icon.name: "document-save"
                    enabled: backend.canSave
                    highlighted: enabled
                    onClicked: backend.save()
                }
                QQC2.Button {
                    text: qsTr("Cancel")
                    icon.name: "dialog-cancel"
                    onClicked: window.close()
                }
            }
        }
    }
}
