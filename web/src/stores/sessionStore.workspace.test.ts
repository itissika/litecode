import { beforeEach, describe, expect, it } from "vitest";

import type { SessionInfo } from "../api/types";
import { getSessionBucket, useSessionStore } from "./sessionStore";
import { useWorkspaceStore } from "./workspaceStore";

function session(id: string, patch: Partial<SessionInfo> = {}): SessionInfo {
  return {
    id,
    project: "/p",
    updated_at: 1,
    preview: id,
    running: false,
    turn: null,
    agent_id: "a",
    api_model_id: "m",
    ...patch,
  };
}

beforeEach(() => {
  useWorkspaceStore.setState({ activeWorkspaceId: null });
  useSessionStore.setState({
    byWorkspace: {},
    deletedSessionIds: {},
    rosterHydrated: false,
    rosterError: null,
  });
});

describe("sessionStore workspace bucketing", () => {
  it("hydrates all mounted and cold workspaces atomically from daemon/roster", () => {
    useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    useSessionStore.getState().applyDaemonRoster([
      {
        workspace_id: "ws-a",
        mounted: true,
        sessions: [session("s-a")],
        folders: [{ id: "fa", name: "A", sort_order: 0 }],
        bots: [],
      },
      {
        workspace_id: "ws-b",
        mounted: false,
        sessions: [session("s-b")],
        folders: [],
        bots: [],
      },
    ]);

    const state = useSessionStore.getState();
    expect(state.rosterHydrated).toBe(true);
    expect(state.byWorkspace["ws-a"].sessions.map((s) => s.id)).toEqual(["s-a"]);
    expect(state.byWorkspace["ws-a"].folders.map((f) => f.id)).toEqual(["fa"]);
    expect(state.byWorkspace["ws-b"].sessions.map((s) => s.id)).toEqual(["s-b"]);
    expect(getSessionBucket(state).sessions.map((s) => s.id)).toEqual(["s-a"]);
  });

  it("isolates buckets across workspace switches", () => {
    useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-a", [session("s-a")], []);
    expect(
      getSessionBucket(useSessionStore.getState()).sessions.map((s) => s.id),
    ).toEqual(["s-a"]);

    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-b", [session("s-b")], []);
    expect(
      getSessionBucket(useSessionStore.getState()).sessions.map((s) => s.id),
    ).toEqual(["s-a"]);

    useWorkspaceStore.setState({ activeWorkspaceId: "ws-b" });
    expect(
      getSessionBucket(useSessionStore.getState()).sessions.map((s) => s.id),
    ).toEqual(["s-b"]);

    useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    expect(
      getSessionBucket(useSessionStore.getState()).sessions.map((s) => s.id),
    ).toEqual(["s-a"]);
  });

  it("keeps a background lifecycle event in its own bucket", () => {
    useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-a", [session("s-a")], []);
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-b", [session("s-b")], []);

    useSessionStore.getState().onWorkspaceSessionLifecycle("ws-b", {
      session_id: "s-b",
      event: "preview_updated",
      preview: "in b",
      turn: null,
    });

    expect(
      getSessionBucket(useSessionStore.getState()).sessions.map((s) => s.id),
    ).toEqual(["s-a"]);
    expect(
      useSessionStore.getState().byWorkspace["ws-b"].sessions[0].preview,
    ).toBe("in b");
    expect(
      useSessionStore.getState().byWorkspace["ws-a"].sessions[0].preview,
    ).toBe("s-a");
  });

  it("replaces stale buckets on reconnect daemon/roster", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-stale", [session("old")], []);
    useSessionStore.getState().applyDaemonRoster([
      { workspace_id: "ws-a", mounted: true, sessions: [session("fresh")], folders: [], bots: [] },
    ]);

    expect(useSessionStore.getState().byWorkspace["ws-stale"]).toBeUndefined();
    expect(useSessionStore.getState().byWorkspace["ws-a"].sessions.map((s) => s.id)).toEqual([
      "fresh",
    ]);
  });
});
