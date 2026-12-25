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

/**
 * Loads a Shell module under Node, with each import that is not an `.mjs`
 * replaced by a stub.
 *
 * @param {string} file the module's file name in this directory
 * @param {Record<string, string>} stubs source by import specifier; an import
 *   without one gets an empty default export
 * @returns {Promise<object>} the module's namespace
 */
async function importStubbed(file, stubs) {
    const hooks = registerHooks({
        /**
         * Resolves the module's Shell imports to their stubs.
         *
         * @param {string} specifier the import
         * @param {object} context the importing module's context
         * @param {Function} next the normal resolver
         * @returns {object} the resolved module URL
         */
        resolve(specifier, context, next) {
            if (!context.parentURL?.endsWith(`/gnome-shell/${file}`) || specifier.endsWith('.mjs'))
                return next(specifier, context);
            const stub = stubs[specifier] ?? 'export default {};';
            return {shortCircuit: true, url: `data:text/javascript,${encodeURIComponent(stub)}`};
        },
    });
    try {
        return await import(`./${file}`);
    } finally {
        hooks.deregister();
    }
}

test('every shipped picker fixture keeps every tile in order', () => {
    for (const {argument} of fixture('picker.json').filter(c => c.action === 'show')) {
        const picker = model.parsePicker(JSON.stringify(argument));
        assert.deepEqual(picker.tiles.map(({plain: {target}, name}) => ({target, name})),
            argument.tiles.map(({target, name}) => ({target, name})));
    }
});

const pickerContract = readFileSync(new URL(
    '../../crates/wye-ui/fixtures/picker/contract.json', import.meta.url), 'utf8');

test('the service picker contract keeps every tile, menu and mode choice', () => {
    const raw = JSON.parse(pickerContract);
    const picker = model.parsePicker(pickerContract);
    assert.deepEqual(picker.tiles.map(({plain: {target}, name, icon, badge, hotkey, modes, menu}) =>
        ({target, name, icon, badge, hotkey, modes, menu})), raw.tiles
        .map(({target, name, icon, badge, hotkey, modes, menu}) =>
            ({target, name, icon, badge: badge ?? null, hotkey, modes, menu})));
    assert.deepEqual(picker.overflow.map(({label, entries}) =>
        ({label, tiles: entries.map(({plain: {target}, name, modes}) => ({target, name, modes}))})),
    raw.overflow.map(({label, tiles}) =>
        ({label, tiles: tiles.map(({target, name, modes}) => ({target, name, modes}))})));
    assert.deepEqual(picker.keys, raw.keys);
    assert.deepEqual(picker.modeHints, raw.modeHints);
    assert.deepEqual(picker.tiles.map(({badgeLight}) => badgeLight), [false, true]);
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
});

test('the URL line shows the service\'s host and rest, port included (PICK-09)', () => {
    const picker = model.parsePicker(JSON.stringify({
        url: {full: 'http://localhost:3000/admin', host: 'localhost:3000', rest: '/admin'},
    }));
    assert.deepEqual([picker.url.host, picker.url.rest, picker.url.full],
        ['localhost:3000', '/admin', 'http://localhost:3000/admin']);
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

test('Open in a tile menu opens plainly while Shift is held (PICK-33)', () => {
    const picker = model.parsePicker(pickerContract);
    const firefox = picker.tiles[0];
    assert.equal(keys.modeFor(keys.keymap(picker.keys), picker.held), 'private');
    assert.deepEqual(firefox.menu.find(({action}) => action === 'open').choice,
        {target: {app: 'firefox.desktop'}, options: {}});
    assert.deepEqual(firefox.modes.private, {target: {private: 'firefox.desktop'}, options: {}});
});

test('desktop IDs resolve profile and private targets', () => {
    const work = {profile: {app: 'google-chrome.desktop', id: 'Profile 1'}};
    assert.equal(model.desktopId(work), 'google-chrome.desktop');
    assert.equal(model.desktopId({private: 'firefox'}), 'firefox.desktop');
    assert.equal(model.desktopId({custom: 'x'}), null);
});

test('an older service yields an Open entry and no tile variants', () => {
    const target = {app: 'firefox.desktop'};
    const picker = model.parsePicker(JSON.stringify({
        url: {full: 'https://example.com/'},
        tiles: [{name: 'Firefox', target, capabilities: {private: true, newWindow: true}}],
    }));
    assert.deepEqual(picker.tiles[0].menu, [{action: 'open', label: 'Open', choice: {target, options: {}}}]);
    assert.equal(picker.tiles[0].modes, null);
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

const pickerCases = JSON.parse(readFileSync(new URL(
    '../../crates/wye-ui/fixtures/picker/cases.json', import.meta.url)));
for (const {name, event, hotkeys, keys: bindings, expected} of pickerCases.dispatch)
    test(name, () => {
        const map = keys.keymap(bindings);
        assert.deepEqual(keys.dispatch(map, event, hotkeys), expected);
    });

test('selection follows the shared cases (PICK-22)', () => {
    for (const [action, selected, count, expected] of pickerCases.selection)
        assert.equal(keys.select(action, selected, count), expected);
});

test('URL elision follows the shared cases (PICK-09)', () => {
    for (const [parts, max, expected] of pickerCases.elide)
        assert.deepEqual(model.truncateLink(parts, max), expected);
});

test('held modifiers track presses (KEY-13)', () => {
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

/** An St widget as far as the picker's view uses it: no layout, no theme. */
class FakeWidget {
    /**
     * Keeps the construct properties as plain fields.
     *
     * @param {object} [params] the construct properties
     */
    constructor(params = {}) {
        Object.assign(this, {children: [], clutter_text: new FakeText()}, params);
    }

    /** @param {FakeWidget} child the child to append */
    add_child(child) { this.children.push(child); }

    /** @param {FakeWidget} child the only child */
    set_child(child) { this.children = [child]; }

    /** @param {FakeWidget} child the child to drop */
    remove_child(child) { this.children = this.children.filter(other => other !== child); }

    /**
     * @param {number} x stage px
     * @param {number} y stage px
     */
    set_position(x, y) { Object.assign(this, {x, y}); }

    /** @returns {number[]} a URL line of 500 CSS px or any other widget of 150, in stage px */
    get_preferred_width() {
        return [0, (this.style_class === 'wye-url-line' ? 500 : 150) * globalThis.testScale];
    }

    /** Drops every child. */
    destroy_all_children() { this.children = []; }

    /** Accepts a signal handler that never runs. */
    connect() {}

    /** Accepts a request to hide. */
    hide() {}

    /** Accepts the end of the widget. */
    destroy() {}
}

/** A label's text, 5 CSS px per character on a display of resource scale 1. */
class FakeText {
    font_name = 'Adwaita Sans 9.9';
    text = '';

    /** @returns {number} device pixels per stage pixel */
    get_resource_scale() { return 1; }

    /** @returns {{get_pixel_size: () => number[]}} the text's layout */
    get_layout() { return {get_pixel_size: () => [this.text.length * 5 * globalThis.testScale, 10]}; }
}

test('the picker keeps its proportions when a CSS pixel is two stage pixels (PICK-05, PICK-06, PICK-09)', async () => {
    globalThis.testWidget = FakeWidget;
    const {PickerView} = await importStubbed('picker-view.js', {
        'gi://Clutter': 'export default {Orientation: {}, ActorAlign: {}, BinLayout: class {}, FixedLayout: class {}};',
        'gi://GObject': 'export default {registerClass: c => c};',
        'gi://Pango': 'export default {EllipsizeMode: {}, WrapMode: {}, SCALE: 1024};',
        'gi://St': `const Widget = globalThis.testWidget;
            export default {Widget, Label: Widget, Bin: Widget, Button: Widget, BoxLayout: Widget, Icon: Widget, ButtonMask: {}};`,
        './blur.js': 'export class Backdrop {}',
        './icons.js': 'export const gicon = () => null;',
        './menus.js': 'export const themeScale = () => globalThis.testScale;',
    });
    const picker = model.parsePicker(JSON.stringify({
        url: {full: 'https://example.org/', host: 'example.org', rest: '/'},
        tiles: Array.from({length: 4}, () => ({target: {app: 'firefox'}, icon: 'firefox',
            name: 'A browser whose name is far too long for its tile', badge: {initial: 'W', color: '#112233'}})),
        settings: {iconSize: 'medium', showUrl: true},
    }));
    /**
     * Lays the picker out at a scale factor.
     *
     * @param {number} scale stage px per CSS px
     * @returns {object} the actors' stage px divided by the scale, and the CSS lengths as written
     */
    const measured = scale => {
        globalThis.testScale = scale;
        const view = new PickerView({});
        view.build(picker, 400 * scale, {});
        const [top] = view.panel.children;
        const line = view.panel.children.find(child => child.style_class === 'wye-url-line');
        const [grid, more] = top.children;
        const [, frame, name] = view.tiles[0].children[0].children;
        const [icon, badge] = frame.children;
        return {
            tile: view.tiles[0].width / scale,
            rows: grid.children.map(row => row.children.length),
            frame: [frame.width / scale, frame.height / scale],
            badge: [badge.x / scale, badge.y / scale],
            iconCss: icon.icon_size,
            nameCss: name.style,
            name: name.text,
            more: more.children[1].height / scale,
            url: line.width / scale,
            hostCss: line.children[0].style,
        };
    };
    try {
        const single = measured(1);
        assert.deepEqual(single.frame, [32, 32]);
        assert.deepEqual(measured(2), single);
    } finally {
        delete globalThis.testScale;
        delete globalThis.testWidget;
    }
});

test('outdated tray reads leave the newer icon and open rows alone (TRAY-02, TRAY-04, TRAY-08)', async () => {
    const {Tray} = await importStubbed('tray.js', {
        'gi://GObject': 'export default {registerClass: c => c};',
        'resource:///org/gnome/shell/ui/panelMenu.js': 'export class Button {}',
        'resource:///org/gnome/shell/ui/popupMenu.js': 'export const Ornament = {};',
        './icons.js': 'export const bundled = null, gicon = null;',
        './menus.js': 'export const MenuPages = null, headingItem = null, onActivate = null, pageItem = null, shortcutLabel = null, syncStyle = null, themeScale = null;',
        './picker.js': 'export const modifiersOf = null;',
    });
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
    const {SessionHelper} = await importStubbed('session-helper.js', {
        'gi://GLib': 'export default {get_monotonic_time: () => 100, Variant: class { constructor(type, value) { Object.assign(this, {type, value}); } }};',
        'gi://St': 'export default {ClipboardType: {CLIPBOARD: 1}, Clipboard: {get_default: () => globalThis.testClipboard}};',
        'gi://Meta': 'export default {SelectionType: {SELECTION_CLIPBOARD: 1}};',
        './picker.js': 'export const modifiersOf = null;',
    });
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
