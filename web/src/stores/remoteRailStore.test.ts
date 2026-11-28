import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useRemoteRailStore } from "./remoteRailStore";

type Bridge = Record<string, unknown>;

function setBridge(bridge: Bridge | undefined): void {
  const host = window as unknown as { litecode?: unknown };
  if (bridge) host.litecode = bridge;
  else delete host.litecode;
}

function reset(): void {
  useRemoteRailStore.setState({
    sessionMode: "local",
    remoteTargets: [],
    localWorkspaces: [],
    connectingId: null,
    error: null,
  });
}

beforeEach(() => {
  setBridge(undefined);
  reset();
});

afterEach(() => {
  setBridge(undefined);
  vi.restoreAllMocks();
});

describe("remoteRailStore", () => {
  it("is a no-op in browser mode with no bridge", async () => {
    await expect(useRemoteRailStore.getState().refresh()).resolves.toBeUndefined();
    useRemoteRailStore.getState().connectRemote("t1");
    useRemoteRailStore.getState().switchBackToLocal("/w");
    await Promise.resolve();

    const state = useRemoteRailStore.getState();
    expect(state.sessionMode).toBe("local");
    expect(state.remoteTargets).toEqual([]);
    expect(state.localWorkspaces).toEqual([]);
    expect(state.connectingId).toBeNull();
    expect(state.error).toBeNull();
  });

  it("loads remote targets in local mode and connects through the bridge", async () => {
    const reconnectRemote = vi.fn(async () => ({ ok: true, mode: "remote" }));
    setBridge({
      getSessionMode: async () => "local",
      listRemoteHistory: async () => [
        { id: "t1", label: "build-box", host: "10.0.0.9", lastWorkspace: "/srv/app" },
      ],
      listLocalWorkspaces: vi.fn(async () => []),
      reconnectRemote,
      returnToLocal: vi.fn(async () => ({ ok: true })),
    });

    await useRemoteRailStore.getState().refresh();
    const loaded = useRemoteRailStore.getState();
    expect(loaded.sessionMode).toBe("local");
    expect(loaded.remoteTargets).toEqual([
      { id: "t1", label: "build-box", host: "10.0.0.9", workspace: "/srv/app" },
    ]);
    // Local mode never asks Desktop for the local roster proxy.
    expect(loaded.localWorkspaces).toEqual([]);

    await useRemoteRailStore.getState().connectRemote("t1");
    expect(reconnectRemote).toHaveBeenCalledWith("t1");
    expect(useRemoteRailStore.getState().connectingId).toBeNull();
    expect(useRemoteRailStore.getState().error).toBeNull();
  });

  it("loads local workspaces in remote mode and returns to one", async () => {
    const returnToLocal = vi.fn(async () => ({ ok: true }));
    setBridge({
      getSessionMode: async () => "remote",
      listRemoteHistory: async () => [{ id: "t1", label: "build-box", host: "h" }],
      listLocalWorkspaces: async () => [
        { workspaceId: "w1", root: "/proj/a", displayName: "a", mounted: true, activeTurns: true },
      ],
      reconnectRemote: vi.fn(async () => ({ ok: true })),
      returnToLocal,
    });

    await useRemoteRailStore.getState().refresh();
    const loaded = useRemoteRailStore.getState();
    expect(loaded.sessionMode).toBe("remote");
    expect(loaded.localWorkspaces).toEqual([
      { workspaceId: "w1", root: "/proj/a", displayName: "a", mounted: true, activeTurns: true },
    ]);

    await useRemoteRailStore.getState().switchBackToLocal("/proj/a");
    expect(returnToLocal).toHaveBeenCalledWith("/proj/a");
    expect(useRemoteRailStore.getState().error).toBeNull();
  });

  it("surfaces a rejected connect and keeps the rail usable", async () => {
    setBridge({
      getSessionMode: async () => "local",
      listRemoteHistory: async () => [],
      reconnectRemote: async () => {
        throw new Error("ssh handshake failed");
      },
    });

    await useRemoteRailStore.getState().refresh();
    await useRemoteRailStore.getState().connectRemote("t1");
    const state = useRemoteRailStore.getState();
    expect(state.connectingId).toBeNull();
    expect(state.error).toBe("ssh handshake failed");
  });

  it("reports a failed connect without throwing", async () => {
    setBridge({
      getSessionMode: async () => "local",
      listRemoteHistory: async () => [],
      reconnectRemote: async () => ({ ok: false, mode: "remote" }),
    });

    await useRemoteRailStore.getState().refresh();
    await useRemoteRailStore.getState().connectRemote("t1");
    expect(useRemoteRailStore.getState().error).toBe("Remote connect failed");
  });
});
