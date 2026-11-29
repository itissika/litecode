import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DockviewApi } from "dockview-react";

vi.mock("../../lib/centreChat", () => ({ noteLayoutSettled: vi.fn() }));
vi.mock("../config/popoutRestore", () => ({
  applyStagedPopoutBounds: vi.fn(),
  preparePopoutRestore: vi.fn((layout: unknown) => ({ layout, bounds: new Map() })),
  stagePopoutBounds: vi.fn(),
}));
vi.mock("../drag/bindTabDrag", () => ({ bindTabDrag: () => () => {} }));
vi.mock("../popout/orphanOverlay", () => ({
  releaseOrphanRenderOverlays: vi.fn(),
}));
vi.mock("../popout/popoutChrome", () => ({ bindPopoutWindows: () => () => {} }));
vi.mock("./activity", () => ({
  bindWindowActivity: () => () => {},
  lastUserDockId: () => null,
}));
vi.mock("./edges", () => ({ recoverDefaultLayout: vi.fn() }));
vi.mock("./events", () => ({
  emitPanelRemoved: vi.fn(),
  onPanelRemoved: () => () => {},
}));
vi.mock("./keys", () => ({ bindWorkbenchKeys: () => () => {} }));
vi.mock("./placement", () => ({
  noteActiveGroup: vi.fn(),
  placementFor: vi.fn(() => ({ group: {}, position: { direction: null } })),
}));
vi.mock("./windows", () => ({
  bindWindowRegistry: () => () => {},
  onDidRegisterWindow: () => ({ dispose: () => {} }),
  registeredDocuments: () => [],
}));

import { noteLayoutSettled } from "../../lib/centreChat";
import { openPanel } from "./commands";
import { setActiveDockviewWorkspace } from "./host";
import { startWorkbench, stopWorkbench } from "./lifecycle";
import {
  clearLayoutRestoreGate,
  isLayoutRestoring,
  setLayoutFromJsonPending,
} from "./restoreGate";

type FrameCallback = (time: number) => void;
let frames: FrameCallback[];

function fakeApi() {
  const addPanel = vi.fn();
  const api = {
    onDidMovePanel: () => ({ dispose: () => {} }),
    onDidRemovePanel: () => ({ dispose: () => {} }),
    onDidActiveGroupChange: () => ({ dispose: () => {} }),
    activeGroup: null,
    onDidOpenPopoutWindowFail: () => ({ dispose: () => {} }),
    onDidLayoutFromJSON: () => ({ dispose: () => {} }),
    onDidLayoutChange: () => ({ dispose: () => {} }),
    fromJSON: vi.fn(),
    toJSON: () => ({ grid: {} }),
    getPanel: () => undefined,
    addPanel,
  };
  return { api: api as unknown as DockviewApi, addPanel };
}

function flushFrames(): void {
  for (const callback of frames.splice(0)) callback(0);
}

beforeEach(() => {
  localStorage.clear();
  frames = [];
  vi.stubGlobal("requestAnimationFrame", (cb: FrameCallback) => {
    frames.push(cb);
    return frames.length;
  });
  vi.stubGlobal("cancelAnimationFrame", () => {});
  setActiveDockviewWorkspace("ws-a");
});

afterEach(() => {
  stopWorkbench("ws-a");
  stopWorkbench("ws-b");
  clearLayoutRestoreGate("ws-a");
  clearLayoutRestoreGate("ws-b");
  vi.unstubAllGlobals();
  vi.mocked(noteLayoutSettled).mockClear();
  localStorage.clear();
});

describe("restoreGate is per workspace", () => {
  it("never blocks a sibling workspace while one is restoring", () => {
    const a = fakeApi();
    const b = fakeApi();
    startWorkbench(a.api, "ws-a");
    startWorkbench(b.api, "ws-b");
    flushFrames();
    expect(isLayoutRestoring("ws-a")).toBe(false);
    expect(isLayoutRestoring("ws-b")).toBe(false);

    setLayoutFromJsonPending(true, "ws-a");
    expect(isLayoutRestoring("ws-a")).toBe(true);
    expect(isLayoutRestoring("ws-b")).toBe(false);

    openPanel({ id: "p-b", component: "editor", title: "B" }, b.api, "ws-b");
    expect(b.addPanel).toHaveBeenCalledTimes(1);

    openPanel({ id: "p-a", component: "editor", title: "A" }, a.api, "ws-a");
    expect(a.addPanel).not.toHaveBeenCalled();
  });

  it("reopens the gate's workspace once it is cleared", () => {
    const a = fakeApi();
    setLayoutFromJsonPending(true, "ws-a");
    clearLayoutRestoreGate("ws-a");

    openPanel({ id: "p-a", component: "editor", title: "A" }, a.api, "ws-a");

    expect(isLayoutRestoring("ws-a")).toBe(false);
    expect(a.addPanel).toHaveBeenCalledTimes(1);
  });

  it("settles a background workspace's gate without driving the centre", () => {
    const a = fakeApi();
    const b = fakeApi();
    startWorkbench(a.api, "ws-a");
    // The user switched to B while A was still restoring.
    startWorkbench(b.api, "ws-b");
    setActiveDockviewWorkspace("ws-b");

    expect(isLayoutRestoring("ws-a")).toBe(true);
    expect(isLayoutRestoring("ws-b")).toBe(true);

    flushFrames();

    expect(isLayoutRestoring("ws-a")).toBe(false);
    expect(isLayoutRestoring("ws-b")).toBe(false);
    expect(noteLayoutSettled).toHaveBeenCalledWith("ws-b");
    expect(noteLayoutSettled).not.toHaveBeenCalledWith("ws-a");
  });
});
