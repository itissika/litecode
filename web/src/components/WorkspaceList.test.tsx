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

vi.mock("./WorkspaceUsage", () => ({
  WorkspaceUsage: () => <div data-testid="workspace-usage" />,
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

  it("paints the active workspace at the visibility tier and session height", () => {
    render(<WorkspaceList />);

    const row = screen
      .getByTitle("/repo/ws-def")
      .closest("[data-workspace-active]");
    expect(row?.getAttribute("data-workspace-active")).toBe("true");
    expect(row?.className).toContain("h-9");
    expect(row?.className).toContain("bg-(--_dk-ix-bg-selected)");
    expect(row?.className).not.toContain("rounded");
  });

  it("moves workspace unmount to right-click context menu with no inline button", () => {
    render(<WorkspaceList />);

    expect(screen.queryByLabelText("Unmount workspace")).toBeNull();

    // Right-clicking the permanent default workspace offers no unmount action.
    fireEvent.contextMenu(screen.getByTitle("/repo/ws-def"));
    expect(screen.queryByRole("menuitem", { name: "Unmount workspace" })).toBeNull();

    // Right-clicking a non-default workspace opens the unmount menu item.
    fireEvent.contextMenu(screen.getByTitle("/repo/ws-other"));
    expect(screen.getByRole("menuitem", { name: "Unmount workspace" })).toBeTruthy();
  });

  it("offers Disconnect SSH in the right-click menu for active remote SSH workspaces", () => {
    const switchBackToLocal = vi.fn(async () => {});
    useRemoteRailStore.setState({
      sessionMode: "remote",
      remoteTargets: [],
      localWorkspaces: [],
      connectingId: null,
      error: null,
      refresh: vi.fn(async () => {}),
      switchBackToLocal,
    });

    render(<WorkspaceList />);
    fireEvent.contextMenu(screen.getByTitle("/repo/ws-def"));
    const disconnect = screen.getByRole("menuitem", { name: "Disconnect SSH" });
    fireEvent.click(disconnect);
    expect(switchBackToLocal).toHaveBeenCalledTimes(1);
  });

  it("moves workspace usage into the right-click menu with no inline button", () => {
    render(<WorkspaceList />);

    expect(screen.queryByLabelText("Usage")).toBeNull();

    fireEvent.contextMenu(screen.getByTitle("/repo/ws-def"));
    expect(screen.getByRole("menuitem", { name: "Usage" })).toBeTruthy();
  });

  it("opens workspace usage from the context menu", () => {
    render(<WorkspaceList />);

    fireEvent.contextMenu(screen.getByTitle("/repo/ws-def"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Usage" }));
    expect(screen.getByTestId("workspace-usage")).toBeTruthy();
  });

  it("keeps the asking count but drops the running count", () => {
    useWorkspaceBadgesStore.setState({
      byWorkspace: {
        "ws-def": { running: ["s-1"], asking: ["s-2"], updatedAt: 1 },
      },
    });

    render(<WorkspaceList />);
    expect(screen.queryByLabelText("1 running")).toBeNull();
    expect(screen.getByLabelText("1 waiting for you").className).toContain(
      "bg-(--_dk-amber-500)",
    );
  });

  it("folds unread sessions into one blue workspace dot", () => {
    useUnreadStore.setState({
      unread: { "s-1": true, "s-2": true },
      wsBySession: { "s-1": "ws-def", "s-2": "ws-def" },
    });

    render(<WorkspaceList />);

    const dots = screen.getAllByLabelText("unread");
    expect(dots).toHaveLength(1);
    expect(dots[0].getAttribute("data-workspace-unread")).toBe("true");
    expect(dots[0].textContent).toBe("");
    expect(dots[0].className).toContain("h-1.5");
    expect(dots[0].className).toContain("bg-(--_dk-cat-blue)");
  });

  it("prioritizes asking count over the unread dot in the same slot", () => {
    useWorkspaceBadgesStore.setState({
      byWorkspace: {
        "ws-def": { running: [], asking: ["s-2"], updatedAt: 1 },
      },
    });
    useUnreadStore.setState({
      unread: { "s-1": true },
      wsBySession: { "s-1": "ws-def" },
    });

    render(<WorkspaceList />);

    expect(screen.getByLabelText("1 waiting for you")).toBeTruthy();
    expect(screen.queryByLabelText("unread")).toBeNull();
  });

  it("renders no zero-mount hint when the roster is populated", () => {
    render(<WorkspaceList />);

    expect(screen.queryByTestId("rail-empty-hint")).toBeNull();
    expect(screen.getByText("Workspaces")).toBeTruthy();
  });

  it("puts the sidebar toggle left of the Workspaces title", () => {
    const onToggle = vi.fn();
    render(<WorkspaceList onToggle={onToggle} />);

    const toggle = screen.getByRole("button", { name: "Collapse sidebar" });
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(toggle.classList.contains("shell-rail-toggle")).toBe(true);
    expect(toggle.classList.contains("panel-head-button")).toBe(false);
    expect(toggle.querySelector("svg")?.getAttribute("width")).toBe("14");
    expect(toggle.nextElementSibling?.textContent).toBe("Workspaces");

    fireEvent.click(toggle);
    expect(onToggle).toHaveBeenCalledTimes(1);
  });

  it("renders only the expand toggle when collapsed", () => {
    render(<WorkspaceList collapsed onToggle={() => {}} />);

    const toggle = screen.getByRole("button", { name: "Expand sidebar" });
    expect(toggle.classList.contains("shell-rail-toggle")).toBe(true);
    expect(toggle.classList.contains("panel-head-button")).toBe(false);
    expect(toggle.querySelector("svg")?.getAttribute("width")).toBe("14");
    expect(screen.queryByText("Workspaces")).toBeNull();
    const hiddenBody = screen.getByTestId("session-list").closest("[aria-hidden='true']");
    expect(hiddenBody?.classList.contains("hidden")).toBe(true);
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
    // The remote icon carries the distinction; no SSH text is repeated.
    expect(screen.queryByText("SSH · 10.0.0.2")).toBeNull();
  });
});
