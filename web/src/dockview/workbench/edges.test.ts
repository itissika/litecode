import { afterEach, describe, expect, it, vi } from "vitest";
import type { DockviewApi } from "dockview-react";

import { recoverDefaultLayout } from "./edges";
import { bindDockview, setActiveDockviewWorkspace } from "./host";

function brokenApi() {
  const clear = vi.fn();
  const addPanel = vi.fn();
  const api = {
    getPanel: vi.fn(() => undefined),
    getEdgeGroup: vi.fn(() => undefined),
    addEdgeGroup: vi.fn(() => ({ id: "edge-1" })),
    removeEdgeGroup: vi.fn(),
    addPanel,
    clear,
  } as unknown as DockviewApi;
  return { api, clear };
}

afterEach(() => {
  bindDockview(null, "ws-active");
  bindDockview(null, "ws-bg");
  setActiveDockviewWorkspace(null);
});

describe("edges.recoverDefaultLayout ownership", () => {
  it("allows clearing the active workspace when required rails cannot be rebuilt", () => {
    const { api, clear } = brokenApi();
    bindDockview(api, "ws-active");
    setActiveDockviewWorkspace("ws-active");

    recoverDefaultLayout(api);
    expect(clear).toHaveBeenCalledTimes(1);
  });

  it("never clears a kept-alive background workspace", () => {
    const active = brokenApi();
    const bg = brokenApi();
    bindDockview(active.api, "ws-active");
    bindDockview(bg.api, "ws-bg");
    setActiveDockviewWorkspace("ws-active");

    recoverDefaultLayout(bg.api);
    expect(bg.clear).not.toHaveBeenCalled();
  });
});
