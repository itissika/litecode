import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DockviewApi } from "dockview-react";

vi.mock("./activity", () => ({
  bindWindowActivity: () => () => {},
  lastUserDockId: () => null,
}));
vi.mock("./placement", () => ({
  noteActiveGroup: vi.fn(),
  placementFor: vi.fn(() => ({ group: {}, position: { direction: null } })),
}));

import {
  clearPendingOpens,
  openPanel,
  pendingOpenCount,
} from "./commands";
import { bindDockview, setActiveDockviewWorkspace } from "./host";
import { clearLayoutRestoreGate, setLayoutFromJsonPending } from "./restoreGate";

const WS = "ws-cold";

function fakeApi() {
  const addPanel = vi.fn();
  const api = {
    getPanel: () => undefined,
    addPanel,
    onDidMovePanel: () => ({ dispose: () => {} }),
  };
  return { api: api as unknown as DockviewApi, addPanel };
}

const request = { id: "agent-s1", component: "agent", title: "Session" };

beforeEach(() => {
  setActiveDockviewWorkspace("ws-active");
});

afterEach(() => {
  clearPendingOpens(WS);
  bindDockview(null, WS);
  clearLayoutRestoreGate(WS);
});

describe("openPanel defers instead of dropping", () => {
  it("queues for a cold workspace, then opens once its dock settles", () => {
    openPanel(request, undefined, WS);
    expect(pendingOpenCount(WS)).toBe(1);

    const { api, addPanel } = fakeApi();
    bindDockview(api, WS);
    // Still gated: a restore wipes panels added mid-fromJSON.
    setLayoutFromJsonPending(true, WS);
    expect(addPanel).not.toHaveBeenCalled();

    setLayoutFromJsonPending(false, WS);
    expect(addPanel).toHaveBeenCalledTimes(1);
    expect(pendingOpenCount(WS)).toBe(0);
  });

  it("queues while the workspace restores, then flushes on settle", () => {
    const { api, addPanel } = fakeApi();
    bindDockview(api, WS);
    setLayoutFromJsonPending(true, WS);

    openPanel(request, undefined, WS);
    expect(addPanel).not.toHaveBeenCalled();
    expect(pendingOpenCount(WS)).toBe(1);

    setLayoutFromJsonPending(false, WS);
    expect(addPanel).toHaveBeenCalledTimes(1);
  });

  it("dedupes by panel id and survives repeated clicks", () => {
    openPanel(request, undefined, WS);
    openPanel(request, undefined, WS);
    openPanel(request, undefined, WS);

    expect(pendingOpenCount(WS)).toBe(1);

    const { api, addPanel } = fakeApi();
    bindDockview(api, WS);
    setLayoutFromJsonPending(false, WS);
    expect(addPanel).toHaveBeenCalledTimes(1);
  });

  it("drops the queue when the workspace stops (never into a dead dock)", () => {
    openPanel(request, undefined, WS);
    clearPendingOpens(WS);

    const { api, addPanel } = fakeApi();
    bindDockview(api, WS);
    setLayoutFromJsonPending(false, WS);

    expect(addPanel).not.toHaveBeenCalled();
    expect(pendingOpenCount(WS)).toBe(0);
  });
});
