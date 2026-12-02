import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WireEnvelope } from "../api/agentWs";
import type { SessionInfo } from "../api/types";
import type { WorkspaceListEntry } from "../api/workspaces";
import { getActiveWorkspaceId } from "../api/auth";
// Warm the lazy per-workspace store graph so switches settle inside the test.
import "./engineStore";
import "./gitStore";
import "./knowledgeStore";
import "./messageStore";
import "./telemetryStore";
import "./treeStore";
import "./turnStore";
import { useBotStore } from "./botStore";
import { useConnectionStore } from "./connectionStore";
import { useSessionStore } from "./sessionStore";
import { markUnread, unreadCountForWorkspace, useUnreadStore } from "./unreadStore";
import { useWorkbenchTierStore } from "./workbenchTierStore";
import { useWorkspaceBadgesStore } from "./workspaceBadges";
import {
  isWorkspaceFolderOpen,
  useWorkspaceStore,
  WORKSPACE_FOLDERS_OPEN_KEY,
} from "./workspaceStore";

const ACTIVE_KEY = "litecode-active-workspace-v1";
const ws = () => useWorkspaceStore.getState();

function entry(
  id: string,
  patch: Partial<WorkspaceListEntry> = {},
): WorkspaceListEntry {
  return {
    workspace_id: id,
    root: `/repo/${id}`,
    display_name: id,
    last_opened_at: 1,
    pinned: false,
    sort_index: 0,
    mounted: true,
    active_turns: false,
    ...patch,
  };
}

function session(id: string, patch: Partial<SessionInfo> = {}): SessionInfo {
  return {
    id,
    project: "/repo/w1",
    updated_at: 1,
    preview: id,
    running: false,
    turn: null,
    agent_id: "default",
    api_model_id: "m",
    ...patch,
  };
}

/** Sibling pushes carry their origin workspace at the envelope top level. */
function envelope(
  workspaceId: string,
  params: Record<string, unknown>,
): WireEnvelope {
  return {
    method: "session/lifecycle",
    workspace_id: workspaceId,
    params,
  } as unknown as WireEnvelope;
}

beforeEach(() => {
  window.localStorage.clear();
  useWorkspaceStore.setState({
    workspaces: [],
    activeWorkspaceId: null,
    openByWorkspace: {},
    loading: false,
    error: null,
    booted: false,
  });
  useWorkspaceBadgesStore.setState({ byWorkspace: {} });
  useUnreadStore.setState({ unread: {}, wsBySession: {} });
  useWorkbenchTierStore.setState({
    activeId: null,
    lruOrder: [],
    maxKeepAlive: 3,
    popoutCounts: {},
    ptyCounts: {},
    liveIds: [],
    tiers: {},
  });
  useSessionStore.setState({ byWorkspace: {}, rosterHydrated: false, rosterError: null });
  useBotStore.setState({ byWorkspace: {} });
});

afterEach(async () => {
  await new Promise((resolve) => setTimeout(resolve, 0));
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("daemon/roster & applyWorkspaces", () => {
  it("hydrates mounted + cold workspaces, sessions, folders, and bots from a single daemon/roster push", () => {
    useConnectionStore.getState().dispatchEnvelope({
      method: "daemon/roster",
      params: {
        workspaces: [entry("w1", { is_default: true }), entry("w2", { mounted: false })],
        rosters: [
          {
            workspace_id: "w1",
            mounted: true,
            sessions: [session("s1")],
            folders: [{ id: "f1", name: "Work", sort_order: 0 }],
            bots: [],
          },
          {
            workspace_id: "w2",
            mounted: false,
            sessions: [session("s2")],
            folders: [],
            bots: [],
          },
        ],
      },
    } as unknown as WireEnvelope);

    expect(ws().activeWorkspaceId).toBe("w1");
    expect(ws().booted).toBe(true);
    expect(useSessionStore.getState().byWorkspace.w1?.sessions.map((r) => r.id)).toEqual(["s1"]);
    expect(useSessionStore.getState().byWorkspace.w2?.sessions.map((r) => r.id)).toEqual(["s2"]);
  });

  it("moves activeWorkspaceId A -> B when daemon/workspaces marks A cold", () => {
    ws().applyHello([entry("w1"), entry("w2")], "w1");

    ws().applyWorkspaces([entry("w1", { mounted: false }), entry("w2")]);

    expect(ws().activeWorkspaceId).toBe("w2");
  });

  it("keeps activeWorkspaceId when every roster row goes cold (1 -> 0)", () => {
    ws().applyHello([entry("w1")], "w1");

    ws().applyWorkspaces([entry("w1", { mounted: false })]);

    expect(ws().activeWorkspaceId).toBe("w1");
  });

  it("persists workspace folder open/collapsed state independently of activeWorkspaceId", () => {
    const wDef = entry("w-def", { is_default: true });
    const wOther = entry("w-other");
    ws().applyHello([wDef, wOther], "w-def");

    expect(isWorkspaceFolderOpen(wDef, ws().openByWorkspace)).toBe(true);
    expect(isWorkspaceFolderOpen(wOther, ws().openByWorkspace)).toBe(false);

    ws().toggleWorkspaceOpen("w-other", false);
    ws().toggleWorkspaceOpen("w-def", true);
    expect(JSON.parse(window.localStorage.getItem(WORKSPACE_FOLDERS_OPEN_KEY) ?? "{}")).toEqual({
      "w-other": true,
      "w-def": false,
    });

    ws().switchTo("w-other");
    ws().applyWorkspaces([wDef, wOther]);
    expect(isWorkspaceFolderOpen(wDef, ws().openByWorkspace)).toBe(false);
    expect(isWorkspaceFolderOpen(wOther, ws().openByWorkspace)).toBe(true);
  });
});

describe("workspaceStore cold rows", () => {
  it("ignores a switch to a registered but unmounted workspace (P1-2)", () => {
    ws().applyHello([entry("w1"), entry("w2", { mounted: false })], "w1");

    ws().switchTo("w2");

    expect(ws().activeWorkspaceId).toBe("w1");
    expect(window.localStorage.getItem(ACTIVE_KEY)).toBe("w1");
    expect(getActiveWorkspaceId()).toBe("w1");
  });
});

describe("workspaceStore applyHello", () => {
  it("trusts the hello workspace id and routes HTTP at it", () => {
    ws().applyHello([entry("w1"), entry("w2")], "w2");

    expect(ws().activeWorkspaceId).toBe("w2");
    expect(getActiveWorkspaceId()).toBe("w2");
    expect(window.localStorage.getItem(ACTIVE_KEY)).toBe("w2");
    expect(useWorkbenchTierStore.getState().getTier("w2")).toBe(0);
  });

  it("falls back to the first mounted workspace for an unknown id", () => {
    ws().applyHello([entry("w1", { mounted: false }), entry("w2")], "gone");

    expect(ws().activeWorkspaceId).toBe("w2");
    expect(getActiveWorkspaceId()).toBe("w2");
  });

  it("mounts the hello workspace as the only live tier (P0-1)", () => {
    ws().applyHello([entry("w1")], "w1");

    const tiers = useWorkbenchTierStore.getState();
    expect(tiers.lruOrder).not.toContain("default");
    expect(tiers.tiers.default).toBeUndefined();
    expect(tiers.liveIds).toEqual(["w1"]);
  });

  it("keeps the last roster when hello carries an empty payload (invariant)", () => {
    window.localStorage.setItem(ACTIVE_KEY, "stale-ws");
    useWorkspaceStore.setState({ activeWorkspaceId: "stale-ws" });
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});

    ws().applyHello([], null);

    expect(logged).toHaveBeenCalled();
    expect(ws().activeWorkspaceId).toBe("stale-ws");
    expect(window.localStorage.getItem(ACTIVE_KEY)).toBe("stale-ws");
    logged.mockRestore();
  });
});

describe("workspaceStore switchTo", () => {
  it("moves the active id, the request header and the persisted key", () => {
    ws().applyHello([entry("w1"), entry("w2")], "w2");

    ws().switchTo("w1");

    expect(ws().activeWorkspaceId).toBe("w1");
    expect(getActiveWorkspaceId()).toBe("w1");
    expect(window.localStorage.getItem(ACTIVE_KEY)).toBe("w1");
    expect(useWorkbenchTierStore.getState().getTier("w1")).toBe(0);
    expect(useWorkbenchTierStore.getState().getTier("w2")).toBe(1);
  });

  it("is a no-op for the already-active workspace", () => {
    ws().applyHello([entry("w1"), entry("w2")], "w2");

    ws().switchTo("w2");

    expect(ws().activeWorkspaceId).toBe("w2");
    expect(window.localStorage.getItem(ACTIVE_KEY)).toBe("w2");
  });
});

describe("sibling workspace events", () => {
  it("updates badges without clobbering the active session store", () => {
    ws().applyHello([entry("w1"), entry("w2")], "w1");
    const active = [session("s-active")];
    useSessionStore.getState().onWorkspaceSessionList("w1", active, []);

    useConnectionStore
      .getState()
      .dispatchEnvelope(
        envelope("w2", {
          session_id: "s2",
          event: "turn_started",
          turn: { turn_id: "t2" },
        }),
      );

    expect(useSessionStore.getState().byWorkspace.w1?.sessions).toEqual(active);
    const badge = useWorkspaceBadgesStore.getState().byWorkspace.w2;
    expect(badge.running).toEqual(["s2"]);
    expect(useWorkspaceBadgesStore.getState().getSummary("w2").runningCount).toBe(1);
  });

  it("marks a finished background turn as unread for its own workspace", () => {
    ws().applyHello([entry("w1"), entry("w2")], "w1");

    useConnectionStore
      .getState()
      .dispatchEnvelope(
        envelope("w2", { session_id: "s2", event: "turn_finished", turn: null }),
      );

    expect(unreadCountForWorkspace("w2")).toBe(1);
    expect(unreadCountForWorkspace("w1")).toBe(0);
  });
});

describe("unreadCountForWorkspace", () => {
  it("isolates counts per workspace", () => {
    markUnread("s1", "w1");
    markUnread("s2", "w2");
    markUnread("s3", "w1");
    markUnread("s4");

    expect(unreadCountForWorkspace("w1")).toBe(2);
    expect(unreadCountForWorkspace("w2")).toBe(1);
    expect(unreadCountForWorkspace("w3")).toBe(0);
    expect(unreadCountForWorkspace("")).toBe(0);
  });
});
