# D-Bus API

The Wye service (`wye service`) owns the session-bus name `dev.soldunov.wye` and exports
one object. Every frontend talks to it only through this API: the UI host `wye-ui`, the
StatusNotifierItem tray inside the service, the `wye` CLI, the browser extension's
native-messaging host, and the GNOME Shell extension.

- Bus name: `dev.soldunov.wye`
- Object path: `/dev/soldunov/wye`
- Interfaces: `dev.soldunov.wye1` (public), `org.freedesktop.Application` (desktop
  activation), `dev.soldunov.wye.KWin1` (internal)

The name is D-Bus activatable (`share/dbus-1/services/dev.soldunov.wye.service`, with
`SystemdService=wye.service`), so any call starts the service when it is not running.
Only one service runs per session: it requests the name with `DoNotQueue` and exits with
status 75 when the name is taken; `wye.service` lists 75 in `RestartPreventExitStatus=`.
The service also stops when it loses the name or the bus connection; the next call
starts a new one. `wye service --activate` only calls `StartServiceByName` and exits (the
XDG autostart entry uses it, GEN-01).

The names, error names, JSON payload types and zbus proxies are in the `wye-api` crate
(`crates/wye-api`). Code should use those rather than repeating strings.

## Conventions

- Structured data travels as JSON in an `s` value. Keys are camelCase. The schema of
  each payload is the serde type named below (`wye_api::…`). Fields that are absent
  take their defaults, so a client may ignore keys it does not know.
- A **target** in JSON has the configuration's shape: `{"picker": true}`,
  `{"default": true}`, `{"app": "firefox.desktop"}`, `{"private": "firefox.desktop"}`,
  `{"profile": {"app": "google-chrome.desktop", "id": "Profile 1"}}`,
  `{"custom": "…"}` (`wye_api::TargetSpec`). A `target` string argument is that JSON.
- Every property emits `org.freedesktop.DBus.Properties.PropertiesChanged` with its new
  value when it changes.
- An `a{sv}` argument may omit any key.

## Errors

| Name | Meaning |
|------|---------|
| `org.freedesktop.DBus.Error.InvalidArgs` | The caller sent something the service refuses. The message lists every problem. |
| `org.freedesktop.DBus.Error.Failed` | The service could not do it (a failed write, an internal error). |
| `dev.soldunov.wye.Error.ReadOnly` | The configuration file cannot be written, for example a read-only file from home-manager. |
| `dev.soldunov.wye.Error.Conflict` | `base_revision` is stale: the configuration changed since the caller read it. Reload and re-apply. |
| `dev.soldunov.wye.Error.NotLossless` | Saving would drop values the configuration file contains. |
| `dev.soldunov.wye.Error.NotFound` | The thing asked for does not exist: a history entry, a URL on the clipboard, a pending picker request. |
| `dev.soldunov.wye.Error.Unavailable` | This session cannot do it (no portal, no clipboard protocol). |
| `dev.soldunov.wye.Error.ScriptSyntax` | A script does not compile. The message is `line:column: text` (SCR-07). |
| `dev.soldunov.wye.Error.NotImplemented` | Reserved legacy Wye error. Missing D-Bus methods return `org.freedesktop.DBus.Error.UnknownMethod`. |

## Interface `org.freedesktop.Application`

Launchers call this for `DBusActivatable=true` (DEF-04). `platform_data` may carry
`activation-token` (Wayland) and `desktop-startup-id` (X11); the service hands them to
the app it launches (LAUNCH-03).

| Signature | Description |
|-----------|-------------|
| `Activate(a{sv} platform_data) → ()` | Started without a link: the first-run window when onboarding is not done, else Settings when the tray icon is hidden or no tray exists (TRAY-05), else nothing. Until onboarding state and the tray exist, Settings always opens. A UI host that cannot be reached is logged; the call still succeeds. |
| `Open(as uris, a{sv} platform_data) → ()` | Each URI enters the pipeline as a handler link (IN-01). Source-app detection starts at the caller's PID (`GetConnectionCredentials`), skipping openers such as `kde-open` and `xdg-open` up the parent chain; when the caller is `xdg-desktop-portal`, the focused window is used instead; a chain that names no app leaves the source unknown. Every URI is tried; the first error is returned. |
| `ActivateAction(s action_name, av parameter, a{sv} platform_data) → ()` | Desktop actions: `settings`, `clipboard`, `clipboard-alternative`, `menu`, `setup`, `history`, `test-rules`, `about`, `quit` (`wye_api::actions::ApplicationAction`). |

## Interface `dev.soldunov.wye1`

### Properties

All read-only.

| Name | Type | Contents |
|------|------|----------|
| `Version` | `s` | Package version. |
| `Tray` | `s` | JSON `wye_api::tray::TrayMenu`: the icon (`{"kind": "app"}` for `dev.soldunov.wye-symbolic`, `{"kind": "picker"}` for the picker glyph `dev.soldunov.wye-picker-symbolic`, or `{"kind": "theme", "name": …}` for the primary browser's icon; TRAY-02, GEN-02), `overlay` (`"warning"` or absent), `visible`, `openModifiers` (modifier names, `Ctrl` and `Shift`: while one is held, choosing a `radio` item opens it instead of selecting it, TRAY-20), and `items` in order, each with `id`, `kind` (`action`, `header`, `radio`, `separator`, `submenu`), `label`, `icon`, `shortcut` (as shown: `P`, `1`, `Ctrl+,`), `chord` (the same keys for a host to match, as a stored binding of KEY-03: `p`, `1`, `Ctrl+comma`; absent without a shortcut), `enabled`, `checked`, `children`. Changes with the configuration, the installed apps, the default-browser registration and the history. The SNI tray, the `wye-ui` popup and any external tray host render it as-is (01-tray-menu.md). |
| `Status` | `s` | JSON `wye_api::status::Status`: `defaultBrowser` (`isDefault`: `mimeapps.list` gives Wye both `http` and `https` and Plasma's own setting names no other app; `current`, `previous`, `keptCurrent`), `config` (`path`, `writable`, `lossless`, `warnings`, `error`), `capabilities` (`heldKeys`, `pointer`, `sourceAppFallbacks`, `clipboardRead`, `clipboardWatch`, `clipboardWrite`, `globalShortcuts`, `lockDetection`: the mechanism in use or `null`; `layerShell`: `true` while the held-key probe runs as a `zwlr_layer_shell_v1` surface, which proves the compositor offers layer shell; `false` otherwise, including when `advanced.held-keys` is `off`; `heldKeys` is `null` while it is `off`), `locked`, `loginManaged` (`true` when `WYE_LOGIN_MANAGED` is `on` or `off`, `1` counting as `on`: login start is managed outside Wye; the autostart entry is never written, and a stale one Wye wrote is removed), `loginManagedOn` (`true` when that outside configuration starts Wye at login), `uiState` (`onboardingDone`, `dismissedCallouts`, `lastPage`, `helpArrowSeen`). Also announced when the session integrations change (the probes detected after start). |
| `ConfigRevision` | `t` | An opaque revision that increases on each applied change or reload that changes the configuration. The service draws its first revision from 1 through 2^52 independently of wall time. A new owner may start at a lower revision, so forget cached revisions when the bus name changes owner. Pass back the revision from `GetConfig` to check a write. Zero is reserved for "skip the check" in `UpdateConfig`. |
| `HistoryRevision` | `t` | Bumps on every history change. Starts at 1. |
| `InventoryRevision` | `t` | Bumps when installed apps or browser profiles change (DISC-02). Starts at 1 after the first scan. |

When the clipboard falls back to Klipper, `Status.capabilities.clipboardWatch` is `null`.
Explicit clipboard reads and writes remain available. Klipper reports clipboard history,
which can omit the active selection (EXT-12).

### Methods

| Signature | Description |
|-----------|-------------|
| `OpenLink(s url, a{sv} context) → ()` | Route one link (IN-01, IN-05, IN-07). Context keys below. Returns once the link is decided, not after the picker closes. For a Picker decision the request is made pending and `ShowPicker` goes to the UI host in the background; the round trip (`PickerChose`, `PickerCancelled` or `PickerAction`) continues after the call has returned, a launch failure after the choice is reported by notification, and when the UI cannot show the picker the service closes it there and opens the link through the stand-in. Links keep the order they arrived in: one that finishes routing after a newer one took the picker is dropped (PICK-27). A screen that locked during routing sends the link to the alternative browser when PKS-05 is on (PIPE-12). `InvalidArgs` when the link is rejected (PIPE-02) or a context value is malformed; for a rejected link the service also notifies. `Failed` when the target cannot be started; the service notifies with buttons offering up to three other available targets (LAUNCH-07). A link that needs the picker while the screen is locked is held and returns at once; it opens when the screen unlocks, and a newer held link replaces it (PKS-07). |
| `OpenClipboard(b alternative) → ()` | Route the URL on the clipboard (IN-02 to IN-04). `NotFound` when the clipboard holds no URL. |
| `ClipboardHasUrl() → b` | Whether the clipboard holds a URL; tray hosts call it before opening the menu (TRAY-10). |
| `TestLink(s url, a{sv} context) → s` | How the link would be routed, without opening it (IN-08, DLG-TST). Context also takes `skip-network` (`b`). JSON `wye_api::trace::LinkTrace`: `steps` (`kind`, `text`, `url`), `decision` (`open`, `picker`, `rejected`), `rejected`, `target`, `targetName`, `options`, `finalUrl`, `ruleIndex`. |
| `PreviewPicker() → ()` | Show the picker with a sample link; choosing opens nothing (IN-06, PKS-06). `Unavailable` when the UI host cannot be reached. |
| `PickerChose(s request_id, s target, a{sv} options) → ()` | The picker's choice (PIPE-13). Only the connection `ShowPicker` was sent to may call this, `PickerCancelled` or `PickerAction`. `target` is the chosen target in configuration JSON (`{"app": …}`, `{"private": …}`, `{"profile": {…}}`, `{"custom": …}`). Options: `private` `b` (turns `{"app"}` into its private target, KEY-13), `background` `b` (PICK-32), `new-window` `b` (PICK-33), `activation-token` `s` (from the picker's own input event, PICK-29; dropped for a background launch). Accepts any target the request showed (tiles and Open In), in any form the picker can produce: plain, or a browser's private target (`{"private": …}`) when the tile supports private windows (KEY-13). The target is checked after `private` applies, so `private` on a target without private windows is refused too. Any other target, or an option of the wrong type, is `InvalidArgs`; the request stays pending. `NotFound` when `request_id` is not the pending request (answered, or superseded, PICK-27) or the caller is another connection. A preview request opens nothing. |
| `PickerCancelled(s request_id) → ()` | The picker closed without a choice; the link is dropped (PICK-23). `NotFound` for a request that is not pending for the caller. |
| `PickerAction(s request_id, s action) → ()` | Ends the request without opening the link. `copy-link` writes the link to the clipboard (KEY-22); `create-rule` opens the rule editor through `Windows1.ShowWindow("rule-editor", prefill)` with the prefill `{"domain": <host>, "sourceApp": <desktop ID or null>}` (PICK-31). `NotFound` for a request that is not pending for the caller. |
| `GetConfig() → (s config, t revision)` | The whole configuration as JSON, same shape as `config.toml`. |
| `UpdateConfig(s merge_patch, t base_revision) → t` | Apply an RFC 7386 JSON merge patch (arrays replace) and save; returns the new revision (SET-06). `base_revision = 0` skips the check. The file is re-read under the write lock; when it changed on disk since the last read, a non-zero `base_revision` gets `Conflict` (reload and retry), while 0 patches the file as it is now. Errors: `ReadOnly`, `Conflict`, `NotLossless`, `InvalidArgs` (lists every problem). A patch that sets a key the configuration does not have gets `InvalidArgs`; a `null` for such a key removes nothing and is accepted. |
| `SetPrimary(s target) → ()` | Set the primary browser (TRAY-11). |
| `GetDefaults(s section) → s` | Default values of one section as JSON, for "Reset to Defaults" (KEY-04): `picker.keys`, `shortcuts`, … |
| `GetTargets() → s` | JSON `wye_api::targets::TargetInventory`: every target with `target`, `kind`, `name`, `shortName` (TRAY-12), `icon`, `badge` (`{"image"}` or `{"initial", "color"}`, DISC-08), `browser`, `capabilities` (`private`, `newWindow`, `background`), `packaging`, `missing` (APP-10). It also lists the custom apps and the missing targets the configuration names, so it changes with `ConfigRevision` as well as `InventoryRevision`: read it again when either moves. TGT-02 to TGT-07, SHOWN-02, PICK-06. |
| `GetApps(b all) → s` | JSON `wye_api::apps::AppList` for the app chooser (DLG-APP): `apps` (browsers only unless `all`) with `id`, `name`, `genericName`, `keywords`, `icon`, `packaging`, `isBrowser`, `desktopFile` (the file the entry was read from, absent when its path is not UTF-8; "Browse…" takes a `.desktop` file only when it is one of these, with links resolved, DLG-APP-04); and `recentSources`. |
| `GetServices() → s` | JSON `wye_api::services::ServiceList`: the web app catalogue, each service with `id`, `name`, `icon`, `installedApps` (every installed own app as `{id, name, icon}`: the catalogue's desktop IDs first, then the apps named after the service, APP-05, APP-12), `installedApp` (the first of them, kept for older readers) and `target`, its current mapping (APP-03). |
| `GetExpansionCatalogue() → s` | JSON `wye_api::expansion::ExpansionCatalogue`: `wrappers` and `shortLinks`, each with `enabled`. Each short link has a `shipped` flag. Older services omit it (DLG-EXP-02). |
| `Rescan() → ()` | Rediscover apps and profiles now (TRAY-15, BRW-06). |
| `MakeDefault() → ()` | Make Wye the default browser (DEF-02): `mimeapps.list` (the HTML types too while DEF-07 is on), and Plasma's `kdeglobals` on KDE. What it replaces is recorded first, so a call that fails or is cut short can still be undone (DEF-05). `ReadOnly` when `mimeapps.list`, or a `kdeglobals` that names another browser, is managed elsewhere (a symlink or read-only file, for example home-manager's `xdg.mimeApps`); the default browser stays as it was. `Failed` when Wye's desktop entry is not installed, the state file cannot be read or saved, or a file cannot be written. A `kdeglobals` that cannot be changed but names no other app is only logged. |
| `StopBeingDefault() → ()` | Give back what Wye still holds (DEF-05), leaving what the user changed since. In `mimeapps.list` Wye leaves the web types, the HTML types and its HTML associations; the apps listed after it, here or in lower files, take over again, and the remembered previous browser fills in where a web type would otherwise stay on Wye or have none. Plasma's setting, when it names Wye, gets its previous value, whatever desktop the session runs. Nothing changes when Wye holds none of these. `NotFound` when a web type would be left without a browser and neither the remembered browser nor a listed one can take it. `Failed` when the remembered browser would send links back to Wye (DEF-06) or a file cannot be read or written. `ReadOnly` as for `MakeDefault`. The remembered values are kept until a call succeeds. |
| `KeepCurrentDefault() → ()` | Keep another default browser and stop asking (ONB-10, ONB-11). |
| `ExportRules() → s` | Rules and their scripts as TOML (RUL-02). |
| `ImportRules(s text) → u` | Append rules from that TOML; returns how many (RUL-02). |
| `GetScript(s scope) → s` | A script's source. Scope `global` or `rule:<id>` (letters, digits, `-`, `_`). A missing or empty file answers the template (SCR-03). The files are `transform.js` and `rules/<id>.js` next to `config.toml`. |
| `SetScript(s scope, s source) → ()` | Save a script atomically. `ScriptSyntax` when it does not compile (SCR-07); runtime errors do not block saving. |
| `ScriptExists(s scope) → b` | Whether the script's file exists and holds more than whitespace. Settings open the editor when a transform is turned on for a script that does not (SCR-09). |
| `RunScript(s source, s url, a{sv} context) → s` | Test-run a script (SCR-04). JSON `wye_api::scripts::ScriptRun`: `ok`, `url`, `changed` (`[[start, end]]`), `error`, `line`, `compileError` (the script does not compile, so `SetScript` would refuse it, SCR-07), `micros`, `logs`. A failing script is an answer with `ok: false`; `url` is absent when the script kept the link. Context also takes `rule` (`s`), the name `context.rule` shows. `InvalidArgs` when `url` is not a link. |
| `GetHistory() → s` | JSON `wye_api::history::History`: `enabled` and `entries`, newest first, each with `id`, `time`, `originalUrl`, `finalUrl`, `entry`, `source`, `sourceName`, `target`, `targetName`, `targetIcon` (icon name or path of the target's app, for a target `GetTargets` does not list; may be absent), `reason`, `cleaned`, `expanded` (DLG-HIS). |
| `ClearHistory() → ()` | Forget every entry (DLG-HIS-01, ADV-09). |
| `DeleteHistoryEntry(t id) → ()` | Forget one entry (DLG-HIS-03). `NotFound` for an unknown ID. |
| `ReopenHistoryEntry(t id, s how) → ()` | Open an entry again: `picker` or `same-target` (DLG-HIS-03, TRAY-15). |
| `GetShortcuts() → s` | JSON `wye_api::shortcuts::Shortcuts`: `mechanism` (`portal`, `x11`, `none`) and `bindings`, one per action (`toggle-menu`, `clipboard-primary`, `clipboard-alternative`) with `action`, `description`, `trigger` (as the mechanism reports it, for example the portal's trigger description; absent when unbound) and `command` (`wye menu`, `wye clipboard`, `wye clipboard --alternative`, to bind by hand, KEY-41) (KEY-40). |
| `SetShortcut(s action, s binding) → ()` | Save `binding` (KEY-03 form, any spelling such as `Ctrl+Alt+w`) as `[shortcuts]` `toggle-menu`, `clipboard-primary` or `clipboard-alternative` and bind it. An empty binding clears it (ADV-05 to ADV-07). The portal binds every action again on a new session. A trigger the user chose in the desktop's settings stays. Read `GetShortcuts` for what is bound. `InvalidArgs` for an unknown action or binding, `Unavailable` without a mechanism, and `UpdateConfig`'s errors. After 20 s without an answer, the request continues in the background. A newer portal request supersedes the whole pending batch. On refusal or timeout, Wye restores the last accepted preferences for the affected actions if their provisional values are still saved. Editing `[shortcuts]` by hand or through `UpdateConfig` takes effect when the service next starts. |
| `ConfigureShortcuts() → ()` | Open the mechanism's own dialog (KEY-40 "Change…"): the portal's `ConfigureShortcuts` (portal version 2). `Unavailable` without a mechanism or when the portal has none. |
| `UpdateUiState(s merge_patch) → ()` | Merge patch of `uiState` in `Status`: dismissed callouts (BLK-09), last page (SET-08), help arrow (RUL-19), onboarding done (ONB-06). |
| `ShowWindow(s window, s argument) → ()` | Open a window in the UI host: `settings` (argument: page), `first-run`, `history`, `test-rules`, `about`, `script-editor` (argument: scope), `rule-editor` (argument: JSON prefill). `InvalidArgs` for an unknown window. The service has 10 s to reach a host and get a reply, and reports `Unavailable` if it cannot. GTK replies `Failed` after 4 s if its main thread has yet to open the window, and still opens the queued window when it can. |
| `ToggleMenu() → ()` | Open or close the tray-menu popup (TRAY-08). Emits `MenuRequested`, then sends the `Tray` model and the pointer to the UI host. `Unavailable` when the UI host cannot be reached within 10 s. The `toggle-menu` shortcut and `wye menu` call the same. |
| `RegisterTray(s kind) → ()` | For external tray hosts: Wye's own tray is its StatusNotifierItem on every desktop, KDE Plasma included, except where a host draws it. The GNOME Shell extension registers as `gnome-extension` (GNOME has no StatusNotifierItem host); `plasma-applet`, the applet earlier versions shipped, is still accepted. The service hides its own StatusNotifierItem until the caller has called `UnregisterTray` as often as `RegisterTray`, or its connection closes (instances of one host may share a connection, as applets share plasmashell's). The item shows as soon as the service starts; there is no wait for a host. `InvalidArgs` for another kind. |
| `UnregisterTray() → ()` | Ends one of the caller's registrations (a host calls it when an instance is removed or disabled, since a shared connection outlives it). When none is left and no other host is registered, the StatusNotifierItem comes back at once. Unregistering a caller that never registered changes nothing. |
| `ActivateTrayItem(s id) → ()` | Carry out the `Tray` item `id`, for every tray host: `make-default` (`MakeDefault`), `open-clipboard` (`OpenClipboard(false)`), `primary:picker` / `primary:<target>` (`<target>` is the item's target as JSON, so the ID follows the target when the shown list changes, and `NotFound` answers a target no longer shown; the target becomes `browsers.primary`, TRAY-11; while Ctrl or Shift is held, probed as for links (KEY-06), a browser item starts its target without a link instead and the Picker item does nothing, TRAY-20), `settings`, `history`, `test-rules`, `set-up`, `about` (`ShowWindow`), `recent:<id>` (`ReopenHistoryEntry(id, "picker")`), `rescan`, `help` (opens the project page as a link), `quit`. `InvalidArgs` for a header, separator, submenu or unknown ID; otherwise the error of the call it makes. |
| `ActivateTrayItemHeld(s id, as held) → ()` | `ActivateTrayItem` for a host that knows which modifiers the click carried (the GNOME Shell extension and the Wye popups): `held` names them (`Shift`, `Ctrl`, `Alt`, `Super`; empty for none) and takes the place of the probe, whatever `advanced.held-keys` says (TRAY-20). `InvalidArgs` for an unknown name, otherwise as `ActivateTrayItem`. A host that gets `UnknownMethod` from an older service calls `ActivateTrayItem`. |
| `GetTroubleshooting() → s` | Plain-text troubleshooting report for the About window (DLG-ABT-02). |
| `Quit() → ()` | Stop the service (TRAY-17). The next link starts it again through D-Bus activation. |

### `OpenLink`, `TestLink` and `RunScript` context

Keys in `wye_api::context`.

| Key | Type | Meaning |
|-----|------|---------|
| `source-desktop-id` | `s` | Desktop ID of the app the link came from. |
| `source-executable` | `s` | The source app's executable, when there is no desktop ID. |
| `source-pid` | `u` | Detect the source app from this process up, with the installed apps (all steps of source-app detection). Used only when `source-desktop-id` is absent; `source-executable`, if given, is the fallback when detection finds nothing. `wye open` sends its parent. When detection finds no app and no `source-executable` is given, the focused window is used only if the caller of `OpenLink` runs in Wye's own app unit (a launcher such as KIO started `wye open` as a unit of its own, so its parent is `systemd --user`); any other chain stays unknown. |
| `activation-token` | `s` | `XDG_ACTIVATION_TOKEN` for the launched app (LAUNCH-03). |
| `startup-id` | `s` | `DESKTOP_STARTUP_ID` for the launched app (LAUNCH-03). |
| `held` | `as` | Modifiers held when the link was opened: `Shift`, `Ctrl`, `Alt`, `Super`. |
| `held-known` | `b` | Whether `held` is known. When false or absent, the service probes. |
| `entry` | `s` | `handler` (default), `clipboard`, `extension`, `cli`. |
| `force` | `s` | `none` (default), `picker` (PIPE-11), `alternative` (PIPE-06). |
| `skip-network` | `b` | `TestLink` only: do not contact short-link services. |
| `rule` | `s` | `RunScript` only: the rule name the script sees as `context.rule`. |

The three methods read a key the same way. `TestLink` and `RunScript` probe and detect
nothing: `held` counts only when `held-known` is true, and `source-pid` is not followed.

### Signals

| Signature | Description |
|-----------|-------------|
| `MenuRequested()` | The toggle-menu shortcut fired. A tray host that can open its own menu may do so; otherwise the service shows the `wye-ui` popup. |
| `ScriptFileChanged(s scope)` | A script file changed on disk other than through `SetScript` (SCR-08). Watched once the service starts its tasks or a client called `GetScript`/`SetScript`. |

## Interface `dev.soldunov.wye.KWin1` (internal)

Called back by the one-shot KWin script the service loads through `org.kde.kwin.Scripting`
to read the pointer and the active window (PICK-02, source-app step 4). Not part of the
public contract.

| Signature | Description |
|-----------|-------------|
| `Report(s nonce, i x, i y, s output, i pid, s desktop_file, s resource_class) → ()` | One answer to the query started with `nonce`. `x` and `y` are relative to `output`; `pid` is `i` because `KWin`'s `callDBus` sends every JavaScript number as `int32` (0 when there is no active window). |

## UI host (internal)

`wye-ui` owns `dev.soldunov.wye.Ui` and exports `/dev/soldunov/wye/Ui`. It is activatable
(`share/dbus-1/services/dev.soldunov.wye.Ui.service`, with
`SystemdService=wye-ui.service`, a `Type=dbus` user unit that nothing starts at login);
the service starts it when a link may end on the picker and it stays resident. A second `wye-ui` forwards its arguments
with `Windows1.ShowWindow` and exits 0. These interfaces are not part of the public
contract.

The GNOME frontend serves them under its own names: the GNOME Shell extension owns
`dev.soldunov.wye.Gnome` at `/dev/soldunov/wye/Gnome` (`PickerHost1`, while the Shell runs
it; not activatable), and `wye-gtk` owns `dev.soldunov.wye.Gtk` at `/dev/soldunov/wye/Gtk`
(`Windows1` and `PickerHost1`; activatable through `dev.soldunov.wye.Gtk.service` and the
`wye-gtk.service` user unit). `advanced.frontend` (ADV-12) decides which host the service
calls first and which it falls back to; see [architecture.md](architecture.md#frontends-adv-12).

### Interface `dev.soldunov.wye.PickerHost1`

Served by `wye-ui`, the GNOME Shell extension and `wye-gtk`. The service calls the first
host `advanced.frontend` names that runs or can be started; a host that fails or does not
serve the interface hands the call to the next, all within one 10 s deadline. `wye-ui`
answers a call that shows something once its window took it, and drops a request, or closes
a picker, that it could not show within 10 s.
`ClosePicker` goes to the unique owner that received or displayed the request (PICK-27).

GTK acknowledges a picker once its window maps and a tray-menu opening once its
popover maps. A tray-menu close is acknowledged once the popup is hidden.

| Signature | Description |
|-----------|-------------|
| `ShowPicker(s request_id, s request) → ()` | Show the picker. JSON `wye_api::picker::PickerRequest`: `url` (`full`, `host`, `rest`), `source` (`name`, `icon`), `tiles` (`target` in configuration JSON, `name`, `icon`, `badge`, `hotkey` as a canonical XKB key name such as `"1"` or `"f"`, `modes`, `menu`, `badgeLight` and legacy `capabilities`), `modeHints`, `overflow` groups for Open In (TGT-02, PICK-28), `settings` (`iconSize`, `showNames`, `showUrl`, `showBadge`), `keys` (`actions` under `open`, `cancel`, `next`, `previous`, `first`, `last`, `copy-link`, `more`, `create-rule`; `modifierActions` under `private`, `background`, `new-window`), `held`, `placement` (`output`, `x`, `y` in the output's logical coordinates, except on X11, where the service's pointer probe gives device pixels relative to the monitor and the UI divides by its scale; centred when absent), `preview`, `activationToken` (the token the link arrived with, from Wayland xdg-activation or else the X11 startup ID, so the picker window may take focus (PICK-01, LAUNCH-03); absent when the link brought none, and ignored by a host that draws inside the compositor). A new request replaces the one shown, in the same window (PICK-27). The UI answers with `PickerChose`, `PickerCancelled` or `PickerAction`. The service starts the host if needed and sends the call to the unique name that owns the host's bus name; only that connection may answer. It sends one `ShowPicker` at a time. When no UI host can be reached within the chain's deadline (bus activation included) the link opens through the stand-in and a notification says so, or says that the link could not be opened. When the host showing a pending picker leaves the bus, the service sends that request through the host chain again. The Shell gets one second to report a screen lock because GNOME can switch off its extensions first (PKS-07). |
| `ClosePicker(s request_id) → ()` | Close the picker without an answer: the screen locked (the link then waits for the unlock, PKS-07), a newer request is shown by another host or reached no host at all (PICK-27), or this host did not show the request in time (ADV-12; no reply is expected when the next host is asked). The service sends the close to the owner that received the request, without waiting for a reply. It listens for a late `ShowPicker` reply for up to 60 s. On a late reply it closes the abandoned request again and sends the pending one anew, with its old ID, if that owner had already shown it. The host ignores a close for any request other than the one shown. |
| `ShowMenu(s menu) → ()` | Toggle the tray-menu popup (TRAY-08): show it, or close it when it is shown. JSON `wye_api::tray::TrayMenu` (the `Tray` property) plus `placement` (`output`, `x`, `y` as in `ShowPicker`; centred when absent). The popup's corner is at the pointer; choosing an item calls `ActivateTrayItemHeld` with its ID and the modifiers held for that click or key (`ActivateTrayItem` on a service that lacks it) and closes the popup. An item's `chord` chooses it (KEY-51; the Qt popup takes only `P` and `1`–`9`) and sends no held modifiers (TRAY-20). |
| `ShowMenuUntil(s menu, t deadline_unix_ms) → ()` | Toggle the same popup within the host's share of the service deadline (ADV-12). The deadline is in Unix milliseconds and includes bus activation. Qt and GTK skip toggles that reach the UI thread after the deadline. GTK also closes a popup whose opening times out. The service falls back to `ShowMenu` for hosts without this method, including GNOME Shell. |

`modes` maps each supported held mode (`private`, `background`, `new-window`)
to its `{target, options}` choice. A missing mode dims the tile and opens
the plain `target` if selected. Open In entries use the same choices.
`modeHints` gives the hint for each held mode. Menu entries carry an `action`,
`label` and `choice` in display order. A separator has empty strings and no
choice. **Make Primary Browser** uses the choice's target with `SetPrimary`.
The labelled **Open** always uses its plain choice (PICK-33). A tile with an
initial badge carries `badgeLight` for renderers that use the service's contrast choice.
`capabilities` keeps an older Shell extension working until it reloads.
A newer Shell with an older service can open a tile plainly.

### Interface `dev.soldunov.wye.Windows1`

| Signature | Description |
|-----------|-------------|
| `ShowWindow(s window, s argument) → ()` | Open or raise a window (same names as `dev.soldunov.wye1.ShowWindow`). |
| `Quit() → ()` | Quit the UI host, once the Settings, History and first-run changes its windows show are saved: it waits a few seconds at most and reports what was refused. |

### Interface `dev.soldunov.wye.SessionHelper1`

Served by the GNOME Shell extension at `/dev/soldunov/wye/Gnome`, beside `PickerHost1`:
what Mutter offers no protocol for. On a GNOME Shell session (`org.gnome.Shell` has an
owner on the session bus) the service uses it for each of the clipboard, held modifiers, the pointer and the
focused app that no other mechanism provides. It follows `dev.soldunov.wye.Gnome`, so the
extension may start before or after the service, and reports `gnome-shell` in
`Status.capabilities` while the extension serves it. Only the current owner of
`dev.soldunov.wye` may call it; anyone else gets `org.freedesktop.DBus.Error.AccessDenied`.

| Signature | Description |
|-----------|-------------|
| `QueryPointer() → (i x, i y, s output)` | The pointer in the logical coordinates of `output`, a connector name (PICK-02). |
| `QueryModifiers() → as` | The modifiers held now: `Shift`, `Ctrl`, `Alt`, `Super` (KEY-06). |
| `FocusedApp() → s` | The focused window's desktop ID, such as `org.gnome.Ptyxis.desktop`; empty when unknown (source-app step 4). |
| `ReadClipboard() → s` | The clipboard's text only when it is a link Wye uses: one trimmed token with no whitespace, `http` or `https` with a host, or `mailto:` with an address (IN-02, TRAY-10, EXT-12 to EXT-15). Empty for anything else, so other text, a secret from a password manager that marks none, content with an image or more than 65536 characters never leaves the Shell. |
| `WriteClipboard(s text) → ()` | Replace the clipboard's text for Copy Link (PICK-28). |
| `ReplaceClipboardUntil(t selection, s text, t deadline_mono_us) → b` | Applies the rewrite if the announced selection still holds and the CLOCK_MONOTONIC deadline (in microseconds) has not passed. The Shell compares and writes synchronously. Returns whether it applied (EXT-12). |
| `WatchClipboard(b watch) → ()` | Start or stop the clipboard signal for the caller. The service asks only while a copy-time rewrite is on (EXT-12 to EXT-15). |
| signal `ClipboardSelectionChanged(s text, t selection)` | An eligible plain-text copy from another app with its selection identity. A new copy of the same text has a new identity. |

The service enables copy-time rewrites only when it finds both
`ClipboardSelectionChanged` and `ReplaceClipboardUntil`. Across an upgrade, manual
clipboard reads and writes remain available. Automatic rewrites resume once the
updated helper is running.

## Browser extension: native messaging (BEXT-04, BEXT-05)

Not D-Bus, but a client of `OpenLink`. The browser extension (`frontends/extension/`)
talks to the native-messaging host `dev.soldunov.wye`, the program `wye-native-host`,
over stdin and stdout: each message is a 32-bit length in native byte order followed by
UTF-8 JSON. A link is `{"url", "modifiers", "pageOrLink"}` (`modifiers`: the browser's
names of the keys held during the click, or `null` when it does not report them);
`{"ping": true}` only checks that the host is installed. The host answers `{"ok": true}`
or `{"error": "…"}`. For each link it calls `OpenLink` with `entry` = `extension`, `held`
and `held-known` = `true` when the browser reported the keys, and the browser (the
host's parent process) as the source: `source-desktop-id` when its desktop ID is known,
else `source-executable` and `source-pid`. The call starts the service through D-Bus
activation. The service writes the host manifest for every detected browser
(`wye_desktop::native_messaging`) each time it starts and whenever a browser's
directory appears, only where one is missing or names another host, never over a
symlink. `wye-native-host --install` writes them too, `--remove` deletes them
and records `extension-host-removed` in `state.toml`, so the service stops writing them
until the next `--install`; `wye extension install|remove` run the same code.
