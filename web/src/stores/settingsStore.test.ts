import { waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { resetFirstRunForTests } from "../lib/firstRun";
import {
  resetCentreSettleForTests,
  settleCentre,
} from "../lib/centreSettle";
import { useSettingsStore } from "./settingsStore";
import { useToastStore } from "./toastStore";
import { useWorkspaceStore } from "./workspaceStore";
import { registerSettingsFlush } from "../lib/settingsPersist";
import type { WorkspaceListEntry } from "../api/workspaces";

vi.mock("../api/settings", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../api/settings")>();
  return {
    ...actual,
    getSettingsSummary: vi.fn(),
    getLlmSettings: vi.fn(),
    putProviderKey: vi.fn(),
    deleteProviderKey: vi.fn(),
    getAgent: vi.fn(),
    putAgent: vi.fn(),
    loadSettingsAgentIds: vi.fn(),
    getGlobalMcpServers: vi.fn(),
    getAvailableTools: vi.fn(),
    getGlobalCustomTools: vi.fn(),
    getLogSettings: vi.fn(),
    getWebSearch: vi.fn(),
    getWorkspaceExcludes: vi.fn(),
    getWorkspaceEngines: vi.fn(),
    getWorkspaceCustomTools: vi.fn(),
    getWorkspaceMcpServers: vi.fn(),
  };
});

vi.mock("../api/workspace", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../api/workspace")>();
  return {
    ...actual,
    getEnginesDetail: vi.fn(),
  };
});

import {
  SettingsApiError,
  deleteProviderKey,
  getAgent,
  getAvailableTools,
  getGlobalCustomTools,
  getGlobalMcpServers,
  getLlmSettings,
  getSettingsSummary,
  getWorkspaceCustomTools,
  getWorkspaceEngines,
  getWorkspaceExcludes,
  getWorkspaceMcpServers,
  loadSettingsAgentIds,
  putAgent,
  putProviderKey,
} from "../api/settings";
import type { CatalogProviderDto, LlmSettings } from "../api/settings";

const mockedSummary = vi.mocked(getSettingsSummary);
const mockedLlm = vi.mocked(getLlmSettings);
const mockedPutKey = vi.mocked(putProviderKey);
const mockedDeleteKey = vi.mocked(deleteProviderKey);
const mockedAgent = vi.mocked(getAgent);
const mockedPutAgent = vi.mocked(putAgent);
const mockedAgentIds = vi.mocked(loadSettingsAgentIds);
const mockedMcp = vi.mocked(getGlobalMcpServers);
const mockedTools = vi.mocked(getAvailableTools);
const mockedCustom = vi.mocked(getGlobalCustomTools);
const mockedWsExcludes = vi.mocked(getWorkspaceExcludes);
const mockedWsEngines = vi.mocked(getWorkspaceEngines);
const mockedWsCustom = vi.mocked(getWorkspaceCustomTools);
const mockedWsMcp = vi.mocked(getWorkspaceMcpServers);

function summary(revision: number) {
  return {
    revision,
    configured_provider_count: 0,
    active_model_count: 0,
    agent_count: 1,
    log_level: "info",
    effective_next_turn: true,
    restart_required: false,
  };
}

function provider(patch: Partial<CatalogProviderDto> = {}): CatalogProviderDto {
  return {
    id: "openai",
    name: "OpenAI",
    source: "seed",
    visible: true,
    configured: false,
    masked_api_key: null,
    endpoint: "https://api.openai.com/v1",
    endpoint_type: "responses",
    models: [],
    ...patch,
  };
}

const llmDoc: LlmSettings = {
  catalog_path: "C:\\x\\provider-catalog.toml",
  custom_catalog: { path: "C:\\x\\custom-providers.toml", error: null },
  revision: 1,
  providers: [provider()],
  active_models: [],
};

const emptyExcludes = {
  files_exclude: [] as string[],
  search_exclude: [] as string[],
  watcher_exclude: [] as string[],
  code_index_extensions: [] as string[],
  git_ignore: true,
  explorer_git_ignore: false,
  defaults: {
    files_exclude: [] as string[],
    search_exclude: [] as string[],
    watcher_exclude: [] as string[],
    code_index_extensions: [] as string[],
    git_ignore: true,
    explorer_git_ignore: false,
  },
};

const emptyEngines = {
  version: 1,
  lsp: { desired: false, servers: [] as string[] },
  retrieval: { desired: false },
};

const emptyCustomDoc = {
  tools: [],
  suites: {},
  diagnostics: [],
  code_rejections: [],
};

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

const mountOnly = vi.fn(async (_root: string) => "ws-a");

beforeEach(() => {
  useSettingsStore.setState({
    open: false,
    section: "connection",
    selectedWorkspaceId: null,
    mountingWorkspaceId: null,
    revision: 0,
    summary: null,
    llm: null,
    availableTools: null,
    globalCustomTools: null,
    globalCustomSuites: null,
    globalMcpDefs: [],
    globalMcpRuntime: {},
    loadError: null,
    persistByDoc: {},
    docClock: {},
    byWorkspace: {},
  });
  useWorkspaceStore.setState({
    workspaces: [wsRow("ws-a")],
    activeWorkspaceId: "ws-a",
    mountOnly,
  } as never);
  mountOnly.mockReset();
  mountOnly.mockImplementation(async () => "ws-a");
  useToastStore.setState({ toasts: [] });
  mockedSummary.mockReset().mockResolvedValue(summary(1));
  mockedLlm.mockReset().mockResolvedValue(llmDoc);
  mockedPutKey.mockReset().mockResolvedValue({ revision: 2, docs: ["llm"] });
  mockedDeleteKey.mockReset().mockResolvedValue({ revision: 2, docs: ["llm"] });
  mockedAgent.mockReset();
  mockedPutAgent.mockReset();
  mockedAgentIds.mockReset().mockResolvedValue(["default"]);
  mockedMcp.mockReset().mockResolvedValue([]);
  mockedTools.mockReset().mockResolvedValue([]);
  mockedCustom.mockReset().mockResolvedValue(emptyCustomDoc);
  mockedWsExcludes.mockReset().mockResolvedValue(emptyExcludes);
  mockedWsEngines.mockReset().mockResolvedValue(emptyEngines);
  mockedWsCustom.mockReset().mockResolvedValue(emptyCustomDoc);
  mockedWsMcp.mockReset().mockResolvedValue([]);
});

afterEach(() => {
  vi.useRealTimers();
});

describe("ensureSectionLoaded", () => {
  it("opens Provider with summary + llm only", async () => {
    useSettingsStore.getState().openSettings("connection");
    await waitFor(() => {
      expect(useSettingsStore.getState().llm).not.toBeNull();
    });

    expect(useSettingsStore.getState().open).toBe(true);
    expect(mockedLlm).toHaveBeenCalled();
    expect(mockedAgent).not.toHaveBeenCalled();
    expect(mockedMcp).not.toHaveBeenCalled();
    expect(mockedCustom).not.toHaveBeenCalled();
    expect(mockedWsEngines).not.toHaveBeenCalled();
    expect(useSettingsStore.getState().llm?.catalog_path).toContain(
      "provider-catalog.toml",
    );
  });

  it("loads llm + agents when opening Agents", async () => {
    mockedAgent.mockResolvedValue({
      role: "primary",
      model_ref: "",
      system_prompt: "",
      description: "",
      tools: {},
      allowed_subagents: [],
    });
    useSettingsStore.getState().openSettings("agents");
    await waitFor(() => {
      expect(mockedAgentIds).toHaveBeenCalled();
    });
    expect(mockedLlm).toHaveBeenCalled();
    expect(mockedMcp).toHaveBeenCalled();
  });

  it("does not fetch a settings document for the global Engines page", async () => {
    useSettingsStore.getState().openSettings("engines");
    await waitFor(() => {
      expect(useSettingsStore.getState().open).toBe(true);
    });
    await Promise.resolve();
    expect(mockedSummary).not.toHaveBeenCalled();
    expect(mockedWsEngines).not.toHaveBeenCalled();
  });

  it("refreshes the llm document after a remote change while the dialog is open", async () => {
    useSettingsStore.setState({
      open: true,
      section: "connection",
      persistByDoc: { llm: "saving" },
      llm: llmDoc,
      docClock: { llm: 1, summary: 1 },
      revision: 1,
    });
    mockedLlm.mockResolvedValue({
      ...llmDoc,
      revision: 2,
      providers: [
        provider({ configured: true, masked_api_key: "sk-***remote" }),
      ],
    });
    useSettingsStore.getState().onRemoteSettingsChanged({
      revision: 2,
      docs: ["llm"],
      summary: summary(2),
    });
    await waitFor(() => {
      expect(
        useSettingsStore.getState().llm?.providers[0]?.masked_api_key,
      ).toBe("sk-***remote");
    });

    expect(mockedLlm).toHaveBeenCalled();
  });

  it("does not paint a failed Provider load onto another global page", async () => {
    mockedLlm.mockRejectedValue(new Error("catalog boom"));
    useSettingsStore.getState().openSettings("connection");
    await useSettingsStore.getState().setSection("mcp");
    await waitFor(() => {
      expect(mockedMcp).toHaveBeenCalled();
    });
    await Promise.resolve();
    expect(useSettingsStore.getState().section).toBe("mcp");
    expect(useSettingsStore.getState().loadError).toBeNull();
  });
});

describe("workspace block", () => {
  it("loads all four workspace documents into that workspace's bucket", async () => {
    await useSettingsStore.getState().openWorkspaceSettings("ws-a");

    const bucket = useSettingsStore.getState().byWorkspace["ws-a"];
    expect(useSettingsStore.getState().section).toBe("workspace");
    expect(useSettingsStore.getState().selectedWorkspaceId).toBe("ws-a");
    expect(bucket.engines).toEqual(emptyEngines);
    expect(bucket.excludes).toEqual(emptyExcludes);
    expect(bucket.customTools).toEqual(emptyCustomDoc);
    expect(bucket.mcpDefs).toEqual([]);
    expect(bucket.loading).toBe(false);
    expect(mockedWsEngines).toHaveBeenCalledWith("ws-a");
    expect(mockedWsExcludes).toHaveBeenCalledWith("ws-a");
    expect(mockedWsCustom).toHaveBeenCalledWith("ws-a");
    expect(mockedWsMcp).toHaveBeenCalledWith("ws-a");
    // A mounted row never re-mounts.
    expect(mountOnly).not.toHaveBeenCalled();
  });

  it("auto-mounts a cold workspace row and shows the mounting spinner", async () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", { mounted: false })],
      activeWorkspaceId: "ws-a",
      mountOnly,
    } as never);
    let release: (value: string) => void = () => undefined;
    mountOnly.mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          release = resolve;
        }),
    );

    const flight = useSettingsStore.getState().openWorkspaceSettings("ws-a");
    // Navigation flushes registered drafts first, so the mount lands a tick later.
    await waitFor(() => {
      expect(mountOnly).toHaveBeenCalledWith("C:\\ws\\ws-a");
    });
    expect(useSettingsStore.getState().mountingWorkspaceId).toBe("ws-a");
    expect(useSettingsStore.getState().byWorkspace["ws-a"].loading).toBe(true);

    release("ws-a");
    await flight;
    expect(useSettingsStore.getState().mountingWorkspaceId).toBeNull();
    expect(mockedWsEngines).toHaveBeenCalledWith("ws-a");
  });

  it("surfaces a mount failure on the bucket and the page error", async () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", { mounted: false })],
      activeWorkspaceId: "ws-a",
      mountOnly: vi.fn(async () => null),
    } as never);

    await useSettingsStore.getState().openWorkspaceSettings("ws-a");

    const state = useSettingsStore.getState();
    expect(state.mountingWorkspaceId).toBeNull();
    expect(state.loadError).toBeTruthy();
    expect(state.byWorkspace["ws-a"].error).toBeTruthy();
    expect(mockedWsEngines).not.toHaveBeenCalled();
  });

  it("keeps workspace buckets apart", async () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a"), wsRow("ws-b")],
      activeWorkspaceId: "ws-a",
      mountOnly,
    } as never);
    mockedWsCustom.mockImplementation(async (id) => ({
      ...emptyCustomDoc,
      tools: [
        {
          name: `${id}_tool`,
          description: "",
          command: "echo",
          schema: { type: "object", properties: {} },
        },
      ],
    }));

    await useSettingsStore.getState().openWorkspaceSettings("ws-a");
    await useSettingsStore.getState().openWorkspaceSettings("ws-b");

    const state = useSettingsStore.getState();
    expect(
      state.byWorkspace["ws-a"].customTools?.tools.map((tool) => tool.name),
    ).toEqual(["ws-a_tool"]);
    expect(
      state.byWorkspace["ws-b"].customTools?.tools.map((tool) => tool.name),
    ).toEqual(["ws-b_tool"]);
  });

  it("setSection('workspace') follows the active workspace and mounts it", async () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", { mounted: false })],
      activeWorkspaceId: "ws-a",
      mountOnly,
    } as never);

    await useSettingsStore.getState().setSection("workspace");

    expect(mountOnly).toHaveBeenCalledTimes(1);
    expect(useSettingsStore.getState().selectedWorkspaceId).toBe("ws-a");
  });
});

describe("reopen settings rereads gate docs", () => {
  it("refetches the global MCP document after close even when generation did not move", async () => {
    useSettingsStore.setState({
      open: false,
      revision: 1,
      globalMcpDefs: [],
      globalMcpRuntime: {},
      docClock: { mcp: 1 },
    });
    mockedMcp.mockResolvedValue([{ id: "fs", command: "uvx", origin: "global" }]);
    useSettingsStore.getState().openSettings("mcp");
    await waitFor(() => {
      expect(useSettingsStore.getState().globalMcpDefs).toEqual([
        expect.objectContaining({ id: "fs", command: "uvx" }),
      ]);
    });
    expect(mockedMcp).toHaveBeenCalled();
  });

  it("refetches custom tools when switching to that tab after a closed reopen", async () => {
    useSettingsStore.setState({
      open: false,
      revision: 1,
      llm: llmDoc,
      globalCustomTools: emptyCustomDoc,
      docClock: { llm: 1, customTools: 1, summary: 1 },
    });
    mockedCustom.mockResolvedValue({
      ...emptyCustomDoc,
      tools: [
        {
          name: "global_tool",
          description: "from disk",
          schema: { type: "object", properties: {} },
          command: "echo",
        },
      ],
    });
    useSettingsStore.getState().openSettings("connection");
    await waitFor(() => {
      expect(useSettingsStore.getState().open).toBe(true);
    });
    await useSettingsStore.getState().setSection("custom-tools");
    await waitFor(() => {
      expect(
        useSettingsStore
          .getState()
          .globalCustomTools?.tools.map((tool) => tool.name),
      ).toEqual(["global_tool"]);
    });
    expect(mockedCustom).toHaveBeenCalled();
  });

  it("does not drop clocks when settings is already open", async () => {
    useSettingsStore.setState({
      open: true,
      section: "mcp",
      revision: 1,
      globalMcpDefs: [],
      globalMcpRuntime: {},
      docClock: { mcp: 1 },
    });
    mockedMcp.mockClear();
    useSettingsStore.getState().openSettings("mcp");
    await Promise.resolve();
    expect(mockedMcp).not.toHaveBeenCalled();
  });
});

describe("watcher events", () => {
  it("does not hydrate Files from watcher events", async () => {
    useSettingsStore.setState({
      open: true,
      section: "workspace",
      selectedWorkspaceId: "ws-a",
      byWorkspace: {
        "ws-a": {
          engines: emptyEngines,
          excludes: emptyExcludes,
          customTools: emptyCustomDoc,
          customSuites: {},
          mcpDefs: [],
          mcpRuntime: {},
          docClock: { excludes: 1 },
          loading: false,
          error: null,
        },
      },
    });
    mockedWsExcludes.mockClear();
    useSettingsStore
      .getState()
      .handleWorkspaceChange([".litecode/excludes.json"], "modified", "ws-a");
    await Promise.resolve();
    expect(mockedWsExcludes).not.toHaveBeenCalled();
    expect(
      useSettingsStore.getState().byWorkspace["ws-a"].excludes?.git_ignore,
    ).toBe(true);
  });

  it("does not hydrate workspace MCP definitions from watcher events", async () => {
    useSettingsStore.setState({
      open: true,
      section: "workspace",
      selectedWorkspaceId: "ws-a",
      byWorkspace: {
        "ws-a": {
          engines: emptyEngines,
          excludes: emptyExcludes,
          customTools: emptyCustomDoc,
          customSuites: {},
          mcpDefs: [],
          mcpRuntime: {},
          docClock: { mcp: 1 },
          loading: false,
          error: null,
        },
      },
    });
    mockedWsMcp.mockClear();
    useSettingsStore
      .getState()
      .handleWorkspaceChange([".litecode/mcp.json"], "modified", "ws-a");
    await Promise.resolve();
    expect(mockedWsMcp).not.toHaveBeenCalled();
  });

  it("only drops the catalog clock, keeping the workspace MCP draft", async () => {
    useSettingsStore.setState({
      open: true,
      section: "workspace",
      selectedWorkspaceId: "ws-a",
      availableTools: [],
      byWorkspace: {
        "ws-a": {
          engines: emptyEngines,
          excludes: emptyExcludes,
          customTools: emptyCustomDoc,
          customSuites: {},
          mcpDefs: [{ id: "kept", command: "npx" }],
          mcpRuntime: {},
          docClock: { mcp: 1, customTools: 1 },
          loading: false,
          error: null,
        },
      },
    });
    mockedWsMcp.mockClear();

    useSettingsStore
      .getState()
      .handleWorkspaceChange([".litecode/mcp.json"], "modified", "ws-a");

    const bucket = useSettingsStore.getState().byWorkspace["ws-a"];
    expect(bucket.mcpDefs).toEqual([{ id: "kept", command: "npx" }]);
    expect(bucket.docClock.mcp).toBeUndefined();
    expect(bucket.docClock.customTools).toBeUndefined();
    expect(mockedWsMcp).not.toHaveBeenCalled();
  });

  it("refreshes available tools when custom_tools.json changes on Agents", async () => {
    useSettingsStore.setState({
      open: true,
      section: "agents",
      availableTools: [],
      docClock: { availableTools: 1 },
    });
    mockedTools.mockResolvedValue([
      {
        id: "disk_tool",
        kind: "custom",
        origin: "workspace",
        permission_surface: "fixed",
      },
    ]);

    useSettingsStore
      .getState()
      .handleWorkspaceChange([".litecode/custom_tools.json"], "modified");

    await waitFor(() => {
      expect(mockedTools).toHaveBeenCalled();
      expect(useSettingsStore.getState().availableTools).toEqual([
        expect.objectContaining({ id: "disk_tool" }),
      ]);
    });
  });
});

describe("settings persist toasts", () => {
  it("does not success-toast settings/changed while the dialog is open", () => {
    useToastStore.setState({ toasts: [] });
    useSettingsStore.setState({ open: true, persistByDoc: { llm: "saving" } });
    useSettingsStore.getState().onRemoteSettingsChanged({
      revision: 99,
      docs: [],
      summary: summary(99),
    });
    expect(useToastStore.getState().toasts.map((t) => t.message)).not.toContain(
      "Settings changed — effective next turn",
    );
  });

  it("flushes registered persist before closing settings", async () => {
    const flush = vi.fn(async () => undefined);
    const unreg = registerSettingsFlush(flush);
    await useSettingsStore.getState().closeSettings();
    expect(flush).toHaveBeenCalledTimes(1);
    unreg();
  });
});

describe("agent writes", () => {
  function profile(): Parameters<typeof mockedPutAgent>[1] {
    return {
      role: "primary",
      model_ref: "prov/m1",
      system_prompt: "builtin:default",
      description: "Default agent",
      tools: { read: { enabled: true, preset: "ALL" } },
      allowed_subagents: ["general"],
      builtin: true,
    };
  }

  it("drops the create/delete agent actions from the store surface", () => {
    const state = useSettingsStore.getState() as unknown as Record<
      string,
      unknown
    >;
    expect(state.createAgent).toBeUndefined();
    expect(state.removeAgent).toBeUndefined();
  });

  it("saveAgent PUTs the profile and stores the server-normalized read-back", async () => {
    mockedPutAgent.mockResolvedValue({ revision: 6, docs: ["agents"] });
    mockedAgent.mockResolvedValue({
      ...profile(),
      // Server normalization: the locked fields come back as the spec says,
      // and only the non-core binding the user toggled is kept.
      description: "Default agent (spec)",
      tools: { read: { enabled: true, preset: "ALL" }, lsp: { enabled: true, preset: null } },
      builtin: true,
    });
    useSettingsStore.setState({
      revision: 1,
      agents: { default: profile() },
      selectedAgentId: "default",
      docClock: { agents: 1 },
    });

    await useSettingsStore.getState().saveAgent("default", {
      ...profile(),
      tools: {
        read: { enabled: true, preset: "ALL" },
        lsp: { enabled: true, preset: null },
      },
    });

    expect(mockedPutAgent).toHaveBeenCalledWith(
      "default",
      expect.objectContaining({
        model_ref: "prov/m1",
        tools: { read: { enabled: true, preset: "ALL" }, lsp: { enabled: true, preset: null } },
      }),
    );
    const state = useSettingsStore.getState();
    expect(state.revision).toBe(6);
    expect(state.docClock.agents).toBe(6);
    expect(state.agents.default?.builtin).toBe(true);
    expect(state.agents.default?.description).toBe("Default agent (spec)");
    expect(state.agents.default?.tools.lsp).toEqual({
      enabled: true,
      preset: null,
    });
  });

  it("keeps the draft when the read-back fails after a successful PUT", async () => {
    mockedPutAgent.mockResolvedValue({ revision: 7, docs: ["agents"] });
    mockedAgent.mockRejectedValue(new Error("read back boom"));
    const saved = {
      ...profile(),
      model_ref: "other/m1",
    };
    await useSettingsStore.getState().saveAgent("default", saved);

    const state = useSettingsStore.getState();
    expect(state.revision).toBe(7);
    expect(state.agents.default?.model_ref).toBe("other/m1");
  });
});

describe("provider credential actions", () => {
  it("saves a key through the key API and reloads the llm document", async () => {
    mockedPutKey.mockResolvedValue({ revision: 4, docs: ["llm"] });
    mockedLlm.mockResolvedValue({
      ...llmDoc,
      revision: 4,
      providers: [provider({ configured: true, masked_api_key: "sk-***test" })],
    });

    await useSettingsStore.getState().saveProviderKey("openai", "sk-test");

    expect(mockedPutKey).toHaveBeenCalledTimes(1);
    expect(mockedPutKey).toHaveBeenCalledWith("openai", "sk-test");
    const state = useSettingsStore.getState();
    expect(state.revision).toBe(4);
    expect(state.llm?.providers[0]?.configured).toBe(true);
    expect(state.docClock.llm).toBe(4);
  });

  it("never issues a PUT for an empty key", async () => {
    await expect(
      useSettingsStore.getState().saveProviderKey("openai", "   "),
    ).rejects.toBeInstanceOf(SettingsApiError);
    expect(mockedPutKey).not.toHaveBeenCalled();
  });

  it("deletes a credential and returns the provider to the add list", async () => {
    useSettingsStore.setState({
      llm: {
        ...llmDoc,
        providers: [provider({ configured: true, masked_api_key: "sk-***x" })],
      },
    });
    mockedDeleteKey.mockResolvedValue({ revision: 5, docs: ["llm"] });
    mockedLlm.mockResolvedValue({
      ...llmDoc,
      revision: 5,
      providers: [provider()],
    });

    await useSettingsStore.getState().removeProviderKey("openai");

    expect(mockedDeleteKey).toHaveBeenCalledWith("openai");
    const state = useSettingsStore.getState();
    expect(state.revision).toBe(5);
    expect(state.llm?.providers[0]?.configured).toBe(false);
    expect(state.llm?.providers[0]?.masked_api_key).toBeNull();
  });
});

describe("workspace ready", () => {
  beforeEach(() => {
    resetFirstRunForTests();
    // Startup order (WP-170): the summary waits for the centre to settle.
    resetCentreSettleForTests();
    settleCentre();
    useToastStore.setState({ toasts: [] });
    mockedLlm.mockResolvedValue(llmDoc);
  });

  afterEach(() => {
    resetFirstRunForTests();
    resetCentreSettleForTests();
  });

  it("holds the summary until the centre settles, then still opens the Provider page", async () => {
    resetCentreSettleForTests();
    mockedSummary.mockClear();
    mockedSummary.mockResolvedValue(summary(5));

    const ready = useSettingsStore.getState().noteWorkspaceReady();
    await Promise.resolve();
    await new Promise((r) => setTimeout(r, 0));
    expect(mockedSummary).not.toHaveBeenCalled();

    settleCentre();
    await ready;
    // Opening the Provider page may load the summary again; at least the
    // startup fetch went out after the settle.
    expect(mockedSummary).toHaveBeenCalled();
    expect(useSettingsStore.getState().open).toBe(true);
    expect(useSettingsStore.getState().section).toBe("connection");
  });

  it("opens the Provider page and notes it once when no key is configured", async () => {
    mockedSummary.mockResolvedValue(summary(3));

    await useSettingsStore.getState().noteWorkspaceReady();

    const state = useSettingsStore.getState();
    expect(state.open).toBe(true);
    expect(state.section).toBe("connection");
    expect(state.revision).toBe(3);
    expect(useToastStore.getState().toasts.map((t) => t.id)).toEqual([
      "first-run-no-key",
    ]);
  });

  it("leaves a configured workspace alone", async () => {
    mockedSummary.mockResolvedValue({
      ...summary(4),
      configured_provider_count: 1,
      active_model_count: 2,
    });

    await useSettingsStore.getState().noteWorkspaceReady();

    const state = useSettingsStore.getState();
    expect(state.open).toBe(false);
    expect(state.section).toBe("connection");
    expect(state.revision).toBe(4);
    expect(useToastStore.getState().toasts).toEqual([]);
  });

  it("does not toast setup_guidance from settings/changed", () => {
    useSettingsStore.getState().onRemoteSettingsChanged({
      revision: 12,
      docs: [],
      summary: { ...summary(12), setup_guidance: "Configure a provider key" },
    });
    expect(useToastStore.getState().toasts.map((t) => t.message)).not.toContain(
      "Configure a provider key",
    );
  });
});
