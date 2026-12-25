// Wye for GNOME Shell: the picker (02-picker.md) and the tray
// (01-tray-menu.md) drawn by the Shell.
//
// The extension owns `dev.soldunov.wye.Gnome` and exports
// `dev.soldunov.wye.PickerHost1` (docs/dbus-api.md); the service prefers it
// over `wye-ui` while it is owned. It also exports
// `dev.soldunov.wye.SessionHelper1` (session-helper.js): the clipboard,
// held keys, pointer and focused app the service cannot get from Mutter. It watches the service, registers as its
// tray host and answers the picker with `PickerChose`, `PickerCancelled`
// or `PickerAction`.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import {WindowActivator, activationToken} from './focus.js';
import {cancelPendingActions} from './menus.js';
import {Picker} from './picker.js';
import {HELPER_IFACE, HELPER_XML, SessionHelper} from './session-helper.js';
import {Tray} from './tray.js';
import {WINDOW_ITEMS, activateItem, registerTray} from './tray-model.mjs';

const SERVICE = 'dev.soldunov.wye';
const HOST = 'dev.soldunov.wye.Gnome';
const PATH = '/dev/soldunov/wye';
const HOST_PATH = '/dev/soldunov/wye/Gnome';
const IFACE = 'dev.soldunov.wye1';
const CALL_TIMEOUT_MS = 10000;
const HOST_XML = `<node><interface name="dev.soldunov.wye.PickerHost1">
  <method name="ShowPicker"><arg type="s" direction="in"/><arg type="s" direction="in"/></method>
  <method name="ClosePicker"><arg type="s" direction="in"/></method>
  <method name="ShowMenu"><arg type="s" direction="in"/></method>
</interface></node>`;

/**
 * Calls a method on the session bus.
 *
 * @param {Gio.DBusConnection} connection
 * @param {string} iface
 * @param {string} method
 * @param {GLib.Variant|null} parameters
 * @param {object} [at]
 * @param {string} [at.destination] the service's name, or the unique name of
 *   the one instance meant
 * @returns {Promise<any[]>} the reply, unpacked
 */
function callAsync(connection, iface, method, parameters, {destination = SERVICE} = {}) {
    return new Promise((resolve, reject) => {
        connection.call(destination, PATH, iface, method, parameters, null,
            Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, null, (bus, result) => {
                try {
                    resolve(bus.call_finish(result).deepUnpack());
                } catch (error) {
                    reject(error);
                }
            });
    });
}

export default class WyeExtension extends Extension {
    /** Builds the picker, the tray and the helper, and takes the host's bus name. */
    enable() {
        this._enabled = true;
        this._connection = null;
        this._serviceOwner = null;
        this._registration = null;
        this._activator = new WindowActivator();
        this._helper = new SessionHelper((destination, text, selection) =>
            this._clipboardChanged(destination, text, selection));
        this._picker = new Picker({
            call: (method, signature, args) => this._call(method, signature, args),
            activator: this._activator,
            token: activationToken,
        });
        this._tray = new Tray({
            dir: this.path,
            uuid: this.uuid,
            activate: (id, held) => this._activateTrayItem(id, held),
            fetch: () => this._fetchTray(),
            clipboardHasUrl: () => this._call('ClipboardHasUrl', null, []).then(([hasUrl]) => hasUrl),
        });
        this._ownerId = Gio.bus_own_name(Gio.BusType.SESSION, HOST, Gio.BusNameOwnerFlags.NONE,
            connection => this._exportHost(connection), connection => this._acquired(connection),
            () => this._lost());
    }

    /**
     * Takes everything down and releases the host's bus name, which tells the
     * service to move a pending picker request elsewhere (PICK-27). A menu
     * item's action still waiting to run is cancelled first, as it would find
     * nothing left.
     */
    disable() {
        cancelPendingActions();
        this._picker?.destroy();
        this._picker = null;
        this._enabled = false;
        this._unwatch();
        if (this._ownerId)
            Gio.bus_unown_name(this._ownerId);
        this._ownerId = 0;
        this._unexport();
        this._tray?.destroy();
        this._tray = null;
        this._helper?.destroy();
        this._helper = null;
        this._activator?.destroy();
        this._activator = null;
    }

    /**
     * Exports the host and the helper on the session bus, before the name is
     * asked for, so that no call can arrive ahead of them. They stay until
     * `disable`, through a lost and regained name.
     *
     * @param {Gio.DBusConnection} connection
     */
    _exportHost(connection) {
        if (!this._enabled)
            return;
        this._connection = connection;
        this._export = Gio.DBusExportedObject.wrapJSObject(HOST_XML, {
            ShowPickerAsync: ([id, request], invocation) =>
                this._hostCall(invocation, () => this._picker.show(id, request)),
            ClosePickerAsync: ([id], invocation) =>
                this._hostCall(invocation, () => this._picker.close(id)),
            ShowMenuAsync: ([menu], invocation) =>
                this._hostCall(invocation, () => this._tray.toggle(menu)),
        });
        this._export.export(connection, HOST_PATH);
        const helper = this._helper;
        this._helperExport = Gio.DBusExportedObject.wrapJSObject(HELPER_XML, {
            QueryPointerAsync: (_args, invocation) => this._hostCall(invocation, () => helper.queryPointer()),
            QueryModifiersAsync: (_args, invocation) => this._hostCall(invocation, () => helper.queryModifiers()),
            FocusedAppAsync: (_args, invocation) => this._hostCall(invocation, () => helper.focusedApp()),
            ReadClipboardAsync: (_args, invocation) => this._hostCall(invocation, () => helper.readClipboard()),
            ReadWatchedClipboardAsync: (_args, invocation) =>
                this._hostCall(invocation, () => helper.readWatchedClipboard()),
            WriteClipboardAsync: ([text], invocation) =>
                this._hostCall(invocation, () => helper.writeClipboard(text)),
            RewriteClipboardUntilAsync: ([text, deadline], invocation) =>
                this._hostCall(invocation, () => helper.rewriteClipboardUntil(text, deadline)),
            ReplaceClipboardUntilAsync: ([selection, text, deadline], invocation) =>
                this._hostCall(invocation, () => helper.replaceClipboardUntil(selection, text, deadline)),
            WatchClipboardAsync: ([watch], invocation) =>
                this._hostCall(invocation, caller => helper.watchClipboard(watch, caller)),
        });
        this._helperExport.export(connection, HOST_PATH);
    }

    /** Takes the exported objects off the bus. */
    _unexport() {
        this._export?.unexport();
        this._export = null;
        this._helperExport?.unexport();
        this._helperExport = null;
        this._connection = null;
    }

    /**
     * The host's name is this instance's: follow the service. Runs again when
     * a lost name comes back.
     *
     * @param {Gio.DBusConnection} connection
     */
    _acquired(connection) {
        if (!this._enabled || this._watchId)
            return;
        this._changedId = connection.signal_subscribe(SERVICE,
            'org.freedesktop.DBus.Properties', 'PropertiesChanged', PATH, IFACE,
            Gio.DBusSignalFlags.NONE, (_bus, _sender, _path, _iface, _signal, params) => {
                const [name, changed] = params.deepUnpack();
                if (name === IFACE && changed.Tray)
                    this._tray?.update(changed.Tray.deepUnpack());
            });
        this._watchId = Gio.bus_watch_name_on_connection(connection, SERVICE,
            Gio.BusNameWatcherFlags.NONE,
            (_bus, _name, owner) => this._appeared(owner),
            () => this._vanished());
    }

    // Only the service's current owner may drive the host and ask the
    // helper. `action` gets the caller's unique name and may return the
    // reply (a GLib.Variant), or a promise of it.
    _hostCall(invocation, action) {
        const connection = this._connection;
        const denied = () => invocation.return_dbus_error(
            'org.freedesktop.DBus.Error.AccessDenied', 'Wye service owner required');
        if (!this._enabled || !connection) {
            denied();
            return;
        }
        // Ask the bus daemon instead of trusting the name-watch cache: the
        // current owner may call before its watch callback arrives.
        connection.call('org.freedesktop.DBus', '/org/freedesktop/DBus',
            'org.freedesktop.DBus', 'GetNameOwner', new GLib.Variant('(s)', [SERVICE]),
            new GLib.VariantType('(s)'), Gio.DBusCallFlags.NONE, 3000, null, (bus, result) => {
                let owner;
                try {
                    [owner] = bus.call_finish(result).deepUnpack();
                } catch {
                    denied();
                    return;
                }
                if (!this._enabled || this._connection !== connection ||
                    owner !== invocation.get_sender()) {
                    denied();
                    return;
                }
                Promise.resolve()
                    .then(() => action(owner))
                    .then(reply => invocation.return_value(reply ?? null))
                    .catch(error => invocation.return_dbus_error(
                        'org.freedesktop.DBus.Error.Failed', error.message));
            });
    }

    /**
     * Sends both clipboard signals to the watching service alone (EXT-12).
     *
     * @param {string} destination the service's unique bus name
     * @param {string} text the copied link
     * @param {number} selection the identity of this copy
     */
    _clipboardChanged(destination, text, selection) {
        try {
            this._connection?.emit_signal(destination, HOST_PATH, HELPER_IFACE, 'ClipboardChanged',
                new GLib.Variant('(s)', [text]));
            this._connection?.emit_signal(destination, HOST_PATH, HELPER_IFACE, 'ClipboardSelectionChanged',
                new GLib.Variant('(st)', [text, selection]));
        } catch (error) {
            console.warn(`Wye clipboard change: ${error.message}`);
        }
    }

    /**
     * Another connection holds the host's name, or the bus is gone: stop
     * following the service and give the tray back to it until the name
     * returns.
     */
    _lost() {
        if (this._enabled)
            console.error(`Wye: lost the bus name ${HOST}`);
        this._unwatch();
        this._tray?.clear();
    }

    /** Stops following the service and ends the tray registration. */
    _unwatch() {
        if (this._watchId) {
            Gio.bus_unwatch_name(this._watchId);
            this._watchId = 0;
        }
        if (this._changedId) {
            this._connection?.signal_unsubscribe(this._changedId);
            this._changedId = 0;
        }
        this._registration?.release();
        this._registration = null;
        this._helper?.forget();
        this._serviceOwner = null;
    }

    /**
     * The service started or restarted: register as its tray host again
     * (TRAY-04). Registration goes to that instance's unique name, so a late
     * reply is balanced with the instance that counted it.
     *
     * @param {string} owner the service's unique name
     */
    async _appeared(owner) {
        this._serviceOwner = owner;
        this._registration?.release();
        const connection = this._connection;
        const at = {destination: owner};
        const registration = registerTray(
            () => callAsync(connection, IFACE, 'RegisterTray',
                new GLib.Variant('(s)', ['gnome-extension']), at),
            () => callAsync(connection, IFACE, 'UnregisterTray', null, at)
                .catch(error => console.warn(`Wye tray unregister: ${error.message}`)));
        this._registration = registration;
        try {
            if (await registration.held && this._registration === registration)
                await this._tray.refreshModel();
        } catch (error) {
            console.error(`Wye tray registration: ${error.message}`);
        }
    }

    /** The service left the bus: its registration, tray and picker went with it. */
    _vanished() {
        this._serviceOwner = null;
        this._helper?.forget();
        this._registration = null;
        this._tray?.clear();
        this._picker?.close();
    }

    _call(method, signature, args) {
        if (!this._connection || !this._enabled)
            return Promise.reject(new Error('Wye session bus unavailable'));
        return callAsync(this._connection, IFACE, method,
            signature ? new GLib.Variant(signature, args) : null);
    }

    /**
     * Reads the current tray JSON from the watched service instance.
     *
     * @returns {Promise<string|null>} the property, or null without an owner
     */
    async _fetchTray() {
        const owner = this._serviceOwner;
        if (!this._connection || !owner)
            return null;
        const [variant] = await callAsync(this._connection, 'org.freedesktop.DBus.Properties', 'Get',
            new GLib.Variant('(ss)', [IFACE, 'Tray']), {destination: owner});
        return this._serviceOwner === owner ? variant.deepUnpack() : null;
    }

    /**
     * Carries out a tray item. A window it opens is raised when it appears
     * (TRAY-16).
     *
     * @param {string} id
     * @param {string[]} held the modifiers the choice carried (TRAY-20)
     */
    _activateTrayItem(id, held) {
        if (WINDOW_ITEMS.has(id))
            this._activator.expect();
        activateItem((method, signature, args) => this._call(method, signature, args), id, held,
            error => error instanceof GLib.Error &&
                error.matches(Gio.DBusError, Gio.DBusError.UNKNOWN_METHOD))
            .then(() => this._activator?.settle())
            .catch(error => console.error(`Wye menu action ${id}: ${error.message}`));
    }
}
