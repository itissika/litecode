import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "../../../i18n";

import { fetchLayer, setLayerPluginEnabled } from "../../../api/settings";
import { useSessionStore } from "../../../stores/sessionStore";
import { useSettingsStore } from "../../../stores/settingsStore";
import { ExtensionsSection } from "./ExtensionsSection";

vi.mock("../../../api/settings", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../api/settings")>();
  return {
    ...actual,
    fetchLayer: vi.fn(),
    setLayerPluginEnabled: vi.fn(),
  };
});

const mockedFetchLayer = vi.mocked(fetchLayer);
const mockedSetPluginEnabled = vi.mocked(setLayerPluginEnabled);

describe("ExtensionsSection", () => {
  const origNewSession = useSessionStore.getState().newSession;
  const origCloseSettings = useSettingsStore.getState().closeSettings;
  const origStartMcp = useSettingsStore.getState().startMcpServer;
  const origRestartMcp = useSettingsStore.getState().restartMcpServer;
  const origStopMcp = useSettingsStore.getState().stopMcpServer;
  let newSessionMock: ReturnType<typeof vi.fn>;
  let closeSettingsMock: ReturnType<typeof vi.fn>;
  let startMcpMock: ReturnType<typeof vi.fn>;
  let restartMcpMock: ReturnType<typeof vi.fn>;
  let stopMcpMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    vi.clearAllMocks();
    newSessionMock = vi.fn();
    closeSettingsMock = vi.fn();
    startMcpMock = vi.fn().mockResolvedValue({
      ready: true,
      tools: [{ name: "ping", description: "Ping" }],
      error: null,
    });
    restartMcpMock = vi.fn().mockResolvedValue({
      ready: true,
      tools: [{ name: "ping", description: "Ping" }],
      error: null,
    });
    stopMcpMock = vi.fn().mockResolvedValue({
      ready: false,
      tools: [],
      error: null,
    });
    useSessionStore.setState({ newSession: newSessionMock as never });
    useSettingsStore.setState({
      layer: null,
      byWorkspace: {
        "ws-1": {
          engines: null,
          excludes: null,
          layer: null,
          mcpDefs: [],
          mcpRuntime: {
            fs: { status: "running", tools: [{ name: "read", description: "" }], error: null },
          },
          docClock: {},
          loading: false,
          error: null,
        },
      },
      closeSettings: closeSettingsMock as never,
      startMcpServer: startMcpMock as never,
      restartMcpServer: restartMcpMock as never,
      stopMcpServer: stopMcpMock as never,
    });

    mockedFetchLayer.mockResolvedValue({
      scope: "workspace",
      dir: "/ws/.litecode",
      global_dir: "/global",
      agents: [],
      models: {},
      effective_models: {},
      extensions: [
        {
          id: "demo-plugin",
          name: "Demo Plugin",
          description: "A unified test extension",
          source: "workspace",
          enabled: true,
          toggleable: true,
          path: "/ws/.litecode/plugins/demo-plugin/plugin.json",
          items: [
            {
              kind: "rule",
              id: "style",
              summary: "style · **/*.rs",
              config: "# Style rule body",
              path: "/ws/.litecode/plugins/demo-plugin/rules/style.md",
            },
            {
              kind: "mcp",
              id: "fs",
              summary: "fs · stdio",
              config: "{\"command\":\"npx\"}",
              path: "/ws/.litecode/plugins/demo-plugin/mcp.json",
            },
          ],
        },
      ],
      rules: [],
      skills: [],
      plugins: [],
      errors: [
        {
          source: "workspace",
          path: ".litecode/mcp.json",
          message: "invalid JSON",
        },
      ],
    });
    mockedSetPluginEnabled.mockResolvedValue();
  });

  afterEach(() => {
    useSessionStore.setState({ newSession: origNewSession });
    useSettingsStore.setState({
      closeSettings: origCloseSettings,
      startMcpServer: origStartMcp,
      restartMcpServer: origRestartMcp,
      stopMcpServer: origStopMcp,
    });
    cleanup();
  });

  it("renders nested collapsible extension cards, toggles plugin switch, and launches agent with skill chip", async () => {
    render(<ExtensionsSection scope="workspace" workspaceId="ws-1" embedded />);

    await waitFor(() => {
      expect(screen.getByText("Demo Plugin")).toBeTruthy();
    });
    expect(screen.getByText(/\.litecode\/mcp\.json/)).toBeTruthy();
    expect(screen.getByText(/invalid JSON/)).toBeTruthy();

    // Expand outer extension card
    fireEvent.click(screen.getByRole("button", { name: /Demo Plugin/i }));
    expect(screen.getByText("A unified test extension")).toBeTruthy();
    expect(screen.getByText("style · **/*.rs")).toBeTruthy();

    // Expand inner rule card to view config
    fireEvent.click(screen.getByRole("button", { name: /style · \*\*\/\*\.rs/i }));
    expect(screen.getByText("# Style rule body")).toBeTruthy();

    // Expand inner MCP card to view runtime & lifecycle buttons
    fireEvent.click(screen.getByRole("button", { name: /fs · stdio/i }));
    expect(screen.getByText(/Ready — tools: read/i)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /^Restart$/i }));
    await waitFor(() => {
      expect(restartMcpMock).toHaveBeenCalledWith("fs", "ws-1");
    });

    // Toggle plugin switch
    fireEvent.click(screen.getByRole("switch", { name: "Demo Plugin" }));
    await waitFor(() => {
      expect(mockedSetPluginEnabled).toHaveBeenCalledWith("demo-plugin", false, "ws-1");
    });

    // Click Agent button -> closes settings + newSession with skill chip
    fireEvent.click(screen.getByRole("button", { name: /Build Workspace Plugin with Agent/i }));
    expect(closeSettingsMock).toHaveBeenCalledTimes(1);
    expect(newSessionMock).toHaveBeenCalledWith(
      "ws-1",
      "[customize-litecode (workspace)](skill:customize-litecode) ",
    );
  });
});
