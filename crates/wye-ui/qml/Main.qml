// The engine's root object. It has no window of its own: it creates each
// surface's root file on first use, keeps it (one of each, SET-04), and
// calls its `handle(action, key, argument)` for every D-Bus request the
// App object routes here (crates/wye-ui-model/src/route.rs has the table).
//
// Under `wye-ui --self-test` it instead feeds one surface the cases of its
// fixture (crates/wye-ui/fixtures/<surface>.json), one at a time so each
// renders, prints the pass line and exits. With `--snapshots` it also saves
// every visible window after each (crates/wye-ui/src/selftest/snapshot.rs).
import QtQuick
import dev.soldunov.wye.ui

QtObject {
    id: root

    // Set by `wye-ui --self-test-child` (src/qt_app.rs); empty otherwise.
    property string selfTestSurface
    property string selfTestCases
    property string selfTestPassLine
    // JSON array: each case's snapshot path prefix. Empty unless `--snapshots`.
    property string selfTestSnapshots
    property bool selfTestFailed: false

    // The run's cases, their snapshot prefixes (empty without `--snapshots`)
    // and the case being rendered.
    property var cases: []
    property var snapshotPrefixes: []
    property int caseIndex: 0
    // Whether the surface was shown before the current case, for `toggle`.
    property bool wasShown: false

    // The host is about to end: nothing new is shown. After `Windows1.Quit` it leaves once the writes are answered or
    // `quitDeadline` passes, after the user's Quit once the service answered.
    property bool quitting: false
    property double quitDeadline: 0
    // How long a service that does not answer can hold the quit back, in milliseconds.
    readonly property int quitPatience: 5000
    // KEY-50: when the user chose Quit (Settings' Ctrl+Q, the tray popup's item) with writes on their way; 0 otherwise.
    property double userQuitStart: 0
    property bool userQuitAlertOpen: false

    // Surface name to its root object.
    property var surfaces: ({})

    readonly property App app: App {
        onRouted: (surface, action, key, argument) => {
            if (root.deliver(surface, action, key, argument)) {
                root.app.acknowledge();
            }
        }
        onQuitRequested: root.quitApp()
        // KEY-50: unlike Qt.quit(), this asks no window to close: every write was answered or given up. The self-test
        // fails a run whose Settings window is still open here.
        onServiceQuit: {
            const failed = root.selfTestSurface !== "" && root.surfaces.settings?.visible;
            if (failed) {
                console.error("Settings is still open after the service quit");
            }
            Qt.exit(failed ? 1 : 0);
        }
    }

    // How long each case renders, popups and sheets included, before the next
    // one. Much shorter and a Settings page is dropped while Kirigami still
    // builds its toolbar, which it warns about. A snapshot waits longer, for
    // the picture to settle.
    readonly property Timer caseTimer: Timer {
        interval: root.selfTestSnapshots !== "" ? 700 : 500
        onTriggered: root.finishCase()
    }

    readonly property Timer quitTimer: Timer {
        interval: 20
        repeat: true
        onTriggered: root.settleQuit()
    }

    readonly property Timer userQuitTimer: Timer {
        interval: 100
        repeat: true
        onTriggered: root.userQuit()
    }

    // Made when needed: a window nobody sees has no place in the host's start.
    readonly property Component quitAlert: Component {
        WyeAlert {
            buttonText: qsTr("Quit")
            title: qsTr("Wye could not save every change")
        }
    }

    // KEY-50: the user chose Quit. The service quitting ends the writes of every surface that still talks to it, so it is
    // asked once they are answered, or after `quitPatience`; what was refused meanwhile is said first, and the service
    // is asked when that is answered.
    function userQuit() {
        if (quitting) {
            userQuitTimer.stop();
            userQuitStart = 0;
            return;
        }
        if (userQuitAlertOpen) {
            return;
        }
        const writers = Object.values(surfaces).filter(target => target.writesIdle !== undefined);
        if (userQuitStart === 0) {
            userQuitStart = Date.now();
            writers.forEach(target => target.beginQuit?.());
        }
        const idle = writers.every(target => target.writesIdle());
        if (!idle && Date.now() - userQuitStart < quitPatience) {
            userQuitTimer.start();
            return;
        }
        userQuitTimer.stop();
        userQuitStart = 0;
        const failures = writers.map(target => target.quitFailure()).filter(failure => failure !== "");
        if (!idle) {
            failures.unshift(qsTr("Wye could not confirm all changes before quitting."));
        }
        if (failures.length === 0) {
            quitService();
            return;
        }
        const alert = quitAlert.createObject(root, {
            "text": failures.join("\n\n")
        }) as WyeAlert;
        userQuitAlertOpen = true;
        alert.answered.connect(() => {
            userQuitAlertOpen = false;
            quitService();
        });
        alert.show();
    }

    // KEY-50: the last call of this host. A picker shown from now on could not be answered, so none is, and Settings
    // closes: an edit made now would be lost.
    function quitService() {
        quitting = true;
        app.quitService();
        surfaces.settings?.close();
    }

    // `Windows1.Quit`: the host leaves, once the changes the windows already show are saved (SET-06). Every window is
    // hidden at once, so nothing new is typed. Qt.quit() first sends every window a close request and gives up when
    // one refuses, so each surface that would ask about unsaved changes (SCR-10) is told to close without asking.
    function quitApp() {
        if (quitting) {
            return;
        }
        quitting = true;
        for (const target of Object.values(surfaces)) {
            if (target.beginQuit !== undefined) {
                target.beginQuit();
            }
            if (target.quitting !== undefined) {
                target.quitting = true;
            }
            if (target.visible !== undefined) {
                target.visible = false;
            }
        }
        quitDeadline = Date.now() + quitPatience;
        quitTimer.start();
        settleQuit();
    }

    // Quit once every surface's writes are answered, saying first what was refused or is still unconfirmed.
    function settleQuit() {
        const writers = Object.values(surfaces).filter(target => target.writesIdle !== undefined);
        const idle = writers.every(target => target.writesIdle());
        if (!idle && Date.now() < quitDeadline) {
            return;
        }
        quitTimer.stop();
        const failures = writers.map(target => target.quitFailure()).filter(failure => failure !== "");
        if (!idle) {
            failures.unshift(qsTr("Wye could not confirm all changes before quitting."));
        }
        if (failures.length === 0) {
            Qt.quit();
            return;
        }
        const alert = quitAlert.createObject(root, {
            "text": failures.join("\n\n")
        }) as WyeAlert;
        alert.answered.connect(() => Qt.callLater(Qt.quit));
        alert.show();
    }

    function surface(name) {
        const existing = surfaces[name];
        if (existing) {
            return existing;
        }
        const url = app.surfaceUrl(name);
        if (url === "") {
            console.error("unknown surface", name);
            return null;
        }
        const component = Qt.createComponent(url);
        if (component.status !== Component.Ready) {
            console.error("cannot load", url, component.errorString());
            return null;
        }
        const created = component.createObject(root);
        if (created === null) {
            console.error("cannot create", url);
            return null;
        }
        if (created.deliveryExpired !== undefined) {
            created.deliveryExpired = () => root.app.deliveryExpired();
        }
        if (created.userQuit !== undefined) {
            created.userQuit.connect(root.userQuit);
        }
        surfaces = Object.assign({}, surfaces, { [name]: created });
        return created;
    }

    // Hand one call to surface `name`. False while quitting, when it cannot be loaded or when its `handle` returned
    // false: nothing is shown for the call, and the service can ask another host.
    // A surface loaded for this call may have taken so long that the caller gave up or the service's deadline
    // passed (ADV-12, PICK-23); the service has asked another host by then, so it shows nothing.
    function deliver(name, action, key, argument) {
        const cold = surfaces[name] === undefined;
        const target = quitting ? null : surface(name);
        if (target === null || (cold && app.deliveryExpired())) {
            return false;
        }
        return target.handle(action, key, argument) !== false;
    }

    function runSelfTest() {
        cases = JSON.parse(selfTestCases);
        snapshotPrefixes = selfTestSnapshots !== "" ? JSON.parse(selfTestSnapshots) : [];
        deliverCase();
    }

    // Deliver the current case, or end the run after the last one.
    function deliverCase() {
        if (caseIndex >= cases.length) {
            finishSelfTest();
            return;
        }
        // The timer first and the case failed until it returns, so a case
        // that throws still ends and the run goes on (Qt.exit() is ignored
        // before the event loop runs, so even a failure waits for the timer).
        caseTimer.start();
        const failedBefore = selfTestFailed;
        selfTestFailed = true;
        const c = cases[caseIndex];
        wasShown = isShown();
        selfTestFailed = !deliver(selfTestSurface, c.action, c.key, c.argument) || failedBefore;
    }

    // Whether the surface under test has a visible root.
    function isShown() {
        const shown = surfaces[selfTestSurface];
        return Boolean(shown && shown.visible);
    }

    // What case `c` asked for and the surface does not do after rendering it,
    // or "". A surface with popups or sheets a case can ask for names a
    // missing one from its `selfTestUnmet(argument)`.
    function unmet(c) {
        const expected = c.action === "show" || (c.action === "toggle" && !wasShown);
        if (isShown() !== expected) {
            return expected ? "did not show" : "stayed shown";
        }
        const shown = surfaces[selfTestSurface];
        return expected && shown.selfTestUnmet !== undefined ? shown.selfTestUnmet(c.argument) : "";
    }

    // Check the current case after it rendered, save its snapshot and go on.
    function finishCase() {
        const problem = unmet(cases[caseIndex]);
        if (problem !== "") {
            console.error("case", caseIndex, selfTestSurface, problem);
            selfTestFailed = true;
        }
        if (snapshotPrefixes.length > 0 && app.saveSnapshots(snapshotPrefixes[caseIndex]) < 0) {
            selfTestFailed = true;
        }
        caseIndex += 1;
        deliverCase();
    }

    // A passed run ends as the user's Quit does. It has no service to ask, so it hangs unless a failed quit ends the host
    // too (KEY-50).
    function finishSelfTest() {
        if (selfTestFailed) {
            Qt.exit(1);
            return;
        }
        console.info(selfTestPassLine, selfTestSurface);
        userQuit();
    }

    Component.onCompleted: {
        if (selfTestSurface !== "") {
            runSelfTest();
        } else if (!app.attach()) {
            // Another App already receives the routes; nothing would reach
            // this one. Qt.exit() only works once the event loop runs.
            Qt.callLater(() => Qt.exit(1));
        }
    }
}
