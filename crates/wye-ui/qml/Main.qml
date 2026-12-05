// The engine's root object. It has no window of its own: it creates each
// surface's root file on first use, keeps it (one of each, SET-04), and
// calls its `handle(action, key, argument)` for every D-Bus request the
// App object routes here (crates/wye-ui/src/route.rs has the table).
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

    // Surface name to its root object.
    property var surfaces: ({})

    readonly property App app: App {
        onRouted: (surface, action, key, argument) => {
            if (root.deliver(surface, action, key, argument)) {
                root.app.acknowledge();
            }
        }
        onQuitRequested: root.quitApp()
    }

    // How long each case renders, popups and sheets included, before the next
    // one. Much shorter and a Settings page is dropped while Kirigami still
    // builds its toolbar, which it warns about. A snapshot waits longer, for
    // the picture to settle.
    readonly property Timer caseTimer: Timer {
        interval: root.selfTestSnapshots !== "" ? 700 : 500
        onTriggered: root.finishCase()
    }

    // The service is quitting (TRAY-17), so nothing can be saved any more.
    // Qt.quit() first sends every window a close request and gives up when one
    // refuses, so each surface that would ask about unsaved changes (SCR-10)
    // is told to close without asking first.
    function quitApp() {
        for (const name in surfaces) {
            if (surfaces[name].quitting !== undefined) {
                surfaces[name].quitting = true;
            }
        }
        Qt.quit();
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
        surfaces = Object.assign({}, surfaces, { [name]: created });
        return created;
    }

    // Hand one call to surface `name`. False when it cannot be loaded or its
    // `handle` returned false: it refused the call and shows nothing for it.
    function deliver(name, action, key, argument) {
        const target = surface(name);
        if (target === null) {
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

    function finishSelfTest() {
        if (selfTestFailed) {
            Qt.exit(1);
            return;
        }
        console.info(selfTestPassLine, selfTestSurface);
        Qt.exit(0);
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
