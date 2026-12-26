# wye-ui

Wye's Qt/Kirigami UI host (design B): one resident process per session that owns
`dev.soldunov.wye.Ui`, serves `dev.soldunov.wye.PickerHost1` and `dev.soldunov.wye.Windows1`
for the service (`docs/dbus-api.md`, "UI host"), and shows every window in QML. It makes
no routing decisions; it asks the service over D-Bus. What the windows show and what a
control changes is in `crates/wye-ui-model`, which `wye-gtk` uses too; this crate draws it.

## Layout

| Path | What |
|------|------|
| `src/main.rs` | Start-up: single instance, then the Qt event loop. |
| `src/host.rs` | The D-Bus interfaces. They validate and turn each call into a `UiCommand` (`crates/wye-ui-model/src/route.rs`). |
| `src/outcome.rs` | Tracks pending D-Bus replies and drops expired deliveries on the Qt thread. |
| `src/dispatch.rs` | Hands routes from the D-Bus thread to the Qt thread, keeping early ones. |
| `src/service.rs` | The tokio runtime and `service::request`, the one way a backend calls the service. |
| `src/surface.rs` | The surfaces, their QML root files, and `SURFACES`, where D-Bus calls go. |
| `src/json_text.rs` | The model's rows as the JSON text QML parses. |
| `src/bridge/` | One `#[cxx_qt::bridge]` per surface or sheet, plus `app.rs`, `window_effects.rs` and the C++ `shim.rs`. |
| `cpp/wye_shim.{h,cpp}` | The only C++: `QApplication`, blur behind the picker's panel, xdg-activation tokens (KF6 WindowSystem). |
| `qml/Main.qml` | The engine's root: creates each surface on first use and calls its `handle()`. |
| `qml/<surface>/` | One directory per surface; `qml/components/` for shared pieces. |
| `fixtures/<surface>.json` | What `--self-test` feeds each surface. |

## Conventions for UI units

**Run everything in the dev shell.** It has Qt, KDE Frameworks, `QMAKE` pointing at the
merged Qt prefix cxx-qt needs, the wrapped `ld.lld`, `dbus-daemon`, `qmllint` and
`wye-qmllint`, and exports the QML import and plugin paths so `target/debug/wye-ui` runs.

```sh
nix develop -c cargo build -p wye-ui
nix develop -c cargo clippy -p wye-ui --all-targets --locked -- --deny warnings
nix develop -c cargo test -p wye-ui --locked
nix develop -c target/debug/wye-ui --self-test            # every surface, offscreen
nix develop -c target/debug/wye-ui --self-test picker     # one surface
nix develop -c wye-qmllint                                # after a build; any warning fails
nix develop -c target/debug/wye-ui settings rules         # a real window (needs a session bus)
```

**QML files.** `build.rs` adds every `qml/**/*.qml` and `*.js` to the module
`dev.soldunov.wye.ui`; nothing to register. Each file becomes a type named after its file
stem, so file names must be unique across all directories. Import the module with
`import dev.soldunov.wye.ui` to use the Rust types and the other files. Put files in your
surface's directory; shared ones go in `qml/components/`.

**Surface contract.** A surface root file (listed in `src/surface.rs`) is a window with a
function `handle(action, key, argument)`, called on the Qt thread. It returns `false` when it
shows nothing for the request, which fails the D-Bus call; anything else counts as shown. A
call whose caller stopped waiting before it reached the Qt thread is dropped. A surface with
popups or sheets a fixture can ask for may add `selfTestUnmet(argument)`, which names a
missing one or returns `""`:

| Surface | Calls |
|---------|-------|
| `picker` | `show` (key: request id, argument: `PickerRequest` JSON; replace what is shown, PICK-27), `close` (key: request id) |
| `tray-menu` | `toggle` (argument: `TrayMenu` JSON plus optional `placement`; shows the popup, or closes it when shown) |
| `settings` | `show` (key `settings`, argument a page; key `rule-editor`, argument a JSON prefill; key `test-rules`) |
| `script-editor`, `history`, `about`, `onboarding` | `show` (key: the window name, `first-run` for `onboarding`; argument: its argument) |

The script editor's argument is a scope (`global`, `rule:<id>`) or JSON
`{"scope": …, "ruleName": …}`; a caller that knows the rule's name (the rule editor) passes
it so the title needs no `GetConfig`. Its fixture cases add `"fixture"` with the script's
`source` and the `RunScript` answer (`crates/wye-ui-model/src/script_editor/opening.rs`). The window's
own keys: `reference` opens the Reference, `edit` types that text over the source (unsaved
changes), `confirmClose` then closes the window to show the question about them (SCR-10), and
`switchDuringSave` asks for the scope it names and saves under that question. The
shared editor session tracks pending answers and unread changes on disk. QML owns the
save, close and quit flow.

`Main.qml` keeps one instance of each surface (SET-04): `show` must show, raise and
activate the window it already has.

**Bridges.** A backend is a `#[cxx_qt::bridge]` in `src/bridge/<name>.rs` with a
`#[qml_element]` QObject. `build.rs` compiles every file there except `mod.rs`; a new file
also needs its `pub mod` line in `src/bridge/mod.rs` with the same `#[allow(unsafe_code,
clippy::unnecessary_box_returns, reason = …)]` as the others. The crate denies unsafe code
everywhere else. Keep logic that needs no Qt (models, merge patches, validation) in plain
modules next to it and test it there; a bridge file only converts types and calls it.

**Calling the service.** Implement `cxx_qt::Threading` for the QObject and use
`crate::service::request(self.qt_thread(), |proxy| async move { … }, |object, result| …)`:
the call runs on the D-Bus thread with a `Wye1Proxy`, and the result comes back on the Qt
thread. `bridge/about.rs` is the example. Never block the Qt thread on D-Bus.
A window that shows what the service holds does not poll: it calls
`crate::service::watch(self.qt_thread(), &["ConfigRevision", …], |object| …)` once, and the
callback runs on the Qt thread whenever one of those properties changes (the service emits
`PropertiesChanged` for every property), when the service restarts, and once as soon as the
subscription stands. `crate::service::follow` carries any other signal stream the same way
(`ScriptFileChanged` in `bridge/script_editor.rs`). Watch rules and uncached proxies come from
`crates/wye-ui-model/src/service.rs`. This host coalesces pending refreshes on its Qt queue
and keeps each restart callback. The model also classifies call failures. The bridge
publishes the QML kind and detail through `src/error_text.rs`.

**C++ shim.** `WindowEffects` (QML) wraps `cpp/wye_shim.cpp`:
`requestActivationToken(window, appId, serial)` returns false off Wayland, otherwise the signal
`activationTokenReady(serial, token)` follows (empty when refused). Links opened
from a window get their token through `requestLinkToken` (`src/about/link.rs`). Blur is the picker's own:
`PickerBackend.blurBehind(window, x, y, width, height, radius)` blurs the panel's rounded
rectangle and returns false when the compositor has no blur (draw the panel opaque then).

**Self-test.** Each surface has `fixtures/<surface>.json`:
`{"cases": [{"action": "show", "key": "…", "argument": <string or JSON>}]}`. A JSON
argument travels as its text, exactly as over D-Bus. The self-test runs each surface in a
child with `QT_QPA_PLATFORM=offscreen` and `QT_FORCE_STDERR_LOGGING=1`, delivers the cases
one at a time with a pause for each to render, and fails on a case the surface refuses, that
leaves it hidden when it should show (or shown after a `close` or a hiding `toggle`) or without
the popup it asks for, a non-zero exit, a missing pass line, or any Qt warning or error outside the
allow-list in
`src/selftest/log.rs` (each entry states why it is harmless). Add cases for every state
your surface can show; do not widen the allow-list for your own warnings. Unit tests in
`src/selftest/fixtures.rs` check that the fixtures decode as what the service sends. The keys only fixtures use (`fixture`, `scheme`, `sheet` and the rest of
`SELF_TEST_KEYS` in `crates/wye-ui-model/src/live_argument.rs`) are dropped from arguments that arrive over D-Bus or on
the command line: add a new one to that list.

The flake checks `qmllint` and `ui-selftest` run the same two gates in the Nix sandbox;
`ui-selftest` runs the installed, wrapped `wye-ui`.

**Quit.** `Windows1.Quit` hides every window and waits up to 5 s for the writes Settings, History
and first run still hold (`beginQuit`, `writesIdle`, `quitFailure` on a surface's root, `Main.qml`
`settleQuit`), then says what was refused before leaving. `Ctrl+Q` in Settings and Quit in
the tray popup (`userQuit`, KEY-50) wait the same way, then ask the service to quit and close
Settings; the host ends once that is answered or fails, and `--self-test` ends each surface
through it.

**Snapshots.** `wye-ui --self-test [SURFACE] --snapshots DIR` delivers the cases one at a time,
waits 700 ms for each to render, and saves every visible Quick window as
`DIR/<surface>-<NN>-<slug>.png` (a second or later window, such as a `Popup.Window`, as
`…-w<M>.png`); it prints each path. The slug is the action unless `show`, the key unless it is
the surface's name, then the argument (a page name, or the `page`, `sheet`, `scope` and
`scheme` of a JSON argument). The children add `QT_QUICK_BACKEND=software` (offscreen grabs need
it) and `QT_QPA_PLATFORMTHEME=kde` unless set, and put the dev shell's
`WYE_SNAPSHOT_QT_PLUGIN_PATH` (its own `plasma-integration`) first in `QT_PLUGIN_PATH`, so the
desktop's colour scheme, fonts, icons and Breeze style load from `kdeglobals`. Match the
session's scale with `QT_SCALE_FACTOR` (for example `1.5`). It is a dev tool, not a gate: Qt
warnings are ignored; only a failed case, a crash or a timeout fails it. There is no window
frame or shadow, and a transparent window (picker, tray menu) keeps its alpha.

```sh
nix develop -c target/debug/wye-ui --self-test settings --snapshots /tmp/wye-shots
```

## Settings window

`qml/settings/SettingsWindow.qml` shows one page (`<Name>Page.qml`, a `WyePage`) at a time;
sheets a page opens go in its `overlays` and open lazily from a `Loader`. Everything a page
reads or writes goes through the `SettingsBackend` singleton (`src/bridge/settings.rs`, logic in
`crates/wye-ui-model/src/settings/`): configuration, status, targets and services as JSON properties; one invokable
per kind of change (`setValue`, `setTarget`, `setServiceTarget`, `setModifiers`, `applyPatch`,
`shownToggle` …) that shows the change at once and saves it as a merge patch. The changes go
through `Edits` (`crates/wye-ui-model/src/edits.rs`, described in `docs/architecture.md`),
which takes a refused one back at once. A query invokable (`targetMenu`,
`shownRows`) is called in a binding that reads `SettingsBackend.generation` first, so it runs
again when the data changes. Components with a `path` save themselves; bind their value with
`page.value("general.tray-icon", default)`.

The building blocks are in `qml/components/`, each with its API at the top of its file:
`WyePage`, `WyeGroupCard` (BLK-01), `WyeRow` (BLK-02), `WyeSwitchRow` (BLK-03),
`WyeTargetRow` (BLK-04, TGT), `WyeButtonRow` (BLK-05), `WyeRadioRow`
(BLK-06), `WyeChoiceRow`, `WyeHelpButton` (BLK-08), `WyeCallout`
(BLK-09), `WyeSheet` (BLK-11), `WyeSection` (BLK-14), `WyeHairline` (the line between a card's rows, BLK-01),
`WyeChecklist` (BLK-15), `WyeShortcutRecorder` and `WyeShortcutChips` (BLK-16), `WyeLinkText` (BLK-17),
`WyeModifierChooser` + `WyeModifierRow` (BLK-18), `WyeAppChooser` (DLG-APP),
`WyeGlobalShortcutRow` (ADV-05 to ADV-07), `WyeCopyButton`, `WyeConfirmDialog`,
`WyePopupTracker` (SET-07), `WyeSourceBox` (the tester's and script editor's source popup),
`WyeAlert` (a failure reported in a window of its own), `WyeOverlayWindow` (the layer-shell window of the
picker and the tray popup), `WyeArgument` (reads the self-test argument of a window that takes no other).

Properties that are easy to miss: `WyeRow.leadingIcon` (an icon before the title) with
`leadingIconColor` (tints a symbolic one; the General page's status uses a plain check or
warning glyph, never a box that could pass for a checkbox); `WyeButtonRow.buttonHighlighted`
(a default button, `Accessible.defaultButton`, which the desktop style draws in the accent colour: the row's
suggested action); `WyeSheet.primaryIcon` / `secondaryIcon` /
`tertiaryText` / `tertiaryTriggered()` (the buttons' icons, and an optional third
button after the secondary); `WyeConfirmDialog.confirmIcon`;
`WyeShortcutRecorder.emptyText` (what it reads while unset); `WyeTargetRow.popup()` (open the
menu from code), `WyeSheet.bodyEnabled` (freezes the body while its save is out; the sheet's
`objectName` is the fixture name the self-test looks for) and `WyeTargetRow.controlWidth` (a fixed combo width, to line up with a neighbouring field). The script editor's
`ScriptUnsavedDialog` (SCR-10) is a `WyeSheet` with Save, Discard and Cancel.

**Popups.** Every popup, menu or sheet in the window is counted through a `WyePopupTracker`
placed inside its owner (`popup: combo.popup`, or the sheet itself), never by calling
`SettingsBackend.popupOpened` / `popupClosed` or `popupSettling` / `popupSettled` from the
component. The tracker follows the popup's `visible` and `opened`, so the counts stay right when a
popup closes during its enter transition or is destroyed during its exit one.
`SettingsBackend.popups` (more than 0: Escape closes the popup, not the window, SET-07) and
`SettingsBackend.settling` (a help popover opens only at 0, BLK-08) are what QML reads.

`fixtures/settings.json` feeds the window with `key: "settings"` and an `argument` that is a
page name or an object `{page, fixture, scheme, sheet}`. `fixture` is what the service would
have returned (`crates/wye-ui-model/src/settings/fixture.rs`); a later fixture changes only the parts it names.
Every change then stays local. Add a case for each state a page can show.

The Picker, Extras and Advanced pages and their sheets (`PickerKeysSheet`, `ExpansionSheet`) use
these. Their rules are plain Rust in `crates/wye-ui-model/src/settings/`: `keys` (KEY-21 clashes, the patch that
resolves them), `shortcuts` (global shortcut rows, with the KEY-41 command hints when
`GetShortcuts` fails or reports no mechanism), `expansion` (DLG-EXP rows, domain validation).
The invokables that call the service for them are declared in `bridge/settings.rs` and
implemented in `src/settings/pages.rs`. A fixture may carry `shortcuts` and `expansion` (what
`GetShortcuts` and `GetExpansionCatalogue` return) and a `sheet` name (`shown-browsers`,
`app-chooser`, `picker-keys`, `expansion`, `history-confirm`) that opens on its page.

## Rules, History, About and first run

The **Rules page** (`qml/settings/RulesPage.qml`, sheets in `qml/rules/`) keeps its rules in plain
Rust under `crates/wye-ui-model/src/rules/` (`list` rows and summaries, `ops`
move/toggle/delete/undo as merge patches, `draft` the editor's draft and its validity, `origin`
the rule an editor opened, `tester` the rule tester's trace view); import and export are in
`src/rules/files.rs`. `RulesBackend` (`bridge/rules.rs`) and `TesterBackend` (`bridge/tester.rs`)
only convert types. `ShowWindow("rule-editor" | "test-rules")` reaches the page through
`RulesBackend.request`, so the picker's "Create Rule…" (PICK-31) and the history's both prefill the
editor. The editor stays open, its body frozen, until its save is answered
(`SettingsBackend.applyTracked`, then `saveFinished`), and saves or deletes its rule only while that
rule is unchanged (RUL-20, RUL-28). The list behind it changes as soon as Save is pressed, which
the editor does not take for a change made elsewhere. A deletion goes out the same way, and Undo is offered
once the service saved it (RUL-06).
`fixtures/rules.json` and `fixtures/tester.json` feed the `settings` surface.

**History** (`qml/history/`, `HistoryBackend`), **About** (`qml/about/`, `src/about/`,
`AboutBackend`) and **first run** (`qml/onboarding/`, `OnboardingBackend`, shown with `ShowWindow("first-run", …)`) each have their own window and
fixture file. History reloads when `HistoryRevision` moves. The
first-run pages are created up front in a hidden item and pushed on the page stack as items:
pushing a Component or URL makes Kirigami create them without a parent, which Qt warns about.
The About page is built from `WyeGroupCard`: FormCards placed straight into a `ScrollablePage`
never settled their width under Qt 6.11 (the layout polish loop did not end).
