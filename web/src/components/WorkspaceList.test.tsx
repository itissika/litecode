import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WorkspaceListEntry } from "../api/workspaces";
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
    active_turns: false,
    ...patch,
  };
}

beforeEach(() => {
  window.localStorage.clear();
  SESSION_IDS.length = 0;
  useWorkspaceStore.setState({
    workspaces: [
      entry("ws-def", { is_default: true }),
      entry("ws-other"),
    ],
    activeWorkspaceId: "ws-def",
    openByWorkspace: {},
    loading: false,
    error: null,
    booted: true,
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
  });

  it("never flips workspace folder open/collapsed state when activation moves or rosters refresh", () => {
    render(<WorkspaceList />);

    // Default workspace starts expanded; non-default starts collapsed.
    expect(
      screen.getAllByTestId("session-list").map((node) => node.getAttribute("data-workspace-id")),
    ).toEqual(["ws-def"]);

    // Switching active workspace must NOT auto-open ws-other or collapse ws-def.
    act(() => {
      useWorkspaceStore.getState().switchTo("ws-other");
    });
    expect(
      screen.getAllByTestId("session-list").map((node) => node.getAttribute("data-workspace-id")),
    ).toEqual(["ws-def"]);

    // User manually expands ws-other and collapses ws-def.
    fireEvent.click(screen.getByTitle("/repo/ws-other"));
    fireEvent.click(screen.getByTitle("/repo/ws-def"));
    expect(
      screen.getAllByTestId("session-list").map((node) => node.getAttribute("data-workspace-id")),
    ).toEqual(["ws-other"]);

    // Daemon workspace updates and switching back preserve exact user choices.
    act(() => {
      useWorkspaceStore.getState().applyWorkspaces([
        entry("ws-def", { is_default: true }),
        entry("ws-other"),
      ]);
      useWorkspaceStore.getState().switchTo("ws-def");
    });
    expect(
      screen.getAllByTestId("session-list").map((node) => node.getAttribute("data-workspace-id")),
    ).toEqual(["ws-other"]);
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

  it("uses the local folder picker on + in local mode", async () => {
    const pickWorkspaceFolder = vi.fn(async () => "/local/new-proj");
    const addWorkspace = vi.fn(async () => {});
    useWorkspaceStore.setState({ addWorkspace });
    (window as unknown as { litecode?: Record<string, unknown> }).litecode = {
      getSessionMode: () => "local",
      pickWorkspaceFolder,
    };
    try {
      render(<WorkspaceList />);
      fireEvent.click(screen.getByRole("button", { name: "Add workspace" }));
      await vi.waitFor(() => {
        expect(pickWorkspaceFolder).toHaveBeenCalledTimes(1);
        expect(addWorkspace).toHaveBeenCalledWith("/local/new-proj");
      });
    } finally {
      delete (window as unknown as { litecode?: unknown }).litecode;
    }
  });

  it("opens RemoteFolderDialog on + in remote mode without calling local pickWorkspaceFolder", async () => {
    const pickWorkspaceFolder = vi.fn(async () => "/should/not/be/called");
    const listActiveRemoteDirs = vi.fn(async () => ({
      path: ".",
      home: "/home/dev",
      entries: [{ name: "project-a" }],
    }));
    const addWorkspace = vi.fn(async () => {});
    useWorkspaceStore.setState({ addWorkspace });
    (window as unknown as { litecode?: Record<string, unknown> }).litecode = {
      getSessionMode: () => "remote",
      pickWorkspaceFolder,
      listActiveRemoteDirs,
    };
    try {
      render(<WorkspaceList />);
      fireEvent.click(screen.getByRole("button", { name: "Add remote workspace" }));
      await vi.waitFor(() => {
        expect(listActiveRemoteDirs).toHaveBeenCalledWith(".");
      });
      expect(pickWorkspaceFolder).not.toHaveBeenCalled();
      fireEvent.click(await screen.findByText("project-a"));
      fireEvent.click(screen.getByRole("button", { name: "Add workspace" }));
      await vi.waitFor(() => {
        expect(addWorkspace).toHaveBeenCalledWith("/home/dev/project-a");
      });
    } finally {
      delete (window as unknown as { litecode?: unknown }).litecode;
    }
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
    expect(screen.getByLabelText("1 waiting for you")).toBeTruthy();
  });

  it("folds unread sessions into one blue dot only while the workspace is folded", () => {
    useUnreadStore.setState({
      unread: { "s-1": true, "s-2": true },
      wsBySession: { "s-1": "ws-def", "s-2": "ws-def" },
    });

    render(<WorkspaceList />);

    // Expanded: the session rows below already carry the unread dots.
    expect(screen.queryByLabelText("unread")).toBeNull();

    fireEvent.click(screen.getByTitle("/repo/ws-def"));

    const dots = screen.getAllByLabelText("unread");
    expect(dots).toHaveLength(1);
    expect(dots[0].getAttribute("data-workspace-unread")).toBe("true");
    expect(dots[0].textContent).toBe("");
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

  it("toggles the sidebar from its header", () => {
    const onToggle = vi.fn();
    render(<WorkspaceList onToggle={onToggle} />);

    const toggle = screen.getByRole("button", { name: "Collapse sidebar" });
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByText("Workspaces")).toBeTruthy();

    fireEvent.click(toggle);
    expect(onToggle).toHaveBeenCalledTimes(1);
  });

  it("renders only the expand toggle when collapsed", () => {
    render(<WorkspaceList collapsed onToggle={() => {}} />);

    expect(screen.getByRole("button", { name: "Expand sidebar" })).toBeTruthy();
    expect(screen.queryByText("Workspaces")).toBeNull();
    const hiddenBody = screen.getByTestId("session-list").closest("[aria-hidden='true']");
    expect(hiddenBody).toBeTruthy();
  });

  it("keeps RemoteFolderDialog open and shows error when remote mount fails", async () => {
    const listActiveRemoteDirs = vi.fn(async () => ({
      path: ".",
      home: "/home/dev",
      entries: [{ name: "bad-dir" }],
    }));
    const addWorkspace = vi.fn(async () => {
      useWorkspaceStore.setState({ error: "Permission denied" });
    });
    useWorkspaceStore.setState({ addWorkspace, error: null });
    (window as unknown as { litecode?: Record<string, unknown> }).litecode = {
      getSessionMode: () => "remote",
      listActiveRemoteDirs,
    };
    try {
      render(<WorkspaceList />);
      fireEvent.click(screen.getByRole("button", { name: "Add remote workspace" }));
      fireEvent.click(await screen.findByText("bad-dir"));
      fireEvent.click(screen.getByRole("button", { name: "Add workspace" }));
      await vi.waitFor(() => {
        expect(screen.getByRole("alert").textContent).toContain("Permission denied");
      });
    } finally {
      delete (window as unknown as { litecode?: unknown }).litecode;
    }
  });
});
