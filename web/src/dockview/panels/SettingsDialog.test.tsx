import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { LlmSettings } from "../../api/settings";
import type { WorkspaceListEntry } from "../../api/workspaces";
import { EMPTY_SLICE, useTurnStore } from "../../stores/turnStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { SettingsDialog } from "./SettingsDialog";
vi.mock("../../api/workspace", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/workspace")>();
  return {
    ...actual,
    getEnginesDetail: vi.fn(() => new Promise(() => {})),
    getDaemonEngines: vi.fn(async () => ({
      embedding_model: null,
      embed_worker: { alive: false, pid: null },
    })),
  };
});

const llmDoc: LlmSettings = {
  catalog_path: "C:\\x\\provider-catalog.toml",
  custom_catalog: { path: "C:\\x\\custom-providers.toml", error: null },
  revision: 1,
  providers: [
    {
      id: "openai",
      name: "OpenAI",
      source: "seed",
      visible: true,
      configured: false,
      masked_api_key: null,
      endpoint: "https://api.openai.com/v1",
      endpoint_type: "responses",
      models: [],
    },
  ],
  active_models: [],
};

vi.mock("../../api/settings", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/settings")>();
  return {
    ...actual,
    getSettingsSummary: vi.fn(),
    getLlmSettings: vi.fn(async () => llmDoc),
    putProviderKey: vi.fn(),
    deleteProviderKey: vi.fn(),
    putModelEnabled: vi.fn(),
    getAgent: vi.fn(async () => ({})),
    loadSettingsAgentIds: vi.fn(async () => ["default"]),
    getGlobalMcpServers: vi.fn(async () => []),
    getAvailableTools: vi.fn(async () => []),
    getGlobalCustomTools: vi.fn(async () => ({
      tools: [],
      suites: {},
      diagnostics: [],
      code_rejections: [],
    })),
    getLogSettings: vi.fn(async () => ({ level: "info" })),
    getWebSearch: vi.fn(async () => ({ configured: false })),
    getWorkspaceEngines: vi.fn(async () => ({
      version: 1,
      lsp: { desired: false, servers: [] },
      retrieval: { desired: false },
    })),
    getWorkspaceExcludes: vi.fn(async () => ({
      files_exclude: [],
      search_exclude: [],
      watcher_exclude: [],
      code_index_extensions: [],
      git_ignore: true,
      explorer_git_ignore: false,
      defaults: {
        files_exclude: [],
        search_exclude: [],
        watcher_exclude: [],
        code_index_extensions: [],
        git_ignore: true,
        explorer_git_ignore: false,
      },
    })),
    getWorkspaceCustomTools: vi.fn(async () => ({
      tools: [],
      suites: {},
      diagnostics: [],
      code_rejections: [],
    })),
    getWorkspaceMcpServers: vi.fn(async () => []),
  };
});

import { getEnginesDetail } from "../../api/workspace";
import { getWorkspaceEngines } from "../../api/settings";

const mockedWorkspaceEngines = vi.mocked(getWorkspaceEngines);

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

const mountOnly = vi.fn(async (_root: string) => "ws-b");

beforeEach(() => {
  mountOnly.mockClear();
  useTurnStore.setState({ byId: new Map() });
  useWorkspaceStore.setState({
    workspaces: [
      wsRow("ws-a", { is_default: true, display_name: "Default" }),
      wsRow("ws-b", { mounted: false }),
    ],
    activeWorkspaceId: "ws-a",
    mountOnly,
  } as never);
  useSettingsStore.setState({
    open: true,
    section: "connection",
    selectedWorkspaceId: null,
    mountingWorkspaceId: null,
    revision: 1,
    llm: llmDoc,
    persistByDoc: {},
    loadError: null,
    docClock: { llm: 1 },
    byWorkspace: {},
  });
});

afterEach(() => {
  cleanup();
});

describe("SettingsDialog", () => {
  it("renders Provider while engines/detail is hung and does not fetch detail", () => {
    render(<SettingsDialog />);
    // Nav entry + page title both say Providers; the page heading is the body.
    expect(
      screen.getByRole("heading", { name: "Providers" }),
    ).toBeTruthy();
    expect(screen.getByRole("button", { name: /Provider/ })).toBeTruthy();
    // Two LLM pages: credentials and the models those credentials unlock.
    expect(screen.getByRole("button", { name: /^Models/ })).toBeTruthy();
    expect(getEnginesDetail).not.toHaveBeenCalled();
  });

  it("shows a turn banner when a session is running and keeps navigation clickable", () => {
    render(<SettingsDialog />);
    expect(screen.queryByText(/saving is paused/i)).toBeNull();

    act(() => {
      useTurnStore.setState({
        byId: new Map([["sess", { ...EMPTY_SLICE, runState: "running" }]]),
      });
    });

    expect(screen.getByText(/saving is paused/i)).toBeTruthy();
    const provider = screen.getByRole("button", { name: /Provider/ });
    expect(provider.hasAttribute("disabled")).toBe(false);
    fireEvent.click(provider);
    expect(provider.hasAttribute("disabled")).toBe(false);
  });

  // P1-2: the banner belongs to the Global block only.
  it("never paints the global turn banner on a workspace page", async () => {
    act(() => {
      useSettingsStore.setState({
        section: "workspace",
        selectedWorkspaceId: "ws-a",
      });
    });
    render(<SettingsDialog />);
    await act(async () => {
      useTurnStore.setState({
        byId: new Map([["sess", { ...EMPTY_SLICE, runState: "running" }]]),
      });
    });
    // Workspace A is the active one here, so its own note is the accurate one.
    expect(screen.queryByText(/saving is paused/i)).toBeNull();
    expect(screen.getByRole("note").textContent).toMatch(
      /A turn is running in this workspace/,
    );
  });

  // P1-2: a busy sibling must not lock Workspace B's page or its banner.
  it("does not block Workspace B while Workspace A runs a turn", () => {
    act(() => {
      useWorkspaceStore.setState({
        workspaces: [
          wsRow("ws-a", {
            is_default: true,
            display_name: "Default",
            active_turns: true,
          }),
          wsRow("ws-b"),
        ],
        activeWorkspaceId: "ws-a",
      } as never);
      useTurnStore.setState({
        byId: new Map([["sess-a", { ...EMPTY_SLICE, runState: "running" }]]),
      });
      useSettingsStore.setState({
        section: "workspace",
        selectedWorkspaceId: "ws-b",
        byWorkspace: {
          "ws-b": {
            engines: null,
            excludes: null,
            customTools: null,
            customSuites: null,
            mcpDefs: [],
            mcpRuntime: {},
            docClock: {},
            loading: false,
            error: null,
          },
        },
      });
    });
    render(<SettingsDialog />);
    expect(screen.queryByText(/saving is paused/i)).toBeNull();
    // Workspace B renders its four cards; nothing claims it is locked.
    expect(screen.queryByRole("note")).toBeNull();
    expect(screen.getByText("Files")).toBeTruthy();
  });

  it("renders two nav blocks with the default workspace first", () => {
    render(<SettingsDialog />);
    expect(screen.getByText("Global")).toBeTruthy();
    expect(screen.getByText("Workspaces")).toBeTruthy();

    const rows = document.querySelectorAll("[data-workspace-id]");
    expect(rows).toHaveLength(2);
    expect(rows[0].getAttribute("data-workspace-id")).toBe("ws-a");
    expect(rows[0].getAttribute("data-mounted")).toBe("true");
    expect(rows[1].getAttribute("data-workspace-id")).toBe("ws-b");
    expect(rows[1].getAttribute("data-mounted")).toBe("false");
  });

  it("clicking a cold workspace row mounts it and shows the spinner", async () => {
    let release: (value: string) => void = () => undefined;
    mountOnly.mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          release = resolve;
        }),
    );
    render(<SettingsDialog />);
    const coldRow = document.querySelector(
      '[data-workspace-id="ws-b"]',
    ) as HTMLElement;

    await act(async () => {
      fireEvent.click(coldRow);
    });
    expect(mountOnly).toHaveBeenCalledWith("C:\\ws\\ws-b");
    expect(
      document.querySelector('[data-workspace-id="ws-b"] .settings-nav-spinner'),
    ).toBeTruthy();

    await act(async () => {
      release("ws-b");
    });
    await waitFor(() => {
      expect(
        document.querySelector(
          '[data-workspace-id="ws-b"] .settings-nav-spinner',
        ),
      ).toBeNull();
    });
    expect(useSettingsStore.getState().selectedWorkspaceId).toBe("ws-b");
    expect(mockedWorkspaceEngines).toHaveBeenCalledWith("ws-b");
  });

  it("renders the consolidated workspace page for the picked workspace", async () => {    render(<SettingsDialog />);
    await act(async () => {
      fireEvent.click(
        document.querySelector('[data-workspace-id="ws-a"]') as HTMLElement,
      );
    });

    const page = await screen.findByRole("heading", { level: 2, name: "Default" });
    expect(page).toBeTruthy();
    // All four workspace cards live on the one page, each scoped to this id.
    const body = document.querySelector(
      ".settings-workspace-body",
    ) as HTMLElement;
    expect(body).toBeTruthy();
    for (const label of ["Engines", "Files", "MCP", "Custom Tools"]) {
      expect(
        within(body).getAllByText(label, { selector: "h3" }).length,
      ).toBeGreaterThanOrEqual(1);
    }
    // The workspace block of the nav has exactly one row per registered ws.
    expect(
      document
        .querySelector('[data-workspace-id="ws-a"]')
        ?.getAttribute("data-mounted"),
    ).toBe("true");
  });

  // P1-1: a failed mount must surface as an error + retry, never a skeleton.
  it("shows the mount failure and retries from the workspace page", async () => {
    act(() => {
      useSettingsStore.setState({
        section: "workspace",
        selectedWorkspaceId: "ws-b",
        byWorkspace: {
          "ws-b": {
            engines: null,
            excludes: null,
            customTools: null,
            customSuites: null,
            mcpDefs: [],
            mcpRuntime: {},
            docClock: {},
            loading: false,
            error: "mount failed: root not found",
          },
        },
      });
    });
    render(<SettingsDialog />);

    const alert = await screen.findByTestId("workspace-error");
    expect(alert.textContent).toContain("mount failed: root not found");
    fireEvent.click(within(alert).getByRole("button", { name: /Retry/ }));
    await waitFor(() => {
      expect(useSettingsStore.getState().selectedWorkspaceId).toBe("ws-b");
    });
  });
});
