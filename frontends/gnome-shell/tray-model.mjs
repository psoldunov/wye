// The tray menu's pure model (01-tray-menu.md): the service's `Tray`
// property read into icons and menu entries. No GNOME imports: shared by
// the Shell extension and `test-model.mjs`.
import {canonicalKey, parseBinding, sortModifiers} from './keys.mjs';
import {decode} from './model.mjs';

// TRAY-02, GEN-02: theme names and the extension's bundled stand-ins for a
// system without Wye's icons installed.
export const APP_ICON = 'dev.soldunov.wye-symbolic';
export const PICKER_ICON = 'dev.soldunov.wye-picker-symbolic';
export const BUNDLED = {
    [APP_ICON]: 'wye-symbolic.svg',
    [PICKER_ICON]: 'wye-picker-symbolic.svg',
};

// Tray items that open a Wye window; the extension raises it (TRAY-16).
export const WINDOW_ITEMS = new Set(['settings', 'history', 'test-rules', 'set-up', 'about']);

const KINDS = new Set(['action', 'header', 'radio', 'separator', 'submenu']);

function object(value) {
    return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function item(value) {
    if (!object(value) || typeof value.id !== 'string' || !KINDS.has(value.kind))
        throw new Error('Invalid tray item');
    if (value.children !== undefined && !Array.isArray(value.children))
        throw new Error('Invalid tray children');
    return {
        id: value.id,
        kind: value.kind,
        label: typeof value.label === 'string' ? value.label : '',
        icon: typeof value.icon === 'string' && value.icon !== '' ? value.icon : null,
        shortcut: typeof value.shortcut === 'string' && value.shortcut !== '' ? value.shortcut : null,
        chord: typeof value.chord === 'string' ? parseBinding(value.chord) : null,
        enabled: value.enabled !== false,
        checked: value.checked === true,
        children: (value.children ?? []).map(item),
    };
}

/**
 * Reads the `Tray` property (docs/dbus-api.md).
 *
 * @param {string} json
 */
export function parseTray(json) {
    const value = decode(json, 'tray');
    if (!Array.isArray(value.items))
        throw new Error('Invalid tray items');
    const icon = object(value.icon) ? value.icon : {kind: 'picker'};
    return {
        icon: icon.kind === 'theme' && typeof icon.name === 'string' && icon.name !== ''
            ? icon.name : icon.kind === 'app' ? APP_ICON : PICKER_ICON,
        // TRAY-18, ONB-11: the warning emblem.
        warning: value.overlay === 'warning',
        visible: value.visible !== false,
        openModifiers: Array.isArray(value.openModifiers) ? sortModifiers(value.openModifiers) : [],
        items: value.items.map(item),
    };
}

/**
 * The enabled top-level action or radio item that this key press chooses
 * (TRAY-13, KEY-51). Ctrl, Alt and Super held must be exactly the item's
 * chord's; Shift does not count, since a layout may need it to type the key.
 *
 * @param {object[]} items
 * @param {string} keyName the XKB name of the key, or the character it types
 * @param {string[]} held modifier names, as `Keys.sortModifiers` gives them
 * @returns {object|null}
 */
export function itemForKey(items, keyName, held) {
    const key = canonicalKey(keyName.replace(/^KP_(?=\d$)/, ''));
    return items.find(entry => entry.enabled && (entry.kind === 'action' || entry.kind === 'radio') &&
        entry.chord?.key === key &&
        ['Ctrl', 'Alt', 'Super'].every(mod => held.includes(mod) === entry.chord.mods.includes(mod))) ?? null;
}

/**
 * Whether choosing a radio item with these modifiers held opens it rather
 * than selects it (TRAY-20), so the radio marks hide (TRAY-21).
 *
 * @param {object|null|undefined} model as `parseTray` gives it
 * @param {string[]} held modifier names, as `Keys.sortModifiers` gives them
 */
export function opensWith(model, held) {
    return held.some(mod => model?.openModifiers.includes(mod));
}

/**
 * The mark a radio row shows: none while a click opens rather than selects,
 * so the row keeps the mark's room without the mark (TRAY-21).
 *
 * @param {boolean} checked
 * @param {boolean} opening as `opensWith` tells
 * @returns {'dot'|'no-dot'|'none'}
 */
export function radioMark(checked, opening) {
    if (opening)
        return 'none';
    return checked ? 'dot' : 'no-dot';
}

/**
 * Whether entries at one level show icons, so the others keep the column
 * and every label lines up (TRAY-14).
 *
 * @param {object[]} items
 */
export function hasIcons(items) {
    return items.some(entry => entry.icon !== null);
}

/**
 * Drops separators at either end and doubled ones, which a hidden item can
 * leave behind.
 *
 * @param {object[]} items
 */
export function tidySeparators(items) {
    const out = [];
    for (const entry of items) {
        if (entry.kind === 'separator' && (out.length === 0 || out.at(-1).kind === 'separator'))
            continue;
        out.push(entry);
    }
    while (out.at(-1)?.kind === 'separator')
        out.pop();
    return out;
}

/**
 * One tray registration with one instance of the service, balanced even when
 * it is released before the service has answered (TRAY-04).
 *
 * @remarks The service counts `RegisterTray` per connection, and the Shell's
 * connection outlives the extension: a call it counted and the extension
 * never matched would hide Wye's own tray until the Shell restarts.
 *
 * @param {() => Promise<unknown>} register calls `RegisterTray` on that
 *   instance
 * @param {() => unknown} unregister calls `UnregisterTray` on that instance
 * @returns {{held: Promise<boolean>, release: () => void}} `held` resolves
 *   true once registered and still wanted, and rejects when `register`
 *   does; `release` gives the registration back, at once or when it arrives
 */
export function registerTray(register, unregister) {
    let registered = false;
    let released = false;
    const held = register().then(() => {
        registered = true;
        if (released)
            unregister();
        return !released;
    });
    return {
        held,
        release() {
            if (released)
                return;
            released = true;
            if (registered)
                unregister();
        },
    };
}

/**
 * Chooses a tray item with the modifiers its click carried (TRAY-20). A
 * service older than `ActivateTrayItemHeld` gets `ActivateTrayItem` and asks
 * the session itself.
 *
 * @param {(method: string, signature: string, args: unknown[]) => Promise<unknown>} call
 *   a method of the service
 * @param {string} id the item
 * @param {string[]} held modifier names, as `Keys.sortModifiers` gives them
 * @param {(error: unknown) => boolean} isUnknownMethod
 * @returns {Promise<unknown>}
 */
export async function activateItem(call, id, held, isUnknownMethod) {
    try {
        return await call('ActivateTrayItemHeld', '(sas)', [id, held]);
    } catch (error) {
        if (!isUnknownMethod(error))
            throw error;
        return call('ActivateTrayItem', '(s)', [id]);
    }
}
