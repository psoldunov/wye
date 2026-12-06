/** @file Tests of the extension's background script against a fake browser API. */
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import vm from 'node:vm';

const SOURCE = readFileSync(new URL('./background.js', import.meta.url), 'utf8');
const PAGE = 'https://example.com/a';

/**
 * Loads background.js with a browser whose host accepts every link and whose
 * "close the tab after sending" option is on.
 *
 * @param {() => Promise<object>} getTab - What `tabs.get` answers once the host replied.
 * @returns {{click: (tab: object) => Promise<void>, removed: number[], titles: string[], update: (tab: object) => Promise<void>, expire: () => Promise<void>}}
 *   A toolbar click, the tabs removed and the tooltips set.
 */
function load(getTab) {
    const removed = [];
    const titles = [];
    const listeners = {};
    /**
     * Fakes one browser event.
     *
     * @param {string} name - The key the listener is kept under.
     * @returns {{addListener: (listener: Function) => void}} The event.
     */
    const event = name => ({
        addListener: listener => (listeners[name] = listener),
        removeListener: () => delete listeners[name],
    });
    const browser = {
        runtime: {
            getManifest: () => ({action: {default_title: 'Open Page with Wye'}}),
            sendNativeMessage: async () => ({ok: true}),
            onInstalled: event('installed'),
            onStartup: event('startup'),
            onMessage: event('message'),
        },
        action: {
            setPopup: async () => {},
            setBadgeText: async () => {},
            setTitle: async ({title}) => titles.push(title),
            onClicked: event('action'),
        },
        contextMenus: {onClicked: event('menu')},
        commands: {onCommand: event('command')},
        storage: {local: {get: async () => ({closeTabAfterSending: true})}},
        tabs: {get: getTab, remove: async id => removed.push(id), onUpdated: event('updated')},
    };
    const timers = new Map();
    vm.runInNewContext(SOURCE, {
        browser,
        console: {warn: () => {}},
        setTimeout: callback => {
            const id = Symbol();
            timers.set(id, callback);
            return id;
        },
        clearTimeout: id => timers.delete(id),
    });
    /**
     * Clicks the toolbar button and waits for the send to finish.
     *
     * @param {object} tab - The active tab.
     * @returns {Promise<void>} Resolves once every pending task has run.
     */
    const click = async tab => {
        listeners.action(tab);
        await new Promise(resolve => setImmediate(resolve));
    };
    return {
        click, removed, titles,
        update: async tab => {
            listeners.updated?.(tab.id, {status: tab.status}, tab);
            await new Promise(resolve => setImmediate(resolve));
        },
        expire: async () => {
            for (const callback of timers.values()) callback();
            await new Promise(resolve => setImmediate(resolve));
        },
    };
}

test('BEXT-03: the sent tab closes while it still shows the page', async () => {
    const {click, removed} = load(async () => ({id: 7, url: PAGE, status: 'complete'}));
    await click({id: 7, url: PAGE});
    assert.deepEqual(removed, [7]);
});

test('BEXT-03: a tab that moved on, is moving, hides its address or is gone stays open', async () => {
    const answers = [
        async () => ({id: 7, url: 'https://example.com/b'}),
        async () => ({id: 7, url: PAGE, status: 'complete', pendingUrl: 'https://example.com/b'}),
        async () => ({id: 7, url: PAGE, status: 'loading'}),
        async () => ({id: 7}),
        async () => Promise.reject(new Error('No tab with id: 7')),
    ];
    for (const answer of answers) {
        const {click, removed} = load(answer);
        await click({id: 7, url: PAGE});
        assert.deepEqual(removed, []);
    }
});

test('BEXT-01: a page without a readable address says so on the toolbar', async () => {
    const {click, removed, titles} = load(async () => ({id: 7}));
    await click({id: 7});
    assert.deepEqual(removed, []);
    assert.deepEqual(titles, ['Wye: the browser gave no address to send']);
});

test('BEXT-03: a slow sent tab closes when the same page finishes loading', async () => {
    let tab = {id: 7, url: PAGE, status: 'loading'};
    const {click, removed, update} = load(async () => tab);
    await click(tab);
    assert.deepEqual(removed, []);
    tab = {...tab, status: 'complete'};
    await update(tab);
    assert.deepEqual(removed, [7]);
});

test('BEXT-03: a slow tab stays open after navigation or a timeout', async () => {
    for (const timedOut of [false, true]) {
        let tab = {id: 7, url: PAGE, status: 'loading'};
        const {click, removed, update, expire} = load(async () => tab);
        await click(tab);
        if (timedOut) {
            await expire();
        } else {
            await update({...tab, url: 'https://example.com/other'});
        }
        tab = {...tab, status: 'complete'};
        await update(tab);
        assert.deepEqual(removed, []);
    }
});
