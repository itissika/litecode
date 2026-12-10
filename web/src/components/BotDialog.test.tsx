import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { BotBody, BotInfo } from "../api/types";
import type {
  AgentProfile,
  AgentToolBinding,
  AvailableTool,
} from "../api/settings";
import { useBotStore } from "../stores/botStore";
import { FALLBACK_WORKSPACE_BUCKET } from "../stores/workspaceScope";
import { useConnectionStore } from "../stores/connectionStore";
import { EMPTY_SESSION_BUCKET, useSessionStore } from "../stores/sessionStore";
import { rpcCalls } from "../test/rpcCalls";
import { composeBotDraftTools, BotDialog } from "./BotDialog";

vi.mock("../api/settings", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../api/settings")>();
  return {
    ...actual,
    getAgent: vi.fn(),
    getAvailableTools: vi.fn(),
    getGlobalMcpServers: vi.fn(),
  };
});

import { getAgent, getAvailableTools, getGlobalMcpServers } from "../api/settings";

function bot(patch: Partial<BotInfo> = {}): BotInfo {
  return {
    id: "b1",
    name: "Researcher",
    description: "finds papers",
    body: { system_prompt: "", tools: {}, allowed_subagents: [] },
    created_at: 1,
    session_id: "s1",
    position: { kind: "none" },
    sort_order: 1,
    ...patch,
  };
}

/** The locked `default` spec the backend sends for `getAgent("default")`. */
function defaultAgent(patch: Partial<AgentProfile> = {}): AgentProfile {
  return {
    role: "primary",
    model_ref: "main/default",
    system_prompt: "builtin:default",
    description: "General purpose agent",
    tools: {
      coding: { enabled: true, preset: "ALL" },
      mind: { enabled: true, preset: null },
      subagent_tools: { enabled: true, preset: null },
      bot_tools: { enabled: true, preset: null },
    },
    allowed_subagents: ["explore"],
    builtin: true,
    ...patch,
  };
}

/** Backend catalog: built-in MCP + kernel primitives are locked; third-party MCP is selectable. */
const toolCatalog: AvailableTool[] = [
  {
    id: "coding",
    kind: "mcp",
    origin: "builtin",
    origin_scope: "core",
    permission_surface: "preset",
    locked: true,
  },
  {
    id: "mind",
    kind: "mcp",
    origin: "builtin",
    origin_scope: "core",
    permission_surface: "fixed",
    locked: true,
  },
  {
    id: "subagent_tools",
    kind: "core",
    origin: "builtin",
    permission_surface: "fixed",
    locked: true,
  },
  {
    id: "bot_tools",
    kind: "core",
    origin: "builtin",
    permission_surface: "fixed",
    locked: true,
  },
  {
    id: "mcp_github",
    kind: "mcp",
    origin: "global",
    origin_scope: "global",
    permission_surface: "fixed",
    locked: false,
  },
  {
    id: "mcp_docs",
    kind: "mcp",
    origin: "global",
    origin_scope: "global",
    permission_surface: "fixed",
    locked: false,
  },
];

const ROLE_LABEL = "Role & responsibilities";

function toolCard(toolId: string): HTMLElement {
  const card = toolToggle(toolId).closest(".tool-binding-card");
  expect(card).toBeTruthy();
  return card as HTMLElement;
}

function toolToggle(toolId: string): HTMLButtonElement {
  return screen.getByRole("button", {
    name: new RegExp(`^${toolId} tool binding`, "i"),
  }) as HTMLButtonElement;
}

function expectCard(toolId: string, state: { enabled: boolean; locked?: boolean }) {
  const card = toolCard(toolId);
  expect(card.getAttribute("data-enabled")).toBe(state.enabled ? "true" : "false");
  expect(card.getAttribute("data-locked")).toBe(
    state.locked ? "true" : null,
  );
  // Locked cards drop the on/off tag: they are records, not controls.
  if (!state.locked) {
    expect(within(card).getByText(state.enabled ? "On" : "Off")).toBeTruthy();
  }
}

beforeEach(() => {
  useBotStore.setState({ byWorkspace: {} });
  useSessionStore.setState({
    primaryAgents: [{ id: "default", description: "General" }],
    activePrimary: "default",
    availableModels: [
      {
        id: "main/default",
        api_model_id: "default",
        provider_id: "main",
        label: "Default",
        context_window: 128000,
      },
      {
        id: "main/alpha",
        api_model_id: "alpha",
        provider_id: "main",
        label: "Alpha",
        context_window: 128000,
      },
    ],
    sessions: [],
  } as never);
  vi.mocked(getAgent).mockReset();
  vi.mocked(getAvailableTools).mockReset();
  vi.mocked(getGlobalMcpServers).mockReset();
  vi.mocked(getAgent).mockResolvedValue(defaultAgent());
  vi.mocked(getAvailableTools).mockResolvedValue(toolCatalog);
  vi.mocked(getGlobalMcpServers).mockResolvedValue([]);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("BotDialog create", () => {
  it("has no template picker and starts the role box empty", async () => {
    const onClose = vi.fn();
    render(<BotDialog mode={{ kind: "create" }} onClose={onClose} />);
    await screen.findByRole("dialog");

    // D2: the base is always the built-in `default`; nothing to choose.
    expect(vi.mocked(getAgent).mock.calls).toEqual([["default"]]);
    expect(screen.queryByText("Template agent")).toBeNull();
    expect(screen.queryByText(/available as a template/i)).toBeNull();

    const roleBox = (await screen.findByLabelText(
      ROLE_LABEL,
    )) as HTMLTextAreaElement;
    // The `builtin:default` marker is never copied into the user's box.
    expect(roleBox.value).toBe("");
    expect(roleBox.placeholder).toMatch(/release captain/i);
  });

  it("shows the locked core cards and submits only non-core overrides", async () => {
    const created = bot({ id: "b-new", name: "Release bot", session_id: "s-new" });
    const sendRpc = vi.fn(async (_method: string, _params?: unknown) => ({
      bot: created,
    }));
    useConnectionStore.setState({ state: "connected", sendRpc } as never);
    const onCreated = vi.fn();
    const onClose = vi.fn();

    render(
      <BotDialog
        mode={{ kind: "create" }}
        onClose={onClose}
        onCreated={onCreated}
      />,
    );
    await screen.findByRole("dialog");
    const roleBox = await screen.findByLabelText(ROLE_LABEL);

    // Locked built-in MCP & kernel cards mirror the `default` spec.
    expectCard("coding", { enabled: true, locked: true });
    expectCard("mind", { enabled: true, locked: true });
    expectCard("subagent_tools", { enabled: true, locked: true });
    expectCard("bot_tools", { enabled: true, locked: true });
    expect(toolToggle("coding").disabled).toBe(true);
    expect(toolToggle("coding").getAttribute("aria-disabled")).toBe("true");
    expect(within(toolCard("coding")).queryByText("Locked")).toBeNull();
    // Third-party MCP servers start off and stay user-configurable.
    expectCard("mcp_github", { enabled: false });
    expectCard("mcp_docs", { enabled: false });

    fireEvent.click(toolToggle("coding"));
    expectCard("coding", { enabled: true, locked: true });

    fireEvent.change(screen.getByLabelText("Bot name"), {
      target: { value: "Release bot" },
    });
    fireEvent.change(roleBox, { target: { value: "Release captain" } });
    fireEvent.click(toolToggle("mcp_github"));
    expectCard("mcp_github", { enabled: true });
    fireEvent.click(toolToggle("mcp_docs"));
    expectCard("mcp_docs", { enabled: true });

    fireEvent.click(screen.getByRole("button", { name: "Create bot" }));

    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith(
        "bot/create",
        expect.objectContaining({ name: "Release bot" }),
      ),
    );
    const params = sendRpc.mock.calls[0][1] as {
      name: string;
      description: string;
      body: BotBody;
    };
    expect(sendRpc.mock.calls.map(([method]) => method)).toEqual(["bot/create"]);
    expect(params.body.system_prompt).toBe("Release captain");
    expect(params.body.allowed_subagents).toEqual([]);
    // Locked keys are spec-owned: the payload stays clean.
    expect(Object.keys(params.body.tools)).not.toContain("coding");
    expect(Object.keys(params.body.tools)).not.toContain("mind");
    expect(Object.keys(params.body.tools)).not.toContain("subagent_tools");
    expect(Object.keys(params.body.tools)).not.toContain("bot_tools");
    expect(params.body.tools.mcp_github).toEqual({
      enabled: true,
      preset: null,
    });
    expect(params.body.tools.mcp_docs.enabled).toBe(true);
    expect(onCreated).toHaveBeenCalledWith(created);
    expect(onClose).toHaveBeenCalled();
  });
});

describe("BotDialog edit", () => {
  const releaseBody: BotBody = {
    system_prompt: "Release captain",
    tools: {
      mcp_github: { enabled: true, preset: null },
      mcp_docs: { enabled: false, preset: null },
    },
    allowed_subagents: [],
  };

  it("rebuilds the grid from the default spec plus the saved overrides", async () => {
    render(
      <BotDialog
        mode={{ kind: "edit", bot: bot({ body: releaseBody }) }}
        onClose={vi.fn()}
      />,
    );
    await screen.findByRole("dialog");
    const roleBox = (await screen.findByLabelText(
      ROLE_LABEL,
    )) as HTMLTextAreaElement;
    expect(roleBox.value).toBe("Release captain");

    expectCard("coding", { enabled: true, locked: true });
    expectCard("mind", { enabled: true, locked: true });
    expectCard("subagent_tools", { enabled: true, locked: true });
    expectCard("mcp_github", { enabled: true });
    expectCard("mcp_docs", { enabled: false });
  });

  it("saves the role text and keeps core keys out of the payload", async () => {
    const sendRpc = vi.fn(async (_method: string, params: unknown) => ({
      bot: { ...bot(), name: (params as { name: string }).name },
    }));
    useConnectionStore.setState({ state: "connected", sendRpc } as never);
    const onClose = vi.fn();

    render(
      <BotDialog
        mode={{ kind: "edit", bot: bot({ body: releaseBody }) }}
        onClose={onClose}
      />,
    );
    await screen.findByRole("dialog");
    const roleBox = await screen.findByLabelText(ROLE_LABEL);
    fireEvent.change(screen.getByLabelText("Bot name"), {
      target: { value: "Renamed" },
    });
    fireEvent.change(roleBox, { target: { value: "Release captain, v2" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith(
        "bot/update",
        expect.objectContaining({ id: "b1", name: "Renamed" }),
      ),
    );
    const params = sendRpc.mock.calls[0][1] as { body: BotBody };
    expect(params.body.system_prompt).toBe("Release captain, v2");
    expect(params.body.allowed_subagents).toEqual([]);
    expect(Object.keys(params.body.tools)).not.toContain("coding");
    expect(Object.keys(params.body.tools)).not.toContain("mind");
    expect(params.body.tools.mcp_github).toEqual({ enabled: true, preset: null });
    expect(params.body.tools.mcp_docs).toEqual({ enabled: false, preset: null });
    expect(sendRpc.mock.calls.map(([method]) => method)).toEqual(["bot/update"]);
    expect(onClose).toHaveBeenCalled();
  });

  it("stages the model and applies it to the bot session on save", async () => {
    useSessionStore.setState({
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...EMPTY_SESSION_BUCKET,
          sessions: [{ id: "s1", model_id: "main/default" } as never],
        },
      },
    });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "bot/update") return { bot: bot({ name: "Renamed" }) };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);
    const onClose = vi.fn();

    render(<BotDialog mode={{ kind: "edit", bot: bot() }} onClose={onClose} />);
    await screen.findByRole("dialog");
    await screen.findByLabelText(ROLE_LABEL);
    fireEvent.click(screen.getByRole("button", { name: "Default" }));
    fireEvent.click(screen.getByRole("button", { name: "Alpha" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(rpcCalls(sendRpc)).toContainEqual([
        "agent/set-model",
        { session_id: "s1", model_id: "main/alpha" },
      ]),
    );
    expect(sendRpc.mock.calls.map(([method]) => method)).toEqual([
      "bot/update",
      "agent/set-model",
    ]);
    expect(onClose).toHaveBeenCalled();
  });

  it("applies a create-time model to the new bot session", async () => {
    const created = bot({ id: "b-new", name: "New bot", session_id: "s-new" });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "bot/create") return { bot: created };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);
    const onCreated = vi.fn();
    const onClose = vi.fn();

    render(
      <BotDialog
        mode={{ kind: "create" }}
        onClose={onClose}
        onCreated={onCreated}
      />,
    );
    await screen.findByRole("dialog");
    fireEvent.change(screen.getByLabelText("Bot name"), {
      target: { value: "New bot" },
    });
    await screen.findByLabelText(ROLE_LABEL);
    fireEvent.click(screen.getByRole("button", { name: "Select model" }));
    fireEvent.click(screen.getByRole("button", { name: "Alpha" }));
    fireEvent.click(screen.getByRole("button", { name: "Create bot" }));

    await waitFor(() =>
      expect(rpcCalls(sendRpc)).toContainEqual([
        "agent/set-model",
        { session_id: "s-new", model_id: "main/alpha" },
      ]),
    );
    expect(sendRpc.mock.calls.map(([method]) => method)).toEqual([
      "bot/create",
      "agent/set-model",
    ]);
    expect(onCreated).toHaveBeenCalledWith(created);
    expect(onClose).toHaveBeenCalled();
  });

  it("disables the model picker while the bot is running", async () => {
    useSessionStore.setState({
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...EMPTY_SESSION_BUCKET,
          sessions: [{ id: "s1", model_id: "main/default", running: true } as never],
        },
      },
    });

    render(<BotDialog mode={{ kind: "edit", bot: bot() }} onClose={vi.fn()} />);
    await screen.findByRole("dialog");
    await screen.findByLabelText(ROLE_LABEL);
    expect(
      (screen.getByRole("button", { name: "Default" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);
  });

  it("locks the role box and tool grid while busy, but still renames", async () => {
    useSessionStore.setState({
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...EMPTY_SESSION_BUCKET,
          sessions: [{ id: "s1", model_id: "main/default", running: true } as never],
        },
      },
    });
    const sendRpc = vi.fn(async (method: string, _params?: unknown) => {
      if (method === "bot/update") return { bot: bot({ name: "Renamed" }) };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);
    const onClose = vi.fn();

    render(
      <BotDialog
        mode={{ kind: "edit", bot: bot({ body: releaseBody }) }}
        onClose={onClose}
      />,
    );
    await screen.findByRole("dialog");
    const roleBox = await screen.findByLabelText(ROLE_LABEL);
    expect(roleBox).toHaveProperty("disabled", true);
    expect(toolToggle("coding")).toHaveProperty("disabled", true);
    expect(toolToggle("mcp_github")).toHaveProperty("disabled", true);
    expect(toolToggle("mcp_docs")).toHaveProperty("disabled", true);

    fireEvent.change(screen.getByLabelText("Bot name"), {
      target: { value: "Renamed" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith(
        "bot/update",
        expect.objectContaining({ id: "b1", name: "Renamed" }),
      ),
    );
    const params = sendRpc.mock.calls[0][1] as Record<string, unknown>;
    // A running bot keeps its body: the identity update carries no `body`.
    expect("body" in params).toBe(false);
    expect(onClose).toHaveBeenCalled();
  });

  it("lets Escape close the model menu without closing the dialog", async () => {
    useSessionStore.setState({
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...EMPTY_SESSION_BUCKET,
          sessions: [{ id: "s1", model_id: "main/default" } as never],
        },
      },
    });

    render(<BotDialog mode={{ kind: "edit", bot: bot() }} onClose={vi.fn()} />);
    await screen.findByRole("dialog");
    await screen.findByLabelText(ROLE_LABEL);
    const trigger = screen.getByRole("button", { name: "Default" });
    fireEvent.click(trigger);
    expect(document.querySelector("[data-dropdown-panel]")).toBeTruthy();

    fireEvent.keyDown(trigger, { key: "Escape" });

    expect(screen.getByRole("dialog")).toBeTruthy();
    await waitFor(() =>
      expect(document.querySelector("[data-dropdown-panel]")).toBeNull(),
    );
  });
});

describe("BotDialog load failure", () => {
  it("reports a base-spec failure and blocks submit", async () => {
    vi.mocked(getAgent).mockRejectedValue(new Error("agents unavailable"));
    const sendRpc = vi.fn();
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<BotDialog mode={{ kind: "create" }} onClose={vi.fn()} />);
    await screen.findByRole("dialog");
    const notices = await screen.findAllByText(/Could not load the bot profile/i);
    expect(notices.length).toBeGreaterThan(0);
    expect(screen.getByText(/agents unavailable/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Bot name"), {
      target: { value: "Blocked bot" },
    });
    const submit = screen.getByRole("button", {
      name: "Create bot",
    }) as HTMLButtonElement;
    expect(submit.disabled).toBe(true);
    fireEvent.click(submit);
    expect(sendRpc).not.toHaveBeenCalled();
  });
});

describe("composeBotDraftTools", () => {
  it("mirrors locked spec cards and layers only non-core overrides", () => {
    const specTools: Record<string, AgentToolBinding> = {
      coding: { enabled: true, preset: "SAFE" },
    };
    const draft = composeBotDraftTools(
      specTools,
      [
        {
          id: "coding",
          kind: "mcp",
          origin: "builtin",
          origin_scope: "core",
          permission_surface: "preset",
          locked: true,
        },
      ],
      {
        // A stale locked row in the record must not move the locked card.
        coding: { enabled: false, preset: "ALL" },
        mcp_github: { enabled: true, preset: null },
      },
    );
    expect(draft.coding).toEqual({ enabled: true, preset: "SAFE" });
    expect(draft.mcp_github).toEqual({ enabled: true, preset: null });
    expect(draft.webfetch).toBeUndefined();
    expect(draft.websearch).toBeUndefined();
  });
});
