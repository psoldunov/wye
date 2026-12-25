// WyeOverlayWindow: the transparent layer-shell overlay the picker and the tray-menu popup are drawn in. It covers the
// output and takes the keyboard. The owner sets its own `LayerShell.Window.scope`.
//
// API
//   placed: bool           the pointer's place is known; the compositor chooses the output when not
//   output: string         the name of the output the pointer is on
//   wasActive: bool        it has had the focus; the owner resets it before showing the window anew
//   focusLost()            it had the focus and lost it while shown
//   chooseScreen()         go to `output`, when placed (PICK-02)
//   clamp(value, low, high)
import QtQuick
import org.kde.layershell as LayerShell

Window {
    id: overlay

    property bool placed: false
    property string output
    property bool wasActive: false
    signal focusLost

    /** Moves the window to the output the pointer is on (PICK-02). */
    function chooseScreen() {
        if (!placed) {
            return;
        }
        // qmllint disable missing-property
        const screens = Qt.application.screens;
        // qmllint enable missing-property
        for (let i = 0; i < screens.length; ++i) {
            if (screens[i].name === output) {
                overlay.screen = screens[i];
                return;
            }
        }
    }

    /**
     * Keeps a number in a range.
     *
     * @param {number} value
     * @param {number} low Wins when the range is empty.
     * @param {number} high
     * @returns {number} The nearest number in the range.
     */
    function clamp(value, low, high) {
        return Math.max(low, Math.min(value, high));
    }

    flags: Qt.FramelessWindowHint
    color: "transparent"
    // Where the layer shell does not apply (X11, offscreen), cover the screen the same way.
    width: Screen.width
    height: Screen.height
    onActiveChanged: {
        if (active) {
            wasActive = true;
        } else if (wasActive && visible) {
            focusLost();
        }
    }

    LayerShell.Window.layer: LayerShell.Window.LayerOverlay
    LayerShell.Window.anchors: LayerShell.Window.AnchorTop | LayerShell.Window.AnchorBottom | LayerShell.Window.AnchorLeft | LayerShell.Window.AnchorRight
    LayerShell.Window.exclusionZone: -1
    LayerShell.Window.keyboardInteractivity: LayerShell.Window.KeyboardInteractivityExclusive
    LayerShell.Window.wantsToBeOnActiveScreen: !placed
}
