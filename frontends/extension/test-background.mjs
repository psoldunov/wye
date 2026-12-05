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
 * @returns {{click: (tab: object) => Promise<void>, removed: number[], titles: string[]}}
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
    const event = name => ({addListener: listener => (listeners[name] = listener)});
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
        tabs: {get: getTab, remove: async id => removed.push(id)},
    };
    vm.runInNewContext(SOURCE, {browser, console: {warn: () => {}}});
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
    return {click, removed, titles};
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
