import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { McpServerDefinition } from "../../../api/settings";
import { useSettingsStore } from "../../../stores/settingsStore";
import { McpServersSection } from "./McpServersSection";

function bucket(patch: Record<string, unknown> = {}) {
  return {
    engines: null,
    excludes: null,
    customTools: null,
    customSuites: null,
    mcpDefs: [],
    mcpRuntime: {},
    docClock: {},
    loading: false,
    error: null,
    ...patch,
  };
}

describe("McpServersSection (global page)", () => {
  const saveMcpServer = vi.fn(
    async (_id: string, _def: McpServerDefinition, _ws?: string) => undefined,
  );
  const removeMcpServer = vi.fn(
    async (_id: string, _ws?: string) => undefined,
  );

  beforeEach(() => {
    saveMcpServer.mockClear();
    removeMcpServer.mockClear();
    useSettingsStore.setState({
      globalMcpDefs: [],
      globalMcpRuntime: {},
      persistByDoc: {},
      saveMcpServer,
      removeMcpServer,
      startMcpServer: vi.fn(),
      restartMcpServer: vi.fn(),
      stopMcpServer: vi.fn(),
    });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("does not auto-save or show Fix fields to save when adding a server", async () => {
    vi.useFakeTimers();
    render(<McpServersSection scope="global" />);
    fireEvent.click(screen.getByRole("button", { name: "New MCP server" }));
    await vi.advanceTimersByTimeAsync(400);
    expect(screen.getByRole("button", { name: "Create" })).toBeTruthy();
    expect(screen.queryByText("Fix fields to save")).toBeNull();
    expect(saveMcpServer).not.toHaveBeenCalled();
  });

  it("creates from the template JSON without auto-PUT while drafting", async () => {
    render(<McpServersSection scope="global" />);
    fireEvent.click(screen.getByRole("button", { name: "New MCP server" }));
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => {
      // No workspace id → the daemon document.
      expect(saveMcpServer).toHaveBeenCalledWith(
        "filesystem",
        expect.objectContaining({ command: "npx" }),
        undefined,
      );
    });
  });

  it("shows a form error instead of saving incomplete JSON", async () => {
    render(<McpServersSection scope="global" />);
    fireEvent.click(screen.getByRole("button", { name: "New MCP server" }));
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "{}" } });
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(
      await screen.findByText(
        "Valid JSON with id and stdio command is required",
      ),
    ).toBeTruthy();
    expect(saveMcpServer).not.toHaveBeenCalled();
    expect(screen.queryByText("Fix fields to save")).toBeNull();
  });

  it("deletes an existing global server", async () => {
    useSettingsStore.setState({
      globalMcpDefs: [
        {
          id: "filesystem",
          command: "npx",
          args: ["-y", "server"],
          transport: { type: "stdio" },
          timeout: 60,
        },
      ],
    });
    render(<McpServersSection scope="global" />);
    fireEvent.click(screen.getByRole("button", { name: "Delete filesystem" }));
    await waitFor(() => {
      expect(removeMcpServer).toHaveBeenCalledWith("filesystem", undefined);
    });
  });

  it("does not rewrite JSON when runtime becomes running", async () => {
    saveMcpServer.mockImplementation(async (id, def) => {
      useSettingsStore.setState({ globalMcpDefs: [{ id, ...def }] });
    });
    render(<McpServersSection scope="global" />);
    fireEvent.click(screen.getByRole("button", { name: "New MCP server" }));
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => {
      expect(saveMcpServer).toHaveBeenCalled();
    });
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    const before = box.value;
    expect(before).toContain('"command": "npx"');
    expect(before).not.toContain("running");
    useSettingsStore.setState({
      globalMcpRuntime: {
        filesystem: {
          status: "running",
          tools: [{ name: "echo", description: "" }],
        },
      },
    });
    expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe(
      before,
    );
  });

  it("offers exactly one creation affordance (no scope menu)", () => {
    render(<McpServersSection scope="global" />);
    expect(
      screen.getAllByRole("button", { name: "New MCP server" }),
    ).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "Global" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Workspace" })).toBeNull();
  });
});

describe("McpServersSection (workspace page)", () => {
  const saveMcpServer = vi.fn(
    async (_id: string, _def: McpServerDefinition, _ws?: string) => undefined,
  );
  const removeMcpServer = vi.fn(
    async (_id: string, _ws?: string) => undefined,
  );

  beforeEach(() => {
    saveMcpServer.mockClear();
    removeMcpServer.mockClear();
    useSettingsStore.setState({
      // A global server must never leak onto a workspace page.
      globalMcpDefs: [{ id: "global_fs", command: "npx" }],
      globalMcpRuntime: {},
      byWorkspace: { "ws-a": bucket() },
      persistByDoc: {},
      saveMcpServer,
      removeMcpServer,
      startMcpServer: vi.fn(),
      restartMcpServer: vi.fn(),
      stopMcpServer: vi.fn(),
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("writes to the workspace bucket and hides global servers", async () => {
    render(<McpServersSection scope="workspace" workspaceId="ws-a" />);
    expect(screen.queryByText("global_fs")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "New MCP server" }));
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => {
      expect(saveMcpServer).toHaveBeenCalledWith(
        "filesystem",
        expect.objectContaining({ command: "npx" }),
        "ws-a",
      );
    });
  });

  it("deletes from the workspace bucket", async () => {
    useSettingsStore.setState({
      byWorkspace: {
        "ws-a": bucket({ mcpDefs: [{ id: "repo_server", command: "npx" }] }),
      },
    });
    render(<McpServersSection scope="workspace" workspaceId="ws-a" />);
    fireEvent.click(screen.getByRole("button", { name: "Delete repo_server" }));
    await waitFor(() => {
      expect(removeMcpServer).toHaveBeenCalledWith("repo_server", "ws-a");
    });
  });
});
