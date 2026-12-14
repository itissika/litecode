import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WorkspaceListEntry } from "../../../api/workspaces";
import { useSettingsStore } from "../../../stores/settingsStore";
import { useSessionStore } from "../../../stores/sessionStore";
import { EMPTY_SLICE, useTurnStore } from "../../../stores/turnStore";
import { useWorkspaceStore } from "../../../stores/workspaceStore";
import { WorkspaceSettingsPage } from "./WorkspaceSettingsPage";

// The four cards are stubbed: this test only proves the page composes them
// with the right workspace id and handles mount / missing states.
vi.mock("./engines/EnginesSection", () => ({
  EnginesSection: ({ workspaceId }: { workspaceId: string }) => (
    <div data-testid="engines">engines:{workspaceId}</div>
  ),
}));
vi.mock("./FilesSection", () => ({
  FilesSection: ({ workspaceId }: { workspaceId: string }) => (
    <div data-testid="files">files:{workspaceId}</div>
  ),
}));
vi.mock("./RoleModelsCard", () => ({
  RoleModelsCard: ({ workspaceId }: { workspaceId?: string }) => (
    <div data-testid="models">models:{workspaceId}</div>
  ),
}));
vi.mock("./McpServersSection", () => ({
  McpServersSection: ({ workspaceId }: { workspaceId: string }) => (
    <div data-testid="mcp">mcp:{workspaceId}</div>
  ),
}));
vi.mock("./ExtensionsSection", () => ({
  ExtensionsSection: ({ workspaceId }: { workspaceId?: string }) => (
    <div data-testid="extensions">extensions:{workspaceId}</div>
  ),
}));

function wsRow(
  workspaceId: string,
  patch: Partial<WorkspaceListEntry> = {},
): WorkspaceListEntry {
  return {
    workspace_id: workspaceId,
    root: `C:\\ws\\${workspaceId}`,
    display_name: workspaceId,
    last_opened_at: 1,
    pinned: false,
    sort_index: 0,
    mounted: true,
    is_default: false,
    active_turns: false,
    ...patch,
  };
}

function seed(patch: Record<string, unknown> = {}) {
  useSettingsStore.setState({
    selectedWorkspaceId: "ws-a",
    mountingWorkspaceId: null,
    byWorkspace: {
      "ws-a": {
        engines: null,
        excludes: null,
        layer: null,
        mcpDefs: [],
        mcpRuntime: {},
        docClock: {},
        loading: false,
        error: null,
      },
    },
    ...patch,
  });
}

beforeEach(() => {
  useTurnStore.setState({ byId: new Map() });
  useSessionStore.setState({ byWorkspace: {} });
  useWorkspaceStore.setState({
    workspaces: [wsRow("ws-a", { display_name: "Alpha" })],
    activeWorkspaceId: "ws-a",
  } as never);
  seed();
});

afterEach(() => {
  cleanup();
});

describe("WorkspaceSettingsPage", () => {
  it("stacks all five workspace sections scoped to the same id", () => {
    render(<WorkspaceSettingsPage workspaceId="ws-a" />);
    expect(screen.getByTestId("engines").textContent).toBe("engines:ws-a");
    expect(screen.getByTestId("files").textContent).toBe("files:ws-a");
    expect(screen.getByTestId("models").textContent).toBe("models:ws-a");
    expect(screen.getByTestId("mcp").textContent).toBe("mcp:ws-a");
    expect(screen.getByTestId("extensions").textContent).toBe("extensions:ws-a");
    const ids = Array.from(
      document.querySelectorAll("[data-testid]"),
    ).map((el) => el.getAttribute("data-testid"));
    expect(ids).toEqual(["engines", "files", "models", "mcp", "extensions"]);
  });

  it("labels the page from the roster row and shows its root path", () => {
    render(<WorkspaceSettingsPage workspaceId="ws-a" />);
    expect(screen.getByRole("heading", { level: 2, name: "Alpha" })).toBeTruthy();
    expect(screen.getByText("C:\\ws\\ws-a")).toBeTruthy();
  });

  it("shows the mounting spinner while a cold workspace is being mounted", () => {
    seed({ mountingWorkspaceId: "ws-a" });
    render(<WorkspaceSettingsPage workspaceId="ws-a" />);
    expect(screen.getByText("Mounting workspace…")).toBeTruthy();
    expect(screen.queryByTestId("engines")).toBeNull();
  });

  it("skips the body until the row is mounted", () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", { display_name: "Alpha", mounted: false })],
    } as never);
    render(<WorkspaceSettingsPage workspaceId="ws-a" />);
    // Mounted=false keeps the page on a skeleton, never a half-loaded body.
    expect(screen.queryByTestId("engines")).toBeNull();
    expect(screen.getByRole("heading", { level: 2, name: "Alpha" })).toBeTruthy();
  });

  it("explains a registered-but-gone workspace instead of crashing", () => {
    render(<WorkspaceSettingsPage workspaceId="ws-missing" />);
    expect(
      screen.getByText("This workspace is no longer registered."),
    ).toBeTruthy();
    expect(screen.queryByTestId("engines")).toBeNull();
  });

  it("warns that writes are locked while a turn runs in this workspace", () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", { display_name: "Alpha" })],
    } as never);
    useSessionStore.setState({
      byWorkspace: {
        "ws-a": {
          sessions: [{ id: "sess-a", running: true, status: "running" } as never],
          folders: [],
        },
      },
    });
    render(<WorkspaceSettingsPage workspaceId="ws-a" />);
    expect(screen.getByRole("note")).toBeTruthy();
    expect(
      screen.getByText(
        /A turn is running in this workspace — its settings are locked/,
      ),
    ).toBeTruthy();
  });

  it("ignores stale active_turns snapshot once all sessions in the workspace are idle", () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", { display_name: "Alpha", active_turns: true })],
    } as never);
    useSessionStore.setState({
      byWorkspace: {
        "ws-a": {
          sessions: [{ id: "sess-a", running: false, status: "idle" } as never],
          folders: [],
        },
      },
    });
    render(<WorkspaceSettingsPage workspaceId="ws-a" />);
    expect(screen.queryByRole("note")).toBeNull();
  });

  // P1-1: a failed cold mount used to leave a silent permanent skeleton.
  it("renders the mount failure with a retry instead of a skeleton", () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", { display_name: "Alpha", mounted: false })],
    } as never);
    seed({
      byWorkspace: {
        "ws-a": {
          engines: null,
          excludes: null,
          mcpDefs: [],
          mcpRuntime: {},
          docClock: {},
          loading: false,
          error: "root not found",
        },
      },
    });
    render(<WorkspaceSettingsPage workspaceId="ws-a" />);
    const alert = screen.getByTestId("workspace-error");
    expect(alert.textContent).toContain("root not found");
    expect(within(alert).getByRole("button", { name: /Retry/ })).toBeTruthy();
    expect(screen.queryByTestId("engines")).toBeNull();
  });

  it("retry re-runs openWorkspaceSettings for the same workspace", () => {
    const openWorkspaceSettings = vi.fn(async () => undefined);
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", { display_name: "Alpha", mounted: false })],
    } as never);
    seed({
      byWorkspace: {
        "ws-a": {
          engines: null,
          excludes: null,
          mcpDefs: [],
          mcpRuntime: {},
          docClock: {},
          loading: false,
          error: "mount failed",
        },
      },
      openWorkspaceSettings,
    });
    render(<WorkspaceSettingsPage workspaceId="ws-a" />);
    fireEvent.click(screen.getByRole("button", { name: /Retry/ }));
    expect(openWorkspaceSettings).toHaveBeenCalledWith("ws-a");
  });

  // P1-2: a busy sibling workspace must never lock this page.
  it("stays editable while a DIFFERENT workspace runs a turn", () => {
    useWorkspaceStore.setState({
      workspaces: [
        wsRow("ws-a", { display_name: "Alpha" }),
        wsRow("ws-b", { display_name: "Beta" }),
      ],
      activeWorkspaceId: "ws-b",
    } as never);
    useSessionStore.setState({
      byWorkspace: {
        "ws-b": {
          sessions: [{ id: "sess-b", running: true, status: "running" } as never],
          folders: [],
        },
      },
    });
    useTurnStore.setState({
      byId: new Map([["sess-b", { ...EMPTY_SLICE, runState: "running" }]]),
    });
    render(<WorkspaceSettingsPage workspaceId="ws-a" />);
    expect(screen.queryByRole("note")).toBeNull();
    expect(screen.getByTestId("engines")).toBeTruthy();
  });
});
