import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, it } from "node:test";

import { BrowserHost, type BrowserBounds, type BrowserViewHandle } from "./browser-host";
import { buildTrayTooltip, quitNeedsConfirm, trayCloseAction, TRAY_MENU_LABELS } from "./tray";
import {
  DEFAULT_TRAY_SETTINGS,
  readTraySettings,
  writeTraySettings,
  traySettingsFile,
} from "./tray-settings";

function tempDir(): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), "litecode-tray-"));
}

const MAIN_PAGE = "browser-aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const POPOUT_PAGE = "browser-bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const DOCK = "cccccccc-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const RECT = { x: 0, y: 0, width: 400, height: 300 };

type FakeView = BrowserViewHandle & { visible: boolean[]; bounds: BrowserBounds[] };

function fakeView(): FakeView {
  // Tests reset `view.bounds = []`, so push through the view's array.
  const view: FakeView = {
    webContents: {
      loadURL: () => Promise.resolve(),
      getURL: () => "https://example.com/",
      getTitle: () => "Example",
      goBack: () => undefined,
      goForward: () => undefined,
      reload: () => undefined,
      stop: () => undefined,
      canGoBack: () => false,
      canGoForward: () => false,
      executeJavaScript: () => Promise.resolve(null),
      setInputBlocked: () => undefined,
      captureSnapshot: () => Promise.resolve(""),
      close: () => undefined,
      isDestroyed: () => false,
      onNavigate: () => undefined,
      onLoading: () => undefined,
      setWindowOpenHandler: () => undefined,
    },
    visible: [],
    bounds: [],
    setBounds: (next) => view.bounds.push(next),
    setVisible: (next) => view.visible.push(next),
    setBackgroundColor: () => undefined,
    attach: () => undefined,
    detach: () => undefined,
    reparent: () => true,
  };
  return view;
}

function trayHost(views: BrowserViewHandle[]): BrowserHost {
  let next = 0;
  return new BrowserHost({
    isAllowedUrl: () => true,
    createView: () => views[next++],
    onState: () => undefined,
    moveView: () => true,
    snapshotIntervalMs: 0,
  });
}

describe("BrowserHost tray occlusion", () => {
  it("hides main-window views and restores them on show", () => {
    const view = fakeView();
    const host = trayHost([view]);
    host.create(MAIN_PAGE, "#0a0a0a");
    host.setBounds(MAIN_PAGE, RECT);
    host.setVisible(MAIN_PAGE, true);
    assert.equal(view.visible.at(-1), true);

    host.setMainWindowOccluded(true);
    assert.equal(view.visible.at(-1), false);
    assert.equal(host.isShown(MAIN_PAGE), false);

    view.bounds = [];
    host.setMainWindowOccluded(false);
    assert.equal(view.visible.at(-1), true);
    assert.deepEqual(view.bounds, [RECT]);
  });

  it("leaves popout-hosted views painted", () => {
    const main = fakeView();
    const popout = fakeView();
    const host = trayHost([main, popout]);
    host.create(MAIN_PAGE, "#0a0a0a");
    host.setBounds(MAIN_PAGE, RECT);
    host.setVisible(MAIN_PAGE, true);
    host.create(POPOUT_PAGE, "#0a0a0a");
    assert.equal(host.setHost(POPOUT_PAGE, DOCK), true);
    host.setVisible(POPOUT_PAGE, true);
    host.setBounds(POPOUT_PAGE, RECT, DOCK);
    assert.equal(popout.visible.at(-1), true);

    host.setMainWindowOccluded(true);
    assert.equal(main.visible.at(-1), false);
    assert.equal(popout.visible.at(-1), true);

    host.setMainWindowOccluded(false);
    assert.equal(main.visible.at(-1), true);
    assert.equal(popout.visible.at(-1), true);
  });

  it("keeps renderer-occluded views occluded after a restore", () => {
    const view = fakeView();
    const host = trayHost([view]);
    host.create(MAIN_PAGE, "#0a0a0a");
    host.setBounds(MAIN_PAGE, RECT);
    host.setVisible(MAIN_PAGE, true);
    host.setViewOccluded(MAIN_PAGE, true);

    host.setMainWindowOccluded(true);
    host.setMainWindowOccluded(false);
    assert.equal(view.visible.at(-1), false);

    host.setViewOccluded(MAIN_PAGE, false);
    assert.equal(view.visible.at(-1), true);
  });
});

describe("tray settings", () => {
  it("defaults to close-to-tray when the file is missing", () => {
    assert.deepEqual(readTraySettings(tempDir()), { closeToTray: true });
    assert.equal(DEFAULT_TRAY_SETTINGS.closeToTray, true);
  });

  it("round-trips closeToTray=false", () => {
    const dir = tempDir();
    writeTraySettings({ closeToTray: false }, dir);
    assert.deepEqual(readTraySettings(dir), { closeToTray: false });
    assert.equal(fs.existsSync(traySettingsFile(dir)), true);
    const leftovers = fs.readdirSync(dir).filter((name) => name.endsWith(".tmp"));
    assert.deepEqual(leftovers, [], "atomic write must not leave a temp file");
  });

  it("falls back to the default on a corrupt file", () => {
    const dir = tempDir();
    fs.writeFileSync(traySettingsFile(dir), "{ not json", "utf8");
    assert.deepEqual(readTraySettings(dir), { closeToTray: true });
  });

  it("falls back to the default on a wrong value type", () => {
    const dir = tempDir();
    fs.writeFileSync(traySettingsFile(dir), JSON.stringify({ closeToTray: "no" }), "utf8");
    assert.deepEqual(readTraySettings(dir), { closeToTray: true });
  });
});

describe("buildTrayTooltip", () => {
  it("omits the count when idle", () => {
    assert.equal(buildTrayTooltip(0), "LiteCode");
  });

  it("singularises one session", () => {
    assert.equal(buildTrayTooltip(1), "LiteCode — 1 active session");
  });

  it("pluralises several and ignores junk", () => {
    assert.equal(buildTrayTooltip(3), "LiteCode — 3 active sessions");
    assert.equal(buildTrayTooltip(-2), "LiteCode");
    assert.equal(buildTrayTooltip(Number.NaN), "LiteCode");
  });
});

describe("trayCloseAction", () => {
  it("hides to the tray when the tray is ready and close-to-tray is on", () => {
    assert.equal(
      trayCloseAction({
        quitting: false,
        trayReady: true,
        closeToTray: true,
        sessionsActive: true,
      }),
      "hide-to-tray",
    );
  });

  it("closes normally when the tray is unavailable", () => {
    assert.equal(
      trayCloseAction({
        quitting: false,
        trayReady: false,
        closeToTray: true,
        sessionsActive: false,
      }),
      "close",
    );
  });

  it("closes normally when close-to-tray is off and nothing runs", () => {
    assert.equal(
      trayCloseAction({
        quitting: false,
        trayReady: true,
        closeToTray: false,
        sessionsActive: false,
      }),
      "close",
    );
  });

  it("asks the close guard when close-to-tray is off and a session runs", () => {
    assert.equal(
      trayCloseAction({
        quitting: false,
        trayReady: true,
        closeToTray: false,
        sessionsActive: true,
      }),
      "ask-guard",
    );
  });

  it("never blocks a real quit", () => {
    assert.equal(
      trayCloseAction({
        quitting: true,
        trayReady: true,
        closeToTray: true,
        sessionsActive: true,
      }),
      "close",
    );
  });
});

describe("quitNeedsConfirm", () => {
  it("asks once while a session runs", () => {
    assert.equal(quitNeedsConfirm({ quitConfirmed: false, sessionsActive: true }), true);
  });

  it("stays quiet when idle or already confirmed", () => {
    assert.equal(quitNeedsConfirm({ quitConfirmed: false, sessionsActive: false }), false);
    assert.equal(quitNeedsConfirm({ quitConfirmed: true, sessionsActive: true }), false);
  });
});

describe("tray menu labels", () => {
  it("matches the documented items", () => {
    assert.equal(TRAY_MENU_LABELS.show, "Show LiteCode");
    assert.equal(TRAY_MENU_LABELS.sessions(2), "Active sessions: 2");
    assert.equal(TRAY_MENU_LABELS.closeToTray, "Close to tray");
    assert.equal(TRAY_MENU_LABELS.quit, "Quit");
  });
});
