import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { activeDockviewWorkspace, setActiveDockviewWorkspace } from "../dockview/workbench/host";
import type { WorkspaceListEntry } from "../api/workspaces";
import { useWorkspaceStore } from "./workspaceStore";

function entry(id: string): WorkspaceListEntry {
  return {
    workspace_id: id,
    root: `/repo/${id}`,
    display_name: id,
    last_opened_at: 1,
    pinned: false,
    sort_index: 0,
    mounted: true,
    active_turns: false,
  };
}

/** Dockview routing must never lag the store: opens are fired inside `set`. */
describe("active dock workspace follows workspaceStore", () => {
  beforeEach(() => {
    localStorage.clear();
    useWorkspaceStore.setState({
      workspaces: [],
      activeWorkspaceId: null,
      loading: false,
      error: null,
      booted: false,
    });
    setActiveDockviewWorkspace(null);
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({ ok: true, json: async () => ({}) })),
    );
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    localStorage.clear();
  });

  it("switches synchronously on switchTo, before the commit is observable", () => {
    useWorkspaceStore.setState({
      workspaces: [entry("w1"), entry("w2")],
      activeWorkspaceId: "w1",
      booted: true,
    });
    setActiveDockviewWorkspace("w1");

    useWorkspaceStore.getState().switchTo("w2");

    expect(activeDockviewWorkspace()).toBe("w2");
    expect(useWorkspaceStore.getState().activeWorkspaceId).toBe("w2");
  });

  it("tracks applyHello", () => {
    useWorkspaceStore.getState().applyHello([entry("w1"), entry("w2")], "w2");

    expect(activeDockviewWorkspace()).toBe("w2");
  });

  it("tracks applyWorkspaces when daemon pushes a mounted workspace", () => {
    useWorkspaceStore.getState().applyWorkspaces([entry("w3")]);

    expect(activeDockviewWorkspace()).toBe("w3");
    expect(useWorkspaceStore.getState().activeWorkspaceId).toBe("w3");
  });
});
