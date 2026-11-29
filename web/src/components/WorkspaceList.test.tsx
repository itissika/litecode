import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WorkspaceListEntry } from "../api/workspaces";
import { useRemoteRailStore } from "../stores/remoteRailStore";
import { useSessionStore } from "../stores/sessionStore";
import { useUnreadStore } from "../stores/unreadStore";
import { useWorkspaceBadgesStore } from "../stores/workspaceBadges";
import { useWorkspaceStore } from "../stores/workspaceStore";
import { WorkspaceList } from "./WorkspaceList";

const SESSION_IDS: string[] = [];

vi.mock("./SessionList", () => ({
  SessionList: ({ workspaceId, depth }: { workspaceId?: string; depth?: number }) => {
    SESSION_IDS.push(workspaceId ?? "");
    return <div data-testid="session-list" data-workspace-id={workspaceId} data-depth={depth} />;
  },
}));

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
    is_default: false,
    active_turns: 0,
    ...patch,
  };
}

beforeEach(() => {
  SESSION_IDS.length = 0;
  useWorkspaceStore.setState({
    workspaces: [
      entry("ws-def", { is_default: true }),
      entry("ws-other"),
    ],
    activeWorkspaceId: "ws-def",
    loading: false,
    error: null,
    booted: true,
  });
  useRemoteRailStore.setState({
    sessionMode: "local",
    remoteTargets: [],
    localWorkspaces: [],
    connectingId: null,
    error: null,
    refresh: vi.fn(async () => {}),
  });
  useWorkspaceBadgesStore.setState({ byWorkspace: {} });
  useUnreadStore.setState({ unread: {}, wsBySession: {} });
  useSessionStore.setState({ sessions: [] } as never);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("WorkspaceList unified roster", () => {
  it("renders the same SessionList for the active and every background row", () => {
    render(<WorkspaceList />);

    expect(screen.getAllByTestId("session-list")).toHaveLength(1);
    // Expanding the background row uses the identical embedded list.
    fireEvent.click(screen.getByTitle("/repo/ws-other"));

    const lists = screen.getAllByTestId("session-list");
    expect(lists).toHaveLength(2);
    expect(lists.map((node) => node.getAttribute("data-workspace-id"))).toEqual([
      "ws-def",
      "ws-other",
    ]);
    expect(lists.map((node) => node.getAttribute("data-depth"))).toEqual(["1", "1"]);
    // Inline tree nesting: no fixed-height sub-pane wrapper around SessionList.
    expect(lists[0].parentElement?.className ?? "").not.toContain("h-[min(");
  });

  it("hides the unmount button for the permanent default workspace only", () => {
    render(<WorkspaceList />);

    expect(screen.queryByLabelText("Unmount workspace")).toBeTruthy();
    expect(screen.getAllByLabelText("Unmount workspace")).toHaveLength(1);
    expect(
      screen.queryByLabelText("Unmount blocked: workspace has active turns"),
    ).toBeNull();
  });

  it("renders no zero-mount hint when the roster is populated", () => {
    render(<WorkspaceList />);

    expect(screen.queryByTestId("rail-empty-hint")).toBeNull();
    expect(screen.getByText("Workspaces")).toBeTruthy();
  });

  it("renders remote SSH targets as peer top-level workspace rows without a separate section", () => {
    useRemoteRailStore.setState({
      sessionMode: "local",
      remoteTargets: [{ id: "ssh-1", label: "devbox", host: "10.0.0.2" }],
      localWorkspaces: [],
      connectingId: null,
      error: null,
      refresh: vi.fn(async () => {}),
    });

    render(<WorkspaceList />);

    expect(screen.queryByTestId("rail-remote-targets")).toBeNull();
    expect(screen.queryByTestId("rail-local-bridges")).toBeNull();
    expect(screen.getByText("devbox")).toBeTruthy();
    expect(screen.getByText("SSH · 10.0.0.2")).toBeTruthy();
  });
});
