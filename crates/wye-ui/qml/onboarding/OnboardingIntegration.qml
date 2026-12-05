// ONB-04: the desktop integration step: the Launch at login switch (on); on GNOME the state of Wye's Shell extension, with
// Enable while it is installed but not running; on other desktops without a tray, the note about the tray icon.
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard
import dev.soldunov.wye.ui

OnboardingPage {
    id: page

    // `ShellState::name`: "" or "unknown" shows no row.
    readonly property string shell: OnboardingBackend.shellState
    readonly property string shellAdds: qsTr("Adds the tray icon, the picker at the pointer, held keys and clipboard features.")

    heading: qsTr("Start with your desktop")
    lead: qsTr("Wye works best when it is already running when you click a link.")

    FormCard.FormCard {
        enabled: page.view.writable ?? true

        FormCard.FormSwitchDelegate {
            id: loginSwitch

            // GEN-01: the Nix modules decide login start; the switch shows
            // what they set (launchAtLogin is loginManagedOn then).
            readonly property bool managed: page.view.loginManaged ?? false

            checked: page.view.launchAtLogin ?? true
            enabled: !managed
            text: qsTr("Launch at login")

            onToggled: OnboardingBackend.setLaunchAtLogin(checked)
        }

        // Why the switch is locked, in a row of its own so the reason is not greyed out with the switch.
        FormCard.FormTextDelegate {
            icon.name: "object-locked-symbolic"
            text: loginSwitch.checked ? qsTr("Your Nix configuration starts Wye at login. Change it there.") : qsTr("Your Nix configuration does not start Wye at login. Change it there.")
            textItem.wrapMode: Text.Wrap
            visible: loginSwitch.managed
        }
    }

    FormCard.FormCard {
        visible: page.shell !== "" && page.shell !== "unknown"

        FormCard.FormTextDelegate {
            description: page.shell === "missing" ? qsTr("Install Wye’s Shell extension to use it. %1").arg(page.shellAdds) : page.shell === "broken" ? qsTr("GNOME Shell could not run Wye’s Shell extension; it may not support this GNOME version. %1").arg(page.shellAdds) : page.shellAdds
            icon.name: page.shell === "enabled" ? "emblem-ok-symbolic" : page.shell === "disabled" ? "application-x-addon-symbolic" : "dialog-warning-symbolic"
            text: page.shell === "disabled" ? qsTr("Enable GNOME Shell integration") : page.shell === "enabled" ? qsTr("GNOME Shell integration is on") : page.shell === "broken" ? qsTr("GNOME Shell integration is not running") : qsTr("GNOME Shell integration")
        }

        FormCard.FormButtonDelegate {
            text: qsTr("Enable")
            visible: page.shell === "disabled"

            onClicked: OnboardingBackend.enableShell()
        }
    }

    Kirigami.InlineMessage {
        Layout.fillWidth: true
        text: page.view.desktopNote ?? ""
        type: Kirigami.MessageType.Information
        visible: (page.view.desktopNote ?? "") !== ""
    }

    Kirigami.InlineMessage {
        Layout.fillWidth: true
        showCloseButton: true
        text: errors.describe(OnboardingBackend.errorKind, OnboardingBackend.error)
        type: Kirigami.MessageType.Error
        visible: OnboardingBackend.errorKind !== "" || OnboardingBackend.error !== ""

        // The close button sets `visible` outright, which ends the binding: put it back, or the next error would
        // never show.
        onVisibleChanged: if (!visible) {
            OnboardingBackend.clearError();
            visible = Qt.binding(() => OnboardingBackend.errorKind !== "" || OnboardingBackend.error !== "");
        }
    }

    WyeErrorText {
        id: errors
    }
}
