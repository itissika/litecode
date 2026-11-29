import { beforeEach, describe, expect, it } from "vitest";

import { liveWorkspaceIds, useWorkbenchTierStore } from "./workbenchTierStore";

const state = () => useWorkbenchTierStore.getState();

function seed(ids: string[]): void {
  for (const id of ids) state().touch(id);
}

beforeEach(() => {
  useWorkbenchTierStore.setState({
    activeId: null,
    lruOrder: [],
    maxKeepAlive: 3,
    popoutCounts: {},
    ptyCounts: {},
    liveIds: [],
    tiers: {},
  });
});

describe("workbenchTierStore tiers", () => {
  it("puts the active workspace in tier 0 and LRU head in tier 1", () => {
    seed(["a", "b", "c", "d", "e"]);
    // lruOrder is newest-first: e, d, c, b, a.
    expect(state().getTier("e")).toBe(0);
    expect(state().getTier("d")).toBe(1);
    expect(state().getTier("c")).toBe(1);
  });

  it("evicts past the keep-alive cap into tier 2", () => {
    seed(["a", "b", "c", "d", "e"]);
    expect(state().getTier("b")).toBe(2);
    expect(state().getTier("a")).toBe(2);
    expect(liveWorkspaceIds().sort()).toEqual(["c", "d", "e"]);
  });

  it("re-touching a workspace rescues it from tier 2", () => {
    seed(["a", "b", "c", "d", "e"]);
    expect(state().getTier("a")).toBe(2);
    state().touch("a");
    expect(state().getTier("a")).toBe(0);
    expect(state().getTier("e")).toBe(1);
    expect(state().getTier("d")).toBe(1);
    expect(state().getTier("c")).toBe(2);
    expect(state().lruOrder).toEqual(["a", "e", "d", "c", "b"]);
  });

  it("reports tier 2 for an unknown workspace", () => {
    expect(state().getTier("nope")).toBe(2);
    expect(state().getTier("")).toBe(2);
  });
});

describe("workbenchTierStore eviction bans", () => {
  it("never evicts a workspace with an open popout", () => {
    seed(["a", "b", "c", "d", "e"]);
    expect(state().getTier("a")).toBe(2);
    state().setPopoutCount("a", 1);
    expect(state().getTier("a")).toBe(1);
    expect(liveWorkspaceIds()).toContain("a");
  });

  it("never evicts a workspace holding a live PTY", () => {
    seed(["a", "b", "c", "d", "e"]);
    expect(state().getTier("b")).toBe(2);
    state().setLivePtyCount("b", 2);
    expect(state().getTier("b")).toBe(1);
    expect(liveWorkspaceIds()).toContain("b");
  });

  it("keeps the ban even when every other workspace is newer", () => {
    seed(["a"]);
    state().setPopoutCount("a", 3);
    seed(["b", "c", "d", "e", "f"]);
    expect(state().lruOrder.indexOf("a")).toBe(5);
    expect(state().getTier("a")).toBe(1);
  });

  it("drops the ban once the popout or PTY count returns to zero", () => {
    seed(["a", "b", "c", "d", "e"]);
    state().setPopoutCount("a", 1);
    state().setLivePtyCount("a", 1);
    expect(state().getTier("a")).toBe(1);
    state().setPopoutCount("a", 0);
    state().setLivePtyCount("a", 0);
    expect(state().getTier("a")).toBe(2);
    expect(state().popoutCounts).toEqual({});
    expect(state().ptyCounts).toEqual({});
  });
  it("releases the tier 1 pin when every popout closes", () => {
    seed(["a", "b", "c", "d", "e"]);
    state().setPopoutCount("a", 2);
    expect(state().getTier("a")).toBe(1);
    state().setPopoutCount("a", 1);
    expect(state().getTier("a")).toBe(1);
    state().setPopoutCount("a", 0);
    expect(state().getTier("a")).toBe(2);
    expect(state().popoutCounts.a).toBeUndefined();
  });
});

describe("workbenchTierStore forget", () => {
  it("drops every trace of an unmounted workspace", () => {
    seed(["a", "b", "c", "d", "e"]);
    state().setPopoutCount("b", 1);
    state().setLivePtyCount("b", 1);
    state().forget("b");

    expect(state().lruOrder).not.toContain("b");
    expect(state().tiers.b).toBeUndefined();
    expect(state().popoutCounts.b).toBeUndefined();
    expect(state().ptyCounts.b).toBeUndefined();
    expect(liveWorkspaceIds()).not.toContain("b");
  });

  it("clears the active id when the active workspace is forgotten", () => {
    seed(["a", "b"]);
    expect(state().activeId).toBe("b");
    state().forget("b");
    expect(state().activeId).toBeNull();
  });

  it("keeps the active id when another workspace is forgotten", () => {
    seed(["a", "b"]);
    state().forget("a");
    expect(state().activeId).toBe("b");
  });
});

describe("workbenchTierStore stable mount order", () => {
  it("keeps liveIds order stable when switching between already-live workspaces", () => {
    state().touch("ws-a");
    state().touch("ws-b");
    const orderOnB = [...liveWorkspaceIds()];
    state().touch("ws-a");
    const orderBackOnA = [...liveWorkspaceIds()];
    expect(orderBackOnA).toEqual(orderOnB);
  });
});
