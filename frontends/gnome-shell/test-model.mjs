// Unit tests of the extension's pure modules: `node test-model.mjs`.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {registerHooks} from 'node:module';
import {test} from 'node:test';
import * as keys from './keys.mjs';
import * as model from './model.mjs';
import * as session from './session-model.mjs';
import * as tray from './tray-model.mjs';

function fixture(name) {
    try {
        return JSON.parse(readFileSync(new URL(`../../crates/wye-ui/fixtures/${name}`, import.meta.url))).cases;
    } catch (error) {
        throw new Error(`Cannot load Wye UI fixture ${name}`, {cause: error});
    }
}

const ev = (key, mods = [], extra = {}) => ({key, text: key.length === 1 ? key : undefined, mods, ...extra});
const defaults = keys.keymap({});

test('every shipped picker fixture parses', () => {
    for (const {argument} of fixture('picker.json').filter(c => c.action === 'show')) {
        const picker = model.parsePicker(JSON.stringify(argument));
        assert.ok(picker.tiles.length <= (argument.tiles ?? []).length);
        assert.ok(picker.metrics.icon > 0);
    }
});

test('every shipped tray fixture parses', () => {
    for (const {argument} of fixture('tray-menu.json'))
        assert.equal(tray.parseTray(JSON.stringify(argument)).items.length, argument.items.length);
});

test('bad payloads are refused', () => {
    assert.throws(() => model.parsePicker('nope'), /Invalid picker JSON/);
    assert.throws(() => model.parsePicker('{"tiles":[]}'), /no url/);
    assert.throws(() => tray.parseTray('{"items":[{"kind":"action"}]}'), /Invalid tray item/);
    assert.throws(() => tray.parseTray('{"items":[{"kind":"bogus","id":"x"}]}'), /Invalid tray item/);
});

test('tiles without a target are left out, hotkeys get labels (PICK-04)', () => {
    const picker = model.parsePicker(JSON.stringify({
        url: {full: 'https://example.com/'},
        tiles: [{name: 'bad'}, {name: 'Firefox', target: {app: 'firefox.desktop'}, hotkey: 'F'},
            {name: 'Comma', target: {app: 'x.desktop'}, hotkey: ','}],
    }));
    assert.deepEqual(picker.tiles.map(t => [t.name, t.hotkey, t.hotkeyLabel]),
        [['Firefox', 'f', 'F'], ['Comma', 'comma', ',']]);
    assert.equal(picker.size, 'medium');
    assert.deepEqual(picker.metrics, {icon: 32, pitch: 48, badge: 18});
});

test('badges read either shape and refuse bad colours (PICK-06)', () => {
    const picker = model.parsePicker(JSON.stringify({
        url: {full: 'https://a.b/'},
        tiles: [
            {name: 'A', target: {app: 'a'}, badge: {initial: 'Work', color: '#336699'}},
            {name: 'B', target: {app: 'b'}, badge: {image: '/tmp/b.png'}},
            {name: 'C', target: {app: 'c'}, badge: {initial: 'C', color: 'red'}},
            {name: 'D', target: {app: 'd'}, badge: {image: 'relative.png'}},
        ],
    }));
    assert.deepEqual(picker.tiles.map(t => t.badge),
        [{initial: 'W', color: '#336699'}, {image: '/tmp/b.png'}, {initial: 'C', color: null}, null]);
    assert.equal(model.isLight('#336699'), false);
    assert.equal(model.isLight('#f5c211'), true);
});

test('the URL line shows the service\'s host and rest, port included (PICK-09)', () => {
    const picker = model.parsePicker(JSON.stringify({
        url: {full: 'http://localhost:3000/admin', host: 'localhost:3000', rest: '/admin'},
    }));
    assert.deepEqual([picker.url.host, picker.url.rest, picker.url.full],
        ['localhost:3000', '/admin', 'http://localhost:3000/admin']);
});

test('the URL line is cut like wye-core (PICK-09)', () => {
    assert.equal(model.middleTruncate('abcdefghij', 5), 'ab…ij');
    assert.equal(model.middleTruncate('abc', 5), 'abc');
    assert.equal(model.middleTruncate('abc', 1), '…');
    assert.equal(model.middleTruncate('abc', 0), '');
    assert.deepEqual(model.truncateLink({host: 'host.com', rest: '/0123456789'}, 12),
        {host: 'host.com', rest: '/0…9'});
    assert.deepEqual(model.truncateLink({host: 'averyveryverylonghost.example', rest: '/x'}, 10),
        {host: 'avery…mple', rest: ''});
    const picker = model.parsePicker(JSON.stringify({
        url: {full: `https://example.com/${'a'.repeat(100)}`, host: 'example.com', rest: `/${'a'.repeat(100)}`},
        source: {name: 'Slack', icon: 'slack'},
    }));
    assert.equal([...picker.url.host + picker.url.rest].length, model.URL_LINE_CHARS);
    assert.equal(picker.url.sourceName, 'Slack');
});

test('tile widths and rows follow the metrics (PICK-05, PICK-13)', () => {
    const large = model.METRICS.large;
    assert.equal(model.tileWidth(10, large, 6, true), 60);
    assert.equal(model.tileWidth(80, large, 6, true), 94);
    assert.equal(model.tileWidth(500, large, 6, true), 120);
    assert.equal(model.tileWidth(500, large, 6, false), 60);
    assert.equal(model.columns(12, 100, 2, 2000), 8);
    assert.equal(model.columns(3, 100, 2, 2000), 3);
    assert.equal(model.columns(12, 100, 2, 305), 3);
    assert.equal(model.columns(12, 100, 2, 10), 1);
    assert.deepEqual(model.rows([1, 2, 3, 4, 5], 2), [[1, 2], [3, 4], [5]]);
});

test('a larger name font widens the cap in KDE\'s proportion (PICK-05)', () => {
    const large = model.METRICS.large;
    // GNOME's caption: 0.9 of an 11 pt font.
    const gnome = 0.9 * 11 * 96 / 72;
    assert.equal(model.tileWidth(500, large, 6, true, gnome), Math.round(120 * gnome / model.KDE_NAME_PX));
    assert.equal(model.tileWidth(130, large, 6, true, gnome), 144);
    // A smaller font never shrinks the cap below KDE's.
    assert.equal(model.tileWidth(500, large, 6, true, 8), 120);
});

test('names are cut with an ellipsis right after the last letter (PICK-05)', () => {
    const graphemes = text => [...new Intl.Segmenter().segment(text)].length;
    const fits = max => text => graphemes(text) <= max;
    assert.equal(model.fitEnd('Firefox', fits(10)), 'Firefox');
    assert.equal(model.fitEnd('Work (Google Chrome)', fits(13)), 'Work (Google…');
    // No space before the ellipsis where the cut falls after one.
    assert.equal(model.fitEnd('Work (Google Chrome)', fits(14)), 'Work (Google…');
    assert.equal(model.fitEnd('Brave Web Browser', fits(11)), 'Brave Web…');
    assert.equal(model.fitEnd('Zen', fits(0)), '…');
    // Graphemes stay whole.
    assert.equal(model.fitEnd('Café 👩‍💻 Work', fits(7)), 'Café 👩‍💻…');
});

test('the clipboard hands on one line of plain text, never secrets (EXT-12)', () => {
    assert.equal(session.offeredText('  https://example.com/a \n', ['text/plain']), 'https://example.com/a');
    assert.equal(session.offeredText('hunter2', ['text/plain', session.PASSWORD_HINT]), '');
    assert.equal(session.offeredText('https://example.com/', ['image/png', 'text/plain']), '');
    assert.equal(session.offeredText('a\nb', ['text/plain']), '');
    assert.equal(session.offeredText(null, []), '');
    assert.equal(session.offeredText(`https://example.com/${'x'.repeat(session.MAX_TEXT)}`, ['text/plain']), '');
});

test('only links leave the Shell, never other text (EXT-12, EXT-13, TRAY-10)', () => {
    const plain = ['text/plain'];
    // A password copied from a manager that sets no hint stays.
    assert.equal(session.offeredText('correct-horse-battery-staple', plain), '');
    assert.equal(session.offeredText('hunter2', plain), '');
    assert.equal(session.offeredText('example.com/page', plain), '');
    assert.equal(session.offeredText('ftp://example.com/', plain), '');
    assert.equal(session.offeredText('https://', plain), '');
    assert.equal(session.offeredText('https://example.com/a b', plain), '');
    // What the service uses: web links and mailto (EXT-13).
    assert.equal(session.offeredText('HTTPS://Example.com', plain), 'HTTPS://Example.com');
    assert.equal(session.offeredText('http://localhost:8080/x?y=1#z', plain), 'http://localhost:8080/x?y=1#z');
    assert.equal(session.offeredText('mailto:ana@example.com?subject=hi', plain), 'mailto:ana@example.com?subject=hi');
    assert.equal(session.offeredText('mailto:@example.com', plain), '');
    assert.equal(session.offeredText('mailto:ana', plain), '');
});

test('the pointer is in logical pixels in both layout modes (PICK-02)', () => {
    const monitor = {x: 2560, y: 0};
    // Logical layout: stage pixels are logical, the UI scale is 1.
    assert.deepEqual(session.logicalPointer({x: 2560 + 700, y: 420}, monitor, 1, 2), {x: 700, y: 420});
    // Physical layout at scale 2: stage pixels are device pixels.
    assert.deepEqual(session.logicalPointer({x: 2560 + 1400, y: 840}, monitor, 2, 2), {x: 700, y: 420});
    // Physical layout, a scale-1 monitor beside a scale-2 one.
    assert.deepEqual(session.logicalPointer({x: 2560 + 700, y: 420}, monitor, 2, 1), {x: 700, y: 420});
});

test('the panel is centred on the pointer inside the work area (PICK-02)', () => {
    const area = {x: 0, y: 32, width: 1280, height: 768};
    assert.deepEqual(model.place({x: 640, y: 400}, {width: 200, height: 100}, area, 12), {x: 540, y: 350});
    assert.deepEqual(model.place({x: 5, y: 5}, {width: 200, height: 100}, area, 12), {x: 12, y: 44});
    assert.deepEqual(model.place({x: 1279, y: 799}, {width: 200, height: 100}, area, 12), {x: 1068, y: 688});
});

test('held modes choose targets as the core does (KEY-13, PICK-32, PICK-33)', () => {
    const firefox = {target: {app: 'firefox.desktop'}, caps: {private: true, newWindow: true}};
    const work = {target: {profile: {app: 'google-chrome.desktop', id: 'P1'}}, caps: {private: false, newWindow: true}};
    assert.deepEqual(model.choose(firefox, null), {target: {app: 'firefox.desktop'}, options: {}});
    assert.deepEqual(model.choose(firefox, 'private'), {target: {private: 'firefox.desktop'}, options: {}});
    assert.deepEqual(model.choose(firefox, 'background'), {target: firefox.target, options: {background: true}});
    assert.deepEqual(model.choose(work, 'new-window'), {target: work.target, options: {'new-window': true}});
    // Unsupported: opens normally (the tile is dimmed, PICK-14).
    assert.deepEqual(model.choose(work, 'private'), {target: work.target, options: {}});
    assert.equal(model.supports('background', {caps: {private: false, newWindow: false}}), true);
    assert.equal(model.desktopId(work.target), 'google-chrome.desktop');
    assert.equal(model.desktopId({private: 'firefox'}), 'firefox.desktop');
    assert.equal(model.desktopId({custom: 'x'}), null);
});

test('the tile menu lists what the target supports (PICK-30)', () => {
    const labels = entry => model.tileMenu(entry).map(e => e.label);
    assert.deepEqual(labels({target: {app: 'f'}, caps: {private: true, newWindow: true}}),
        ['Open', 'Open in Private Window', 'Open in New Window', 'Open in Background', '', 'Make Primary Browser']);
    assert.deepEqual(labels({target: {private: 'f'}, caps: {private: true, newWindow: false}}),
        ['Open', 'Open in Background', '', 'Make Primary Browser']);
});

test('Open In lists headings then targets (PICK-08, PICK-28)', () => {
    const rows = model.openInRows([
        {label: 'Private Browsing', entries: [{name: 'Firefox (Private)', icon: 'firefox'}]},
        {label: '', entries: [{name: 'Other…', icon: null}]},
    ]);
    assert.deepEqual(rows, [
        {kind: 'header', label: 'Private Browsing'},
        {kind: 'item', label: 'Firefox (Private)', icon: 'firefox', group: 0, item: 0},
        {kind: 'item', label: 'Other…', icon: null, group: 1, item: 0},
    ]);
});

test('key names canonicalise like wye-core (KEY-03)', () => {
    assert.equal(keys.canonicalKey('O'), 'o');
    assert.equal(keys.canonicalKey(','), 'comma');
    assert.equal(keys.canonicalKey(' '), 'space');
    assert.equal(keys.canonicalKey('ISO_Left_Tab'), 'Tab');
    assert.equal(keys.canonicalKey('kp_enter'), 'KP_Enter');
    assert.equal(keys.canonicalKey('f5'), 'F5');
    assert.equal(keys.canonicalKey('Shift_L'), null);
    assert.equal(keys.canonicalKey('Я'), 'я');
    assert.equal(keys.displayKey('comma'), ',');
    assert.equal(keys.displayKey('KP_Enter'), 'Enter');
    assert.equal(keys.displayKey('f'), 'F');
    assert.deepEqual(keys.parseBinding('shift+ctrl+O'), {mods: ['Ctrl', 'Shift'], key: 'o'});
    assert.deepEqual(keys.parseBinding('Ctrl++'), {mods: ['Ctrl'], key: 'plus'});
    assert.equal(keys.parseBinding('Hyper+x'), null);
    assert.equal(keys.modifierName('control'), 'Ctrl');
    assert.equal(keys.modifierName('meta'), 'Super');
    assert.equal(keys.modifierName('Fn'), null);
});

test('a typed Latin letter beats and blocks the key position (KEY-11)', () => {
    // AZERTY: the key that types `a` sits on the QWERTY `q` position (24).
    const typedA = {key: 'a', text: 'a', keycode: 24, mods: []};
    assert.deepEqual(keys.dispatch(defaults, typedA, ['q', 'a']), {index: 1, mode: null});
    assert.equal(keys.dispatch(defaults, typedA, ['q']), null);
    const typedEf = {key: 'Cyrillic_ef', text: 'ф', keycode: 38, mods: []};
    assert.deepEqual(keys.dispatch(defaults, typedEf, ['a', 'ф']), {index: 1, mode: null});
});

test('keys dispatch like the KDE picker (PICK-21, PICK-22, KEY-13)', () => {
    const hotkeys = ['f', 'w', null];
    assert.deepEqual(keys.dispatch(defaults, ev('Return'), hotkeys), {action: 'open', mode: null});
    assert.deepEqual(keys.dispatch(defaults, ev('Tab', ['Shift']), hotkeys), {action: 'previous', mode: null});
    assert.deepEqual(keys.dispatch(defaults, ev('Return', ['Shift']), hotkeys), {action: 'open', mode: 'private'});
    assert.deepEqual(keys.dispatch(defaults, ev('c', ['Ctrl']), hotkeys), {action: 'copy-link', mode: null});
    assert.deepEqual(keys.dispatch(defaults, ev('W', ['Shift']), hotkeys), {index: 1, mode: 'private'});
    assert.deepEqual(keys.dispatch(defaults, ev('f', ['Ctrl']), hotkeys), {index: 0, mode: 'background'});
    assert.equal(keys.dispatch(defaults, ev('f', ['Ctrl', 'Shift']), hotkeys), null);
    assert.equal(keys.dispatch(defaults, ev('x'), hotkeys), null);
    // KEY-11: a Cyrillic layout's а on the Latin f key.
    assert.deepEqual(keys.dispatch(defaults, {key: 'Cyrillic_a', text: 'а', keycode: 41, mods: []}, hotkeys),
        {index: 0, mode: null});
    const copyKey = {key: 'Cyrillic_es', text: 'с', keycode: 54, mods: ['Ctrl']};
    assert.deepEqual(keys.dispatch(defaults, copyKey, ['с']), {index: 0, mode: 'background'});
    assert.deepEqual(keys.dispatch(defaults, copyKey, []), {action: 'copy-link', mode: null});
    assert.equal(keys.dispatch(defaults, {key: 'comma', text: ',', keycode: 58, mods: []}, ['m']), null);
    assert.deepEqual(keys.dispatch(defaults, {key: 'ampersand', text: '&', keycode: 10, mods: []}, ['1']),
        {index: 0, mode: null});
    assert.equal(keys.dispatch(defaults, {key: 'odiaeresis', text: 'ö', keycode: 47, mods: []},
        ['semicolon']), null);
    const custom = keys.keymap({actions: {open: ['o']}, modifierActions: {private: ['Super']}});
    assert.deepEqual(keys.dispatch(custom, ev('o'), [null]), {action: 'open', mode: null});
    assert.deepEqual(keys.dispatch(custom, ev('o'), []), {action: 'more', mode: null});
    assert.equal(keys.dispatch(custom, ev('Return'), []), null);
    assert.deepEqual(keys.dispatch(custom, ev('Escape'), []), {action: 'cancel', mode: null});
    assert.equal(keys.modeFor(custom, ['Super']), 'private');
    assert.equal(keys.modeFor(defaults, []), null);
});

test('selection wraps and held modifiers track presses (PICK-22, KEY-13)', () => {
    assert.equal(keys.select('next', 2, 3), 0);
    assert.equal(keys.select('previous', 0, 3), 2);
    assert.equal(keys.select('last', 0, 3), 2);
    assert.equal(keys.select('next', 0, 0), 0);
    assert.deepEqual(keys.heldAfter([], 'Shift_L', true), ['Shift']);
    assert.deepEqual(keys.heldAfter(['Shift', 'Ctrl'], 'Shift_R', false), ['Ctrl']);
    assert.deepEqual(keys.heldAfter(['Alt'], 'a', true), ['Alt']);
});

test('the tray model reads icons, shortcuts and emblems (TRAY-02, TRAY-13, ONB-11)', () => {
    const menu = tray.parseTray(JSON.stringify({
        icon: {kind: 'app'}, overlay: 'warning', visible: true,
        items: [
            {id: 'separator:0', kind: 'separator'},
            {id: 'primary:picker', kind: 'radio', label: 'Picker', shortcut: 'P', checked: true},
            {id: 'separator:1', kind: 'separator'},
            {id: 'separator:2', kind: 'separator'},
            {id: 'more', kind: 'submenu', label: 'More', children: [
                {id: 'quit', kind: 'action', label: 'Quit Wye', shortcut: 'Ctrl+Q'},
                {id: 'off', kind: 'action', label: 'Off', shortcut: '9', enabled: false},
            ]},
            {id: 'separator:3', kind: 'separator'},
        ],
    }));
    assert.equal(menu.icon, tray.APP_ICON);
    assert.equal(menu.warning, true);
    assert.equal(tray.parseTray('{"items":[]}').icon, tray.PICKER_ICON);
    assert.equal(tray.parseTray('{"icon":{"kind":"theme","name":"firefox"},"items":[]}').icon, 'firefox');
    assert.deepEqual(tray.tidySeparators(menu.items).map(i => i.id), ['primary:picker', 'separator:1', 'more']);
    assert.equal(tray.hasIcons(menu.items), false);
    assert.ok(tray.WINDOW_ITEMS.has('settings'));
});

test('keys and held modifiers act as the shared cases say (TRAY-20, TRAY-21, KEY-51)', () => {
    const cases = JSON.parse(readFileSync(
        new URL('../../crates/wye-core/src/tray/cases.json', import.meta.url), 'utf8'));
    const menu = tray.parseTray(JSON.stringify(cases.menu));
    for (const {key, held, chooses} of cases.keys)
        assert.equal(tray.itemForKey(menu.items, key, held)?.id ?? null, chooses, `${held} ${key}`);
    for (const {held, opens} of cases.held)
        assert.equal(tray.opensWith(menu, held), opens, `${held}`);
});

test('a menu from a service that sends no chords takes no keys (TRAY-20, KEY-51)', () => {
    const menu = tray.parseTray('{"items":[{"id":"quit","kind":"action","shortcut":"Ctrl+Q"}]}');
    assert.equal(tray.itemForKey(menu.items, 'q', ['Ctrl']), null);
    assert.equal(tray.opensWith(menu, ['Shift']), false);
});

test('the keypad types a digit accelerator (TRAY-13)', () => {
    const menu = tray.parseTray('{"items":[{"id":"primary:one","kind":"radio","chord":"1"}]}');
    assert.equal(tray.itemForKey(menu.items, 'KP_1', [])?.id, 'primary:one');
});

test('the radio marks hide while a click opens (TRAY-21)', () => {
    assert.equal(tray.radioMark(true, false), 'dot');
    assert.equal(tray.radioMark(false, false), 'no-dot');
    assert.equal(tray.radioMark(true, true), 'none');
    assert.equal(tray.radioMark(false, true), 'none');
});

test('Wye windows are recognised by any of their IDs', () => {
    assert.equal(model.isWyeWindow([null, 'dev.soldunov.wye']), true);
    assert.equal(model.isWyeWindow(['dev.soldunov.wye.Gtk.desktop']), true);
    assert.equal(model.isWyeWindow(['dev.soldunov.wyeish', 'firefox']), false);
});

test('a long tracking link still leaves the Shell, up to the other readers\' limit (EXT-12)', () => {
    const link = `https://example.com/?state=${'x'.repeat(10 * 1024)}`;
    assert.equal(session.offeredText(link, ['text/plain']), link);
    assert.equal(session.MAX_TEXT, 64 * 1024);
});

test('a formatted copy is read on request but never reported for rewriting (EXT-12)', () => {
    const link = 'https://example.com/?utm_source=a';
    for (const rich of ['text/html', 'text/rtf', 'application/rtf', 'text/HTML;charset=utf-8']) {
        assert.equal(session.watchedText(link, ['text/plain', rich]), '', rich);
        assert.equal(session.offeredText(link, ['text/plain', rich]), link, rich);
    }
    assert.equal(session.watchedText(link, ['text/plain', 'text/x-moz-url']), link);
    assert.equal(session.watchedText(link, ['text/plain', session.PASSWORD_HINT]), '');
});

test('a tray registration is given back once, however late the reply comes (TRAY-04)', async () => {
    const calls = [];
    const unregister = () => calls.push('unregister');
    let answer;
    const early = tray.registerTray(() => new Promise(resolve => {
        answer = resolve;
    }), unregister);
    early.release();
    assert.deepEqual(calls, [], 'nothing to give back before the service counted it');
    answer();
    assert.equal(await early.held, false);
    assert.deepEqual(calls, ['unregister']);
    const held = tray.registerTray(() => Promise.resolve(), unregister);
    assert.equal(await held.held, true);
    held.release();
    held.release();
    assert.deepEqual(calls, ['unregister', 'unregister']);
    const refused = tray.registerTray(() => Promise.reject(new Error('refused')), unregister);
    await assert.rejects(refused.held, /refused/);
    refused.release();
    assert.equal(calls.length, 2);
});

test('a tray choice carries its modifiers, with a fallback for an older service (TRAY-20)', async () => {
    const calls = [];
    const unknown = new Error('unknown method');
    const failed = new Error('failed');
    const service = error => async (method, signature, args) => {
        calls.push([method, signature, args]);
        if (error && method === 'ActivateTrayItemHeld')
            throw error;
    };
    const isUnknown = error => error === unknown;
    await tray.activateItem(service(null), 'primary:0', ['Shift'], isUnknown);
    assert.deepEqual(calls.splice(0), [['ActivateTrayItemHeld', '(sas)', ['primary:0', ['Shift']]]]);
    await tray.activateItem(service(unknown), 'primary:0', ['Shift'], isUnknown);
    assert.deepEqual(calls.splice(0).map(([method]) => method),
        ['ActivateTrayItemHeld', 'ActivateTrayItem']);
    await assert.rejects(tray.activateItem(service(failed), 'primary:0', [], isUnknown), /failed/);
    assert.equal(calls.length, 1, 'any other error is not retried');
});

test('a waiting menu action is dropped once another request shows (PICK-27)', () => {
    let shown = 'a';
    const ran = [];
    const action = model.forRequest(() => shown, value => ran.push(value));
    action(1);
    shown = 'b';
    action(2);
    shown = null;
    action(3);
    assert.deepEqual(ran, [1]);
});

test('outdated tray reads leave the newer icon and open rows alone (TRAY-02, TRAY-04, TRAY-08)', async () => {
    const shellModules = {
        'gi://GObject': 'export default {registerClass: c => c};',
        'resource:///org/gnome/shell/ui/panelMenu.js': 'export class Button {}',
        'resource:///org/gnome/shell/ui/popupMenu.js': 'export const Ornament = {};',
        './icons.js': 'export const bundled = null, gicon = null;',
        './menus.js': 'export const MenuPages = null, headingItem = null, onActivate = null, pageItem = null, shortcutLabel = null, syncStyle = null, themeScale = null;',
        './picker.js': 'export const modifiersOf = null;',
    };
    const hooks = registerHooks({
        /**
         * Replaces the Shell imports when loading Tray under Node.
         *
         * @param {string} specifier the import
         * @param {object} context the importing module's context
         * @param {Function} next the normal resolver
         * @returns {object} the resolved module URL
         */
        resolve(specifier, context, next) {
            if (context.parentURL?.endsWith('/gnome-shell/tray.js') && !specifier.endsWith('.mjs')) {
                const stub = shellModules[specifier] ?? 'export default {};';
                return {shortCircuit: true, url: `data:text/javascript,${encodeURIComponent(stub)}`};
            }
            return next(specifier, context);
        },
    });
    let Tray;
    try {
        ({Tray} = await import('./tray.js'));
    } finally {
        hooks.deregister();
    }
    const menu = {
        isOpen: true,
        /** Closes the simulated menu. */
        close() { this.isOpen = false; },
    };
    const indicator = {
        menu,
        /** Accepts a request to hide the simulated indicator. */
        hide() {},
    };
    const pointer = {
        isOpen: false,
        /** Accepts a request to close the inactive pointer menu. */
        close() {},
    };
    const model = Object.create(Tray.prototype);
    const reads = [];
    const redraws = [];
    Object.assign(model, {
        _indicator: indicator,
        _pointerMenu: pointer,
        _fetch: () => new Promise(resolve => reads.push(resolve)),
        _syncIcon: () => {},
        _fill: menu => redraws.push(menu),
    });
    const opening = '{"items":[],"placement":{}}';
    const old = '{"items":[]}';
    const newer = '{"items":[],"icon":{"kind":"app"}}';
    globalThis.stage = {key_focus: null};
    try {
        for (const change of ['signal', 'registration signal', 'reopen', 'owner reset']) {
            menu.isOpen = change !== 'registration signal';
            model.update(opening);
            const pending = menu.isOpen ? model.refreshModel(menu) : model.refreshModel();
            let reopened;
            if (change === 'reopen') {
                menu.close();
                menu.isOpen = true;
                reopened = model.refreshModel(menu);
            } else if (change === 'owner reset') {
                model.clear();
                menu.isOpen = true;
            } else {
                model.update(newer);
            }
            redraws.length = 0;
            reads.shift()(old);
            await pending;
            assert.equal(model._json, change === 'owner reset' ? null
                : change === 'reopen' ? opening : newer, change);
            assert.deepEqual(redraws, [], change);
            if (reopened) {
                reads.shift()(newer);
                await reopened;
                assert.equal(model._json, newer);
                assert.ok(redraws.includes(menu));
            }
        }
    } finally {
        delete globalThis.stage;
    }
});

test('the Shell handler preserves newer copies and rejects expired writes (EXT-12)', async () => {
    const hooks = registerHooks({
        /**
         * Stubs Shell imports for the shipped session helper under Node.
         *
         * @param {string} specifier the import
         * @param {object} context the importing module's context
         * @param {Function} next the normal resolver
         * @returns {object} the resolved module URL
         */
        resolve(specifier, context, next) {
            if (!context.parentURL?.endsWith('/gnome-shell/session-helper.js') || specifier.endsWith('.mjs'))
                return next(specifier, context);
            const stubs = {
                'gi://GLib': 'export default {get_monotonic_time: () => 100, Variant: class { constructor(type, value) { Object.assign(this, {type, value}); } }};',
                'gi://St': 'export default {ClipboardType: {CLIPBOARD: 1}, Clipboard: {get_default: () => globalThis.testClipboard}};',
                'gi://Meta': 'export default {SelectionType: {SELECTION_CLIPBOARD: 1}};',
                './picker.js': 'export const modifiersOf = null;',
            };
            const stub = stubs[specifier] ?? 'export default {};';
            return {shortCircuit: true, url: `data:text/javascript,${encodeURIComponent(stub)}`};
        },
    });
    let SessionHelper;
    try {
        ({SessionHelper} = await import('./session-helper.js'));
    } finally {
        hooks.deregister();
    }
    const writes = [];
    const copies = [];
    const helper = new SessionHelper((_, text, selection) => copies.push({text, selection}));
    const link = 'https://open.spotify.com/track/abc';
    let ownerChanged;
    let read;
    globalThis.display = {get_selection: () => ({
        connect: (_, handler) => { ownerChanged = handler; return 1; },
        disconnect: () => {},
    })};
    globalThis.testClipboard = {
        set_text: (_, text) => { writes.push(text); ownerChanged?.(null, 1); },
        get_mimetypes: () => ['text/plain'],
        get_text: (_, callback) => { read = callback; },
    };
    try {
        helper.watchClipboard(true, ':1.23');
        ownerChanged(null, 1);
        read(null, link);
        await Promise.resolve();
        ownerChanged(null, 1);
        assert.deepEqual(helper.replaceClipboardUntil(copies[0].selection, 'stale', 101).value, [false]);
        read(null, link);
        await Promise.resolve();
        assert.equal(copies.length, 2);
        assert.equal(copies[0].text, copies[1].text);
        assert.notEqual(copies[0].selection, copies[1].selection, 'each owner change identifies a distinct copy');

        assert.deepEqual(helper.replaceClipboardUntil(copies[1].selection, 'expired', 100).value, [false]);
        read = null;
        assert.deepEqual(helper.replaceClipboardUntil(copies[1].selection, 'replacement', 101).value, [true]);
        assert.equal(read, null, 'the Shell does not read back its own write');
        assert.deepEqual(helper.replaceClipboardUntil(copies[1].selection, 'replayed', 101).value, [false]);
        assert.deepEqual(writes, ['replacement']);
    } finally {
        delete globalThis.display;
        delete globalThis.testClipboard;
    }
});
