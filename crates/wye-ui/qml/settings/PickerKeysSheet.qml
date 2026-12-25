// The picker keys sheet (15-keyboard.md, KEY-20 to KEY-22): every picker action with its bindings as removable chips and a
// "+" chip that records another (KEY-02), the three held-modifier actions with modifier choosers (KEY-01), Reset to
// Defaults (KEY-04) and Done. Changes apply at once. A key belongs to one action and cannot also be a target hotkey; the
// three held-modifier actions need different sets. On a clash the sheet says "Already used by …" and offers Replace (KEY-21).
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import dev.soldunov.wye.ui

WyeSheet {
    id: sheet

    objectName: "picker-keys"

    // The rows as KEY-22 draws them: `actions` and `holdActions`, each [{key, title}] with the key in `picker.keys`.
    // The titles come from Rust, where lupdate finds no strings: a translation catalogue has to list them itself.
    readonly property var rows: JSON.parse(SettingsBackend.pickerKeyActions())
    readonly property var config: SettingsBackend.configJson === "" ? ({}) : JSON.parse(SettingsBackend.configJson)
    readonly property var keys: config.picker?.keys ?? ({})

    // A key or a modifier set that something else uses, waiting for Replace or Cancel (KEY-21): the `message` to show
    // and the `store` that Replace calls.
    property var clash: null

    /**
     * Stores a free key or modifier set, and asks about one that something else uses (KEY-21).
     *
     * @param {string} answerJson The backend's check, {status, message}.
     * @param {function(bool)} store Saves it; true takes it from what uses it.
     */
    function storeOrAsk(answerJson, store) {
        const answer = JSON.parse(answerJson);
        if (answer.status === "free") {
            store(false);
            clash = null;
        } else if (answer.status === "clash") {
            clash = {
                "message": answer.message,
                "store": store
            };
        }
    }

    /**
     * Adds a recorded binding, or asks (KEY-02, KEY-21).
     *
     * @param {string} action The action's key in `picker.keys`.
     * @param {string} binding The binding in its stored form.
     */
    function tryKey(action, binding) {
        storeOrAsk(SettingsBackend.checkPickerKey(action, binding), replace => SettingsBackend.setPickerKey(action, binding, replace));
    }

    /**
     * Changes a held-modifier set, or asks (KEY-01, KEY-21).
     *
     * @param {string} which The held-modifier action's key in `picker.keys`.
     * @param {Array<string>} names The pressed modifiers.
     */
    function tryModifiers(which, names) {
        const pressed = JSON.stringify(names);
        storeOrAsk(SettingsBackend.checkPickerModifiers(which, pressed), replace => SettingsBackend.setPickerModifiers(which, pressed, replace));
    }

    /** Gives the clashing key or modifier set to the action that asked for it. */
    function replace() {
        clash?.store(true);
        clash = null;
    }

    primaryText: qsTr("Done")
    sheetWidth: Kirigami.Units.gridUnit * 30
    title: qsTr("Picker Keys")

    onAboutToShow: clash = null
    onPrimaryTriggered: close()

    // KEY-04
    footerLeading: QQC2.Button {
        enabled: SettingsBackend.writable
        icon.name: "edit-reset"
        text: qsTr("Reset to Defaults")

        onClicked: {
            sheet.clash = null;
            SettingsBackend.resetSection("picker.keys");
        }
    }

    // KEY-21: the clash, as the desktop's own warning message, with Replace and Cancel.
    Kirigami.InlineMessage {
        Layout.fillWidth: true
        Layout.margins: Kirigami.Units.largeSpacing
        text: sheet.clash?.message ?? ""
        type: Kirigami.MessageType.Warning
        visible: sheet.clash !== null

        actions: [
            Kirigami.Action {
                icon.name: "document-replace"
                text: qsTr("Replace")

                onTriggered: sheet.replace()
            },
            Kirigami.Action {
                icon.name: "dialog-cancel"
                text: qsTr("Cancel")

                onTriggered: sheet.clash = null
            }
        ]
    }

    // KEY-20
    WyeGroupCard {
        title: qsTr("Actions")

        Repeater {
            model: sheet.rows.actions

            WyeRow {
                id: action

                required property var modelData

                title: qsTr(modelData.title)

                WyeShortcutChips {
                    Layout.preferredWidth: Kirigami.Units.gridUnit * 12
                    bindings: sheet.keys[action.modelData.key] ?? []

                    onChanged: list => SettingsBackend.setValue("picker.keys." + action.modelData.key, JSON.stringify(list))
                    onRecorded: binding => sheet.tryKey(action.modelData.key, binding)
                }
            }
        }
    }

    // KEY-13, KEY-20: hold while choosing
    WyeGroupCard {
        title: qsTr("Hold while choosing")

        Repeater {
            model: sheet.rows.holdActions

            WyeModifierRow {
                id: hold

                required property var modelData

                modifiers: sheet.keys[modelData.key] ?? []
                title: qsTr(modelData.title)

                onModified: names => sheet.tryModifiers(modelData.key, names)
            }
        }
    }
}
