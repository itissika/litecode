import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DockviewApi } from "dockview-react";

vi.mock("../../lib/centreChat", () => ({ noteLayoutSettled: vi.fn() }));
vi.mock("../config/popoutRestore", () => ({
  applyStagedPopoutBounds: vi.fn(),
  preparePopoutRestore: vi.fn((layout: unknown) => ({ layout, bounds: new Map() })),
  stagePopoutBounds: vi.fn(),
}));
vi.mock("../drag/bindTabDrag", () => ({ bindTabDrag: () => () => {} }));
vi.mock("../popout/orphanOverlay", () => ({ releaseOrphanRenderOverlays: vi.fn() }));
vi.mock("../popout/popoutChrome", () => ({ bindPopoutWindows: () => () => {} }));
vi.mock("./activity", () => ({
  bindWindowActivity: () => () => {},
  lastUserDockId: () => null,
}));
vi.mock("./edges", () => ({ recoverDefaultLayout: vi.fn() }));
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

import { openPanel, pendingOpenCount } from "./commands";
import {
  activeDockviewWorkspace,
  bindDockview,
  dockview,
  setActiveDockviewWorkspace,
} from "./host";
import { startWorkbench, stopWorkbench } from "./lifecycle";
import { clearLayoutRestoreGate, setLayoutFromJsonPending } from "./restoreGate";

const ACTIVE = "ws-active";
const COLD = "ws-cold";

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

const request = { id: "agent-s1", component: "agent", title: "Session" };

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
    return setTimeout(() => cb(0), 0) as unknown as number;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => clearTimeout(id));
  setActiveDockviewWorkspace(ACTIVE);
});

afterEach(() => {
  stopWorkbench(ACTIVE);
  stopWorkbench(COLD);
  bindDockview(null, COLD);
  clearLayoutRestoreGate(ACTIVE);
  clearLayoutRestoreGate(COLD);
  vi.unstubAllGlobals();
  localStorage.clear();
});

describe("startWorkbench keeps deferred opens", () => {
  it("flushes a cold workspace's queued open after its restore settles", async () => {
    openPanel(request, undefined, COLD);
    expect(pendingOpenCount(COLD)).toBe(1);

    const { api, addPanel } = fakeApi();
    startWorkbench(api, COLD);
    expect(pendingOpenCount(COLD)).toBe(1);
    expect(addPanel).not.toHaveBeenCalled();

    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(addPanel).toHaveBeenCalledTimes(1);
    expect(pendingOpenCount(COLD)).toBe(0);
  });

  it("keeps the queue across a controller swap (StrictMode remount)", () => {
    const first = fakeApi();
    startWorkbench(first.api, COLD);
    expect(pendingOpenCount(COLD)).toBe(0);

    openPanel(request, undefined, COLD);
    expect(pendingOpenCount(COLD)).toBe(1);

    const second = fakeApi();
    startWorkbench(second.api, COLD);
    expect(pendingOpenCount(COLD)).toBe(1);
    expect(second.addPanel).not.toHaveBeenCalled();
  });

  it("drops the queue only when the host is really evicted", async () => {
    openPanel(request, undefined, COLD);
    stopWorkbench(COLD);
    await new Promise((resolve) => setTimeout(resolve, 5));

    const { api, addPanel } = fakeApi();
    startWorkbench(api, COLD);
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(addPanel).not.toHaveBeenCalled();
    expect(pendingOpenCount(COLD)).toBe(0);
  });
});

describe("openPanel without an explicit workspace", () => {
  it("queues under the active workspace while it is cold", () => {
    openPanel(request);
    expect(pendingOpenCount(ACTIVE)).toBe(1);

    const { api, addPanel } = fakeApi();
    bindDockview(api, ACTIVE);
    setLayoutFromJsonPending(false, ACTIVE);
    expect(addPanel).toHaveBeenCalledTimes(1);
  });

  it("queues under the active workspace while its restore gate is closed", () => {
    const { api, addPanel } = fakeApi();
    bindDockview(api, ACTIVE);
    setLayoutFromJsonPending(true, ACTIVE);

    openPanel(request);
    expect(addPanel).not.toHaveBeenCalled();
    expect(pendingOpenCount(ACTIVE)).toBe(1);

    setLayoutFromJsonPending(false, ACTIVE);
    expect(addPanel).toHaveBeenCalledTimes(1);
  });
});

describe("background docks never claim the active slot", () => {
  it("keeps the active instance after a bare bind of a background api", () => {
    const active = fakeApi();
    const background = fakeApi();
    bindDockview(active.api, ACTIVE);
    bindDockview(background.api, COLD);

    bindDockview(background.api);

    expect(dockview()).toBe(active.api);
    expect(activeDockviewWorkspace()).toBe(ACTIVE);
  });

  it("opens a no-arg panel into the active dock, never a background one", () => {
    const active = fakeApi();
    const background = fakeApi();
    bindDockview(active.api, ACTIVE);
    bindDockview(background.api, COLD);

    openPanel({ id: "editor-a", component: "editor", title: "A" });

    expect(active.addPanel).toHaveBeenCalledTimes(1);
    expect(background.addPanel).not.toHaveBeenCalled();
  });
});
