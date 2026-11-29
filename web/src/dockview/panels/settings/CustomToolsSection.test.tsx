import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CustomToolDefinition } from "../../../api/settings";
import { useSettingsStore } from "../../../stores/settingsStore";
import { CustomToolsSection } from "./CustomToolsSection";

const echoTool: CustomToolDefinition = {
  name: "echo_py",
  description: "Echo",
  command: "python",
  args: ["echo.py"],
  timeout: 120,
  schema: { type: "object", properties: {}, required: [] },
};

function emptyDoc() {
  return {
    tools: [] as CustomToolDefinition[],
    suites: {},
    diagnostics: [],
    code_rejections: [],
  };
}

/** The "+" menu only offers the two definition kinds now. */
function startNew(kind: "tool" | "suite") {
  fireEvent.click(screen.getByRole("button", { name: "New" }));
  const panel = document.querySelector("[data-dropdown-panel]");
  expect(panel).toBeTruthy();
  const name = kind === "tool" ? "New tool" : "New suite";
  fireEvent.click(within(panel as HTMLElement).getByRole("button", { name }));
}

describe("CustomToolsSection (global page)", () => {
  const saveCustomTool = vi.fn(async () => undefined);
  const removeCustomTool = vi.fn(async () => undefined);
  const saveCustomSuite = vi.fn(async () => undefined);

  beforeEach(() => {
    saveCustomTool.mockClear();
    removeCustomTool.mockClear();
    saveCustomSuite.mockClear();
    useSettingsStore.setState({
      globalCustomTools: emptyDoc(),
      globalCustomSuites: {},
      persistByDoc: {},
      saveCustomTool,
      removeCustomTool,
      saveCustomSuite,
    });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("does not auto-save or show Fix fields to save when adding a tool", async () => {
    render(<CustomToolsSection scope="global" />);
    startNew("tool");
    expect(await screen.findByRole("button", { name: "Create" })).toBeTruthy();
    await new Promise((resolve) => setTimeout(resolve, 450));
    expect(screen.queryByText("Fix fields to save")).toBeNull();
    expect(saveCustomTool).not.toHaveBeenCalled();
  });

  it("creates from the template JSON without auto-PUT while drafting", async () => {
    render(<CustomToolsSection scope="global" />);
    startNew("tool");
    fireEvent.click(await screen.findByRole("button", { name: "Create" }));
    await waitFor(() => {
      // No workspace id → the install-wide document.
      expect(saveCustomTool).toHaveBeenCalledWith(
        "echo_py",
        expect.objectContaining({ name: "echo_py", command: "python" }),
        undefined,
      );
    });
  });

  it("shows a form error instead of saving incomplete JSON", async () => {
    render(<CustomToolsSection scope="global" />);
    startNew("tool");
    const textarea = await screen.findByRole("textbox");
    fireEvent.change(textarea, { target: { value: "{}" } });
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(
      await screen.findByText(
        "Valid JSON with name, command, and schema is required",
      ),
    ).toBeTruthy();
    expect(saveCustomTool).not.toHaveBeenCalled();
    expect(screen.queryByText("Fix fields to save")).toBeNull();
  });

  it("deletes an existing global tool", async () => {
    useSettingsStore.setState({
      globalCustomTools: { ...emptyDoc(), tools: [echoTool] },
    });
    render(<CustomToolsSection scope="global" />);
    fireEvent.click(screen.getByRole("button", { name: "Delete echo_py" }));
    await waitFor(() => {
      expect(removeCustomTool).toHaveBeenCalledWith("echo_py", undefined);
    });
  });

  it("shows code admission warnings instead of hiding rejected tools", () => {
    useSettingsStore.setState({
      globalCustomTools: {
        ...emptyDoc(),
        tools: [echoTool],
        code_rejections: [
          { name: "deck.slide", reason: "tool 'deck.slide' has no data schema" },
        ],
      },
    });
    render(<CustomToolsSection scope="global" />);
    expect(screen.getByText("Code admission warnings")).toBeTruthy();
    expect(screen.getByText(/has no data schema/)).toBeTruthy();
  });

  it("keeps one creation menu and no dual-scope switcher", () => {
    render(<CustomToolsSection scope="global" />);
    expect(screen.getAllByRole("button", { name: "New" })).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "New global" })).toBeNull();
    expect(screen.queryByRole("button", { name: "New workspace" })).toBeNull();
    expect(screen.queryByText("Workspace")).toBeNull();
  });

  it("creates a suite as one group definition", async () => {
    render(<CustomToolsSection scope="global" />);
    startNew("suite");
    fireEvent.change(await screen.findByPlaceholderText("suite_id"), {
      target: { value: "deck" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save suite" }));
    await waitFor(() => {
      expect(saveCustomSuite).toHaveBeenCalledWith(
        "deck",
        { label: "Deck", rules: [] },
        undefined,
      );
    });
  });
});

describe("CustomToolsSection (workspace page)", () => {
  const saveCustomTool = vi.fn(async () => undefined);
  const removeCustomTool = vi.fn(async () => undefined);

  beforeEach(() => {
    saveCustomTool.mockClear();
    removeCustomTool.mockClear();
    useSettingsStore.setState({
      globalCustomTools: { ...emptyDoc(), tools: [echoTool] },
      byWorkspace: {
        "ws-a": {
          engines: null,
          excludes: null,
          customTools: emptyDoc(),
          customSuites: {},
          mcpDefs: [],
          mcpRuntime: {},
          docClock: {},
          loading: false,
          error: null,
        },
      },
      persistByDoc: {},
      saveCustomTool,
      removeCustomTool,
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("reads and writes only the workspace bucket", async () => {
    render(<CustomToolsSection scope="workspace" workspaceId="ws-a" />);
    // The global tool is invisible on a workspace page.
    expect(screen.queryByText("echo_py")).toBeNull();
    startNew("tool");
    fireEvent.click(await screen.findByRole("button", { name: "Create" }));
    await waitFor(() => {
      expect(saveCustomTool).toHaveBeenCalledWith(
        "echo_py",
        expect.objectContaining({ name: "echo_py" }),
        "ws-a",
      );
    });
  });

  it("deletes from the workspace bucket", async () => {
    useSettingsStore.setState({
      byWorkspace: {
        "ws-a": {
          engines: null,
          excludes: null,
          customTools: { ...emptyDoc(), tools: [echoTool] },
          customSuites: {},
          mcpDefs: [],
          mcpRuntime: {},
          docClock: {},
          loading: false,
          error: null,
        },
      },
    });
    render(<CustomToolsSection scope="workspace" workspaceId="ws-a" />);
    fireEvent.click(screen.getByRole("button", { name: "Delete echo_py" }));
    await waitFor(() => {
      expect(removeCustomTool).toHaveBeenCalledWith("echo_py", "ws-a");
    });
  });
});
