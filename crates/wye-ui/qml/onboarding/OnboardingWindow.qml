// First run (18-onboarding.md, ONB-01 to ONB-06): a small window that walks through what Wye needs before it is useful:
// welcome, make Wye the default browser, choose browsers, launch at login, and the optional browser extension. Back on every
// step after the first, progress dots at the bottom, and closing the window early counts as done. It opens on first start and
// later from the tray's "Set Up Wye…". Surface contract (crates/wye-ui-model/src/route.rs):
//   handle("show", "first-run", argument)  open the one window (SET-04) at the welcome step, or raise it as it is
// Under `wye-ui --self-test` the argument is a JSON object: {fixture, scheme, step, desktop} (fixtures/onboarding.json).
// The data is `OnboardingBackend` (crates/wye-ui/src/bridge/onboarding.rs).
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import dev.soldunov.wye.ui

Kirigami.ApplicationWindow {
    id: window

    // The `window` and `argument` of the last ShowWindow.
    property string windowName
    property string argument
    readonly property var view: OnboardingBackend.viewJson === "" ? ({}) : JSON.parse(OnboardingBackend.viewJson)
    // Wye is quitting (Main.qml `quitApp`): closing the window then is not the user ending the walk-through.
    property bool quitting: false
    property int refusalsAtQuit: 0
    // The steps in order (ONB-01 to ONB-05); the page stack holds the pages up to the current one.
    readonly property var stepPages: [welcomePage, defaultPage, browsersPage, integrationPage, extensionPage]

    function parseArgument(text) {
        if (!text.startsWith("{")) {
            return {};
        }
        try {
            return JSON.parse(text);
        } catch (error) {
            console.warn("first-run: the argument is not JSON:", error);
            return {};
        }
    }

    // Push or pop pages until the stack ends at step `index` (ONB-06).
    function showStep(index) {
        while (pageStack.depth > index + 1) {
            pageStack.pop();
        }
        while (pageStack.depth < index + 1) {
            pageStack.push(window.stepPages[pageStack.depth]);
        }
    }

    // Quitting waits for these (Main.qml `settleQuit`): whether every choice is answered, and the refusal not yet seen.
    function writesIdle() {
        return OnboardingBackend.writesIdle();
    }

    /**
     * Records the refusals made so far when a quit starts, so `quitFailure` reports only one made after it.
     */
    function beginQuit() {
        refusalsAtQuit = OnboardingBackend.refusals;
    }

    /**
     * Gives the reason of a choice the service refused since `beginQuit`, or "" when there is none or the user has
     * seen it.
     *
     * @returns {string} The refusal's text, or "".
     */
    function quitFailure() {
        return OnboardingBackend.refused && OnboardingBackend.refusals > refusalsAtQuit ? errors.describe(OnboardingBackend.errorKind, OnboardingBackend.error) : "";
    }

    // The surface contract's entry: `action` other than "show" is ignored, `key` names the window, and `argument` is
    // empty or, under the self-test, the JSON described above. Opening the window starts at the welcome step (ONB-01),
    // as does a fixture; a request while it is on screen raises it and keeps the user's step (SET-04).
    function handle(action, key, argument) {
        if (action !== "show") {
            return;
        }
        windowName = key;
        window.argument = argument;
        const request = parseArgument(argument);
        if (request.fixture !== undefined) {
            if (!OnboardingBackend.loadFixture(JSON.stringify(request.fixture), request.desktop ?? "")) {
                console.error("first-run: the fixture is not valid service data");
            }
        }
        if (request.scheme !== undefined) {
            Application.styleHints.colorScheme = request.scheme === "dark" ? Qt.Dark : Qt.Light;
        }
        if (!window.visible || request.fixture !== undefined) {
            OnboardingBackend.restart();
        }
        if (request.step !== undefined) {
            OnboardingBackend.go(request.step);
        }
        window.showStep(OnboardingBackend.step);
        show();
        raise();
        requestActivate();
    }

    title: qsTr("Welcome to Wye")
    minimumWidth: Kirigami.Units.gridUnit * 24
    minimumHeight: Kirigami.Units.gridUnit * 22
    width: Kirigami.Units.gridUnit * 30
    height: Kirigami.Units.gridUnit * 26

    // A step at a time, moved by the buttons only.
    pageStack.globalToolBar.style: Kirigami.ApplicationHeaderStyle.None
    pageStack.columnView.columnResizeMode: Kirigami.ColumnView.SingleColumn
    pageStack.columnView.interactive: false
    pageStack.initialPage: welcomePage

    pageStack.enabled: !OnboardingBackend.finishing

    // ONB-06: closing early counts as done; the General page keeps showing the default-browser state.
    onClosing: if (!window.quitting) {
        OnboardingBackend.closeEarly();
    }

    Connections {
        function onFinished() {
            if (window.visible) {
                window.close();
            }
        }

        function onClosedFailure(kind, detail) {
            failureAlert.text = errors.describe(kind, detail);
            failureAlert.show();
        }

        target: OnboardingBackend
    }

    WyeAlert {
        id: failureAlert

        buttonText: qsTr("OK")
        title: qsTr("A first-run change failed")
    }

    WyeErrorText {
        id: errors
    }

    Connections {
        function onStepChanged() {
            window.showStep(OnboardingBackend.step);
        }

        target: OnboardingBackend
    }

    // The message bar sits above the buttons, so every step shows why Done stayed open (ONB-05).
    footer: ColumnLayout {
        enabled: !OnboardingBackend.finishing
        spacing: 0

        Kirigami.InlineMessage {
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.smallSpacing
            showCloseButton: true
            text: errors.describe(OnboardingBackend.errorKind, OnboardingBackend.error)
            type: Kirigami.MessageType.Error
            visible: OnboardingBackend.errorKind !== "" || OnboardingBackend.error !== ""

            // The close button sets `visible` outright, which ends the binding: put it back, or the next error would
            // never show (ONB-03). Closing the window hides it too, which is not the user dismissing it.
            onVisibleChanged: if (!visible && window.visible && !window.quitting) {
                OnboardingBackend.clearError();
                visible = Qt.binding(() => OnboardingBackend.errorKind !== "" || OnboardingBackend.error !== "");
            }
        }

        OnboardingFooter {
            Layout.fillWidth: true
            view: window.view

            onBackRequested: OnboardingBackend.back()
            onNextRequested: OnboardingBackend.next()
            onSkipRequested: OnboardingBackend.skipDefault()
        }
    }

    // The step pages exist from the start, parked in a hidden item until the page stack takes them: pushing a Component
    // or a URL makes the stack create the page without a parent, which Qt warns about.
    Item {
        visible: false

        OnboardingWelcome {
            id: welcomePage
        }

        OnboardingDefault {
            id: defaultPage
        }

        OnboardingBrowsers {
            id: browsersPage
        }

        OnboardingIntegration {
            id: integrationPage
        }

        OnboardingExtension {
            id: extensionPage
        }
    }
}
