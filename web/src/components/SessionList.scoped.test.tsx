/**
 * A background workspace's SessionList operates on ITS OWN workspace: every
 * mutation routes the socket first and writes that workspace's bucket, and the
 * bot directory it renders is the target workspace's, never the active one.
 */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { BotInfo, SessionInfo } from "../api/types";
import { useBotStore } from "../stores/botStore";
import { useConnectionStore } from "../stores/connectionStore";
import {
  resetDeleteSessionInFlight,
  resetListSessionsInFlight,
  useSessionStore,
} from "../stores/sessionStore";
import { useUnreadStore } from "../stores/unreadStore";
import { useWorkspaceStore } from "../stores/workspaceStore";
import { SessionList } from "./SessionList";

const routeToWorkspace = vi.hoisted(() => vi.fn(async (_wsId: string) => {}));

vi.mock("./WorkspaceList", () => ({ routeToWorkspace }));

function session(id: string, patch: Partial<SessionInfo> = {}): SessionInfo {
  return {
    id,
    project: "/p",
    updated_at: 1,
    preview: id,
    running: false,
    turn: null,
    agent_id: "default",
    api_model_id: "m",
    ...patch,
  };
}

function bot(id: string, patch: Partial<BotInfo> = {}): BotInfo {
  return {
    id,
    name: id,
    description: "",
    body: { system_prompt: "", tools: {}, allowed_subagents: [] },
    created_at: 1,
    session_id: `s-${id}`,
    position: { kind: "none" },
    sort_order: 1,
    ...patch,
  };
}

let sendRpc: ReturnType<typeof vi.fn>;

beforeEach(() => {
  window.localStorage.clear();
  resetListSessionsInFlight();
  resetDeleteSessionInFlight();
  routeToWorkspace.mockClear();
  sendRpc = vi.fn(async () => ({ sessions: [], folders: [] }));
  useConnectionStore.setState({ state: "connected", sendRpc } as never);
  useWorkspaceStore.setState({
    workspaces: [],
    activeWorkspaceId: "ws-a",
    loading: false,
    error: null,
    booted: true,
  });
  useUnreadStore.setState({ unread: {} });
  useSessionStore.setState({
    sessions: [],
    folders: [],
    byWorkspace: {},
    deletedSessionIds: {},
  } as never);
  useSessionStore.getState().syncActiveWorkspace("ws-a");
  useBotStore.setState({
    bots: [],
    botsLoading: false,
    botsError: null,
    byWorkspace: {},
  });
  useBotStore.getState().syncActiveWorkspace("ws-a");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("background SessionList mutations", () => {
  it("switches the socket first when a background row is opened", async () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-b", [session("s-b")], []);
    render(<SessionList embedded workspaceId="ws-b" />);

    fireEvent.click(screen.getByText("s-b"));

    expect(routeToWorkspace).toHaveBeenCalledWith("ws-b");
  });

  it("deletes in the target workspace bucket, leaving the active one alone", async () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-a", [session("s-a")], []);
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-b", [session("s-b")], []);

    useSessionStore.getState().deleteSession("s-b", "ws-b");
    await vi.waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith("session/delete", { id: "s-b" }),
    );

    const state = useSessionStore.getState();
    expect(state.sessions.map((s) => s.id)).toEqual(["s-a"]);
    expect(state.byWorkspace["ws-b"].sessions).toEqual([]);
  });

  it("writes renames into the target workspace bucket, not the active one", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionList("ws-a", [session("s-a")], []);
    useSessionStore.getState().onWorkspaceSessionList("ws-b", [session("s-b")], []);

    useSessionStore.getState().renameSession("s-b", "Renamed", "ws-b");

    const state = useSessionStore.getState();
    expect(state.byWorkspace["ws-b"].sessions[0].title).toBe("Renamed");
    expect(state.byWorkspace["ws-a"].sessions[0].title).toBeUndefined();
    expect(state.sessions.map((s) => s.id)).toEqual(["s-a"]);
  });

  it("moves and reorders folders inside the named workspace only", () => {
    useSessionStore.setState({
      byWorkspace: {
        "ws-a": {
          sessions: [session("s-a")],
          folders: [
            { id: "fa", name: "A", sort_order: 0 },
            { id: "fb", name: "B", sort_order: 1 },
          ],
          loading: false,
          error: null,
        },
        "ws-b": {
          sessions: [session("s-b")],
          folders: [{ id: "fc", name: "C", sort_order: 0 }],
          loading: false,
          error: null,
        },
      },
    } as never);

    useSessionStore.getState().reorderFolders(["fc"], "ws-b");
    useSessionStore.getState().deleteFolder("fb", "ws-a");

    const state = useSessionStore.getState();
    expect(state.byWorkspace["ws-a"].folders.map((f) => f.id)).toEqual(["fa"]);
    expect(state.byWorkspace["ws-b"].folders.map((f) => f.id)).toEqual(["fc"]);
  });

  it("renders the target workspace's bots, not the active workspace's", () => {
    useBotStore.getState().applyBotEvent({ event: "created", bot: bot("a") });
    useBotStore
      .getState()
      .applyBotEvent({ event: "created", bot: bot("b") }, "ws-b");

    render(<SessionList embedded workspaceId="ws-a" />);
    expect(screen.getByText("a")).toBeTruthy();
    expect(screen.queryByText("b")).toBeNull();

    cleanup();
    render(<SessionList embedded workspaceId="ws-b" />);
    expect(screen.getByText("b")).toBeTruthy();
    expect(screen.queryByText("a")).toBeNull();
  });
});
