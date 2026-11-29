import { beforeEach, describe, expect, it, vi } from "vitest";

import type { SessionInfo } from "../api/types";
import { useConnectionStore } from "./connectionStore";
import {
  EMPTY_SESSION_BUCKET,
  getSessionBucket,
  resetListSessionsInFlight,
  useSessionStore,
} from "./sessionStore";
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

type Deferred = { resolve: (v: unknown) => void; reject: (e: unknown) => void };
let calls: Deferred[];
let sendRpc: ReturnType<typeof vi.fn>;
let fetchMock: ReturnType<typeof vi.fn>;

const flush = () => new Promise((r) => setTimeout(r, 0));

function roster(workspaceId: string, sessions: SessionInfo[]): unknown {
  return { ok: true, workspace_id: workspaceId, mounted: true, sessions };
}

beforeEach(() => {
  resetListSessionsInFlight();
  calls = [];
  sendRpc = vi.fn(
    () =>
      new Promise((resolve, reject) => {
        calls.push({ resolve, reject });
      }),
  );
  useConnectionStore.setState({ state: "connected", sendRpc } as never);
  fetchMock = vi.fn(async () => ({
    ok: true,
    status: 200,
    text: async () => JSON.stringify(roster("ws-b", [session("s-b")])),
  }));
  vi.stubGlobal("fetch", fetchMock);
  useWorkspaceStore.setState({ activeWorkspaceId: null });
  useSessionStore.setState({
    byWorkspace: {},
    deletedSessionIds: {},
  });
});

describe("sessionStore workspace bucketing", () => {
  it("routes an in-flight session/list reply to the workspace that asked", async () => {
    useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    useSessionStore.getState().listSessions();
    expect(sendRpc).toHaveBeenCalledWith("session/list", undefined, "ws-a");

    useWorkspaceStore.setState({ activeWorkspaceId: "ws-b" });
    useSessionStore.setState((s) => ({
      byWorkspace: {
        ...s.byWorkspace,
        "ws-b": { ...EMPTY_SESSION_BUCKET, sessions: [session("already-b")] },
      },
    }));

    calls[0]!.resolve({ sessions: [session("s-a")], folders: [] });
    await flush();

    const state = useSessionStore.getState();
    expect(state.byWorkspace["ws-a"].sessions.map((s) => s.id)).toEqual(["s-a"]);
    expect(getSessionBucket(state).sessions.map((s) => s.id)).toEqual([
      "already-b",
    ]);
    expect(state.byWorkspace["ws-b"].sessions.map((s) => s.id)).toEqual([
      "already-b",
    ]);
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

  it("pulls a sibling roster over HTTP without touching the active one", async () => {
    useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-a", [session("s-a")], []);

    await useSessionStore.getState().listSessionsFor("ws-b");

    expect(sendRpc).not.toHaveBeenCalled();
    expect(String(fetchMock.mock.calls[0]?.[0])).toContain(
      "/api/workspaces/ws-b/sessions",
    );
    expect(
      getSessionBucket(useSessionStore.getState()).sessions.map((s) => s.id),
    ).toEqual(["s-a"]);
    expect(
      useSessionStore.getState().byWorkspace["ws-b"].sessions.map((s) => s.id),
    ).toEqual(["s-b"]);
  });

  it("keeps rows when session/list replies without a roster (no wipe)", async () => {
    useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-a", [session("s-a")], []);

    useSessionStore.getState().listSessions();
    calls[0]!.resolve({} as never);
    await flush();

    expect(
      getSessionBucket(useSessionStore.getState()).sessions.map((s) => s.id),
    ).toEqual(["s-a"]);
  });
});
