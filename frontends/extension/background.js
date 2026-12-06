// Wye's browser extension (BEXT-01 to BEXT-06, IN-05): sends a link or the
// page to Wye through the native-messaging host `dev.soldunov.wye`
// (`wye-native-host`), which hands it to the Wye service.
//
// Shared by Firefox (event page) and Chromium (service worker). Every
// listener is registered at the top level so a restarted background still
// hears the event that woke it.
"use strict";

const api = globalThis.browser ?? globalThis.chrome;

const HOST = "dev.soldunov.wye";
const MENU_LINK = "wye-open-link";
const MENU_PAGE = "wye-open-page";
const COMMAND_PAGE = "open-page";
const SETUP_POPUP = "popup.html";
const ERROR_BADGE = "!";
// BEXT-03, stored in storage.local; off by default.
const OPTION_CLOSE_TAB = "closeTabAfterSending";

// BEXT-01: the context-menu entries.
async function createMenus() {
  await api.contextMenus.removeAll();
  api.contextMenus.create({
    id: MENU_LINK,
    title: "Open Link with Wye",
    contexts: ["link"],
  });
  api.contextMenus.create({
    id: MENU_PAGE,
    title: "Open Page with Wye",
    contexts: ["page"],
  });
}

// BEXT-05: the keys held during the click, as the browser names them
// (Firefox reports them; Chromium does not, so `null` lets Wye probe).
function heldKeys(clickData) {
  const modifiers = clickData?.modifiers;
  return Array.isArray(modifiers) ? modifiers : null;
}

// The manifest's tooltip. An empty title would show the extension's name in
// Firefox instead.
const DEFAULT_TITLE = api.runtime.getManifest().action.default_title;
const MISSING_TITLE = "Wye: the helper is not installed";

// BEXT-06: without a host, the toolbar button opens the setup popup. The
// tooltip follows, so an earlier error does not outlive the state it was for.
async function showHostState(installed) {
  await api.action.setPopup({ popup: installed ? "" : SETUP_POPUP });
  await api.action.setBadgeText({ text: installed ? "" : ERROR_BADGE });
  await api.action.setTitle({ title: installed ? DEFAULT_TITLE : MISSING_TITLE });
}

async function showError(message) {
  await api.action.setBadgeText({ text: ERROR_BADGE });
  await api.action.setTitle({ title: `Wye: ${message}` });
}

async function clearError() {
  await api.action.setBadgeText({ text: "" });
  await api.action.setTitle({ title: DEFAULT_TITLE });
}

/**
 * Reads the "close the tab after sending" option (BEXT-03).
 *
 * @returns {Promise<boolean>} Whether the user switched it on.
 */
async function closeTabAfterSending() {
  const stored = await api.storage.local.get(OPTION_CLOSE_TAB);
  return stored[OPTION_CLOSE_TAB] === true;
}

/** How long to wait for the sent page to finish loading (BEXT-03). */
const CLOSE_TAB_WAIT_MS = 5000;

/**
 * Checks if the tab still shows the address sent to Wye.
 *
 * @param {{url?: string, pendingUrl?: string}} tab - The latest browser snapshot.
 * @param {string} url - The sent address.
 * @returns {boolean} Whether the committed and any visible pending address match.
 */
function showsSentPage(tab, url) {
  return tab.url === url && (tab.pendingUrl ?? url) === url;
}

/**
 * Waits for the sent page to finish loading or for the tab to move on.
 * The listener is needed only during this short-lived send. Recheck after
 * subscribing in case loading finished between the first read and subscription.
 *
 * @param {number} tabId - The tab the page was sent from.
 * @param {string} url - The sent address.
 * @returns {Promise<boolean>} Whether this page finished before the timeout.
 */
async function waitForSentPage(tabId, url) {
  let listener;
  let timeout;
  try {
    return await new Promise((resolve, reject) => {
      listener = (id, _changes, tab) => {
        if (id !== tabId) return;
        if (!showsSentPage(tab, url)) {
          resolve(false);
        } else if (tab.status === "complete") {
          resolve(true);
        }
      };
      api.tabs.onUpdated.addListener(listener);
      timeout = setTimeout(() => resolve(false), CLOSE_TAB_WAIT_MS);
      api.tabs.get(tabId).then(tab => listener(tabId, {}, tab), reject);
    });
  } finally {
    clearTimeout(timeout);
    api.tabs.onUpdated.removeListener(listener);
  }
}

/**
 * Closes the tab a page was sent from, unless it has moved on (BEXT-03).
 * Wait for loading to finish because Chromium can show the committed
 * address while withholding a cross-origin pending address.
 *
 * @param {number} tabId - The tab the page was sent from.
 * @param {string} url - The address that was sent.
 * @returns {Promise<void>}
 */
async function closeSentTab(tabId, url) {
  try {
    let tab = await api.tabs.get(tabId);
    if (!showsSentPage(tab, url)) return;
    if (tab.status === "loading" && await waitForSentPage(tabId, url)) {
      tab = await api.tabs.get(tabId);
    }
    if (tab.status === "complete" && showsSentPage(tab, url)) {
      await api.tabs.remove(tabId);
    }
  } catch (error) {
    console.warn("Wye: the sent tab was not closed", error);
  }
}

// Is the host installed? A ping never opens anything.
async function pingHost() {
  try {
    const reply = await api.runtime.sendNativeMessage(HOST, { ping: true });
    return reply?.ok === true;
  } catch {
    return false;
  }
}

async function checkHost() {
  await showHostState(await pingHost());
}

/**
 * Sends an address to Wye and shows the outcome on the toolbar button.
 *
 * @param {string | undefined} url - The address; browser pages that hide it
 *   give none, and the toolbar says so.
 * @param {string[] | null} modifiers - The keys held, or null to let Wye ask.
 * @param {"page" | "link"} pageOrLink - What was chosen (BEXT-01).
 * @param {{id?: number} | undefined} tab - The tab it was sent from.
 * @returns {Promise<void>}
 */
async function send(url, modifiers, pageOrLink, tab) {
  if (!url) {
    await showError("the browser gave no address to send");
    return;
  }
  let reply;
  try {
    reply = await api.runtime.sendNativeMessage(HOST, { url, modifiers, pageOrLink });
  } catch (error) {
    console.warn("Wye: the native host is missing or failed", error);
    // BEXT-06: a rejection alone does not mean the host is missing; Chromium
    // also rejects when the host started and then exited. Only a failed ping
    // means "not installed". State first, then the error, so the badge stays.
    if (await pingHost()) {
      await showHostState(true);
      await showError(`the helper failed (${error?.message ?? "it stopped unexpectedly"})`);
    } else {
      await showHostState(false);
    }
    return;
  }
  await showHostState(true);
  if (reply?.ok !== true) {
    await showError(reply?.error ?? "no answer from Wye");
    return;
  }
  await clearError();
  if (pageOrLink === "page" && tab?.id !== undefined && (await closeTabAfterSending())) {
    await closeSentTab(tab.id, url);
  }
}

async function activeTab() {
  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  return tab;
}

api.runtime.onInstalled.addListener(() => {
  createMenus();
  checkHost();
});

api.runtime.onStartup.addListener(() => {
  createMenus();
  checkHost();
});

api.contextMenus.onClicked.addListener((info, tab) => {
  if (info.menuItemId === MENU_LINK) {
    send(info.linkUrl, heldKeys(info), "link", tab);
  } else if (info.menuItemId === MENU_PAGE) {
    send(info.pageUrl ?? tab?.url, heldKeys(info), "page", tab);
  }
});

// BEXT-01: the toolbar button sends the page (only fires without a popup).
api.action.onClicked.addListener((tab, clickData) => {
  send(tab.url, heldKeys(clickData), "page", tab);
});

// BEXT-02: the browser-level shortcut. The keys of the shortcut itself are
// down, so they do not count as held.
api.commands.onCommand.addListener(async (command, tab) => {
  if (command !== COMMAND_PAGE) {
    return;
  }
  const target = tab ?? (await activeTab());
  send(target?.url, [], "page", target);
});

// The setup popup asks to check again after installing the host.
api.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message?.type !== "check-host") {
    return false;
  }
  pingHost().then(async (installed) => {
    await showHostState(installed);
    sendResponse({ installed });
  });
  return true;
});
