import {
  cleanup,
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AgentProfile } from "../api/settings";
import type { SessionInfo } from "../api/types";
import { uploadMedia } from "../api/media";
import { EMPTY_BOT_BUCKET, useBotStore } from "../stores/botStore";
import { FALLBACK_WORKSPACE_BUCKET } from "../stores/workspaceScope";
import { useConnectionStore } from "../stores/connectionStore";
import { appendComposerText } from "../stores/composerDraft";
import { useMessageStore } from "../stores/messageStore";
import { EMPTY_SESSION_BUCKET, useSessionStore } from "../stores/sessionStore";
import { useToastStore } from "../stores/toastStore";
import { EMPTY_SLICE, useTurnStore } from "../stores/turnStore";
import {
  DRAFT_TOO_LONG,
  MAX_DRAFT_CHARS,
  MAX_MESSAGE_CHARS,
  MESSAGE_TOO_LONG,
} from "../lib/composerLimits";
import { rpcCalls } from "../test/rpcCalls";
import { AgentChatInput, composerPlaceholder } from "./AgentChatInput";
import { composerEditor, composerText, pressComposerKey, setComposerText } from "./mention/composerDom";

const COMPOSER = "Message the agent";

vi.mock("../api/media", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../api/media")>();
  return {
    ...actual,
    fetchMediaPolicy: vi.fn(async () => actual.DEFAULT_MEDIA_POLICY),
    uploadMedia: vi.fn(),
  };
});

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

const MEDIA_REF = `litecode-media:${"a".repeat(64)}.jpg`;

const botProfile: AgentProfile = {
  role: "primary",
  model_ref: "openai/model-1",
  system_prompt: "",
  description: "",
  tools: {},
  allowed_subagents: [],
};

function seedSessionRow(patch: Partial<SessionInfo> = {}) {
  useSessionStore.setState({
    byWorkspace: {
      [FALLBACK_WORKSPACE_BUCKET]: {
        ...EMPTY_SESSION_BUCKET,
        sessions: [
          {
            id: "session-1",
        project: "",
        updated_at: 0,
        preview: "",
        running: false,
        turn: null,
        agent_id: "bot_b1",
        api_model_id: "model-1",
        ...patch,
          },
        ],
      },
    },
  });
}

function seedSession(sessionId: string) {
  useSessionStore.setState({
    primaryAgents: [],
    availableModels: [
      {
        id: "openai/model-1",
        api_model_id: "model-1",
        provider_id: "openai",
        label: "Model 1",
        context_window: 1000,
      },
    ],
    byId: new Map([
      [
        sessionId,
        {
          activePrimary: "default",
          pendingPrimaryId: null,
          modelId: "openai/model-1",
          apiModelId: "model-1",
          label: "Model 1",
          thinkingTier: "medium",
          contextMode: "standard",
          pendingThinkingTier: null,
          pendingContextMode: null,
        },
      ],
    ]),
  } as never);
}

beforeEach(() => {
  useTurnStore.setState({ byId: new Map() });
  useMessageStore.setState({ bySession: new Map() });
  useToastStore.setState({ toasts: [] });
  useBotStore.setState({ byWorkspace: {} });
  useConnectionStore.setState({
    state: "connected",
    sendRpc: vi.fn(async () => ({ started: true })),
  } as never);
  vi.mocked(getAgent).mockReset();
  vi.mocked(getAgent).mockResolvedValue(botProfile);
  vi.mocked(getAvailableTools).mockReset();
  vi.mocked(getAvailableTools).mockResolvedValue([]);
  vi.mocked(getGlobalMcpServers).mockReset();
  vi.mocked(getGlobalMcpServers).mockResolvedValue([]);
  seedSession("session-1");
});

afterEach(() => {
  cleanup();
  useTurnStore.setState({ byId: new Map() });
  useMessageStore.setState({ bySession: new Map() });
  useToastStore.setState({ toasts: [] });
  useSessionStore.setState({
    byId: new Map(),
    byWorkspace: {},
    primaryAgents: [],
    availableModels: [],
  } as never);
  useBotStore.setState({ byWorkspace: {} });
});

describe("AgentChatInput silent send", () => {
  it("blocks a message over the hard limit and explains why", () => {
    const sendRpc = vi.fn(async () => ({ started: true }));
    useConnectionStore.setState({ state: "connected", sendRpc } as never);
    render(<AgentChatInput sessionId="session-1" />);

    setComposerText(COMPOSER, "x".repeat(MAX_MESSAGE_CHARS + 1));
    const send = screen.getByTitle(MESSAGE_TOO_LONG) as HTMLButtonElement;
    expect(send.disabled).toBe(true);

    pressComposerKey(COMPOSER, "Enter");
    expect(sendRpc).not.toHaveBeenCalled();
    expect(
      useToastStore.getState().toasts.map((toast) => toast.message),
    ).toContain(MESSAGE_TOO_LONG);
  });

  it("clears a draft above the retention ceiling instead of holding it", () => {
    render(<AgentChatInput sessionId="session-1" />);

    const field = document.querySelector(`[aria-label="${COMPOSER}"]`);
    if (!field) throw new Error("composer missing");
    fireEvent.paste(field, {
      clipboardData: {
        getData: (type: string) =>
          type === "text/plain" ? "x".repeat(MAX_DRAFT_CHARS + 1) : "",
        items: [],
        files: [],
      },
    });

    expect(composerText(COMPOSER)).toBe("");
    expect(
      useToastStore.getState().toasts.map((toast) => toast.message),
    ).toContain(DRAFT_TOO_LONG);
  });

  it("queues on Enter while a turn runs: no toast, no optimistic row, draft clears on ack", async () => {
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/pending-enqueue") {
        return {
          queued: true,
          pending_messages: [{ id: "p1", text: "second try" }],
        };
      }
      return { started: true };
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);
    useTurnStore.setState({
      byId: new Map([["session-1", { ...EMPTY_SLICE, runState: "running" }]]),
    });
    render(<AgentChatInput sessionId="session-1" />);

    setComposerText(COMPOSER, "second try");
    pressComposerKey(COMPOSER, "Enter");

    expect(rpcCalls(sendRpc)).toContainEqual([
      "session/pending-enqueue",
      { text: "second try", session_id: "session-1" },
    ]);
    // The queue lives on the server: no optimistic transcript row, no toast.
    expect(
      useMessageStore.getState().bySession.get("session-1")?.pendingUser,
    ).toBeFalsy();
    expect(useToastStore.getState().toasts).toEqual([]);
    await waitFor(() => expect(composerText(COMPOSER)).toBe(""));
    expect(
      useTurnStore.getState().byId.get("session-1")?.pendingMessages,
    ).toEqual([{ id: "p1", text: "second try" }]);
  });

  it("swaps the single live-turn button to queue when a draft exists", () => {
    useTurnStore.setState({
      byId: new Map([["session-1", { ...EMPTY_SLICE, runState: "running" }]]),
    });
    render(<AgentChatInput sessionId="session-1" />);

    // No draft: the one action button is Cancel, glowing with the turn.
    expect(screen.getByTitle("Cancel")).toBeTruthy();
    expect(screen.queryByTitle("Queue for the next step")).toBeNull();
    expect(screen.queryByTitle("Send")).toBeNull();

    // A draft turns the same slot into the queue action, glow kept.
    setComposerText(COMPOSER, "steer");
    expect(screen.getByTitle("Queue for the next step")).toBeTruthy();
    expect(screen.queryByTitle("Cancel")).toBeNull();
    expect(
      screen.getAllByTitle(/^(Cancel|Queue for the next step|Send)$/),
    ).toHaveLength(1);
  });

  it("queues while an auto compaction runs in the turn; manual compaction does not block send", async () => {
    const sendRpc = vi.fn(async () => ({ queued: true }));
    useConnectionStore.setState({ state: "connected", sendRpc } as never);
    // Auto compaction: the turn is alive, so the queue action stays available.
    useTurnStore.setState({
      byId: new Map([
        ["session-1", { ...EMPTY_SLICE, runState: "running", compacting: true }],
      ]),
    });
    render(<AgentChatInput sessionId="session-1" />);

    setComposerText(COMPOSER, "steer");
    expect(screen.getByTitle("Queue for the next step")).toBeTruthy();
    pressComposerKey(COMPOSER, "Enter");
    expect(rpcCalls(sendRpc)).toContainEqual([
      "session/pending-enqueue",
      { text: "steer", session_id: "session-1" },
    ]);

    // Manual compaction is a separate session axis: an idle session may send
    // while it runs.
    act(() => {
      useTurnStore.setState({
        byId: new Map([
          [
            "session-1",
            {
              ...EMPTY_SLICE,
              runState: "idle",
              compacting: true,
              manualCompacting: true,
            },
          ],
        ]),
      });
    });
    setComposerText(COMPOSER, "steer again");
    const send = screen.getByTitle("Send") as HTMLButtonElement;
    expect(send.disabled).toBe(false);
    expect(screen.queryByTitle("Queue for the next step")).toBeNull();
    pressComposerKey(COMPOSER, "Enter");
    await waitFor(() => {
      expect(rpcCalls(sendRpc)).toContainEqual([
        "agent/run",
        expect.objectContaining({
          input: "steer again",
          session_id: "session-1",
        }),
      ]);
    });

    // An automatic branch that outlives the turn keeps the marker but does not
    // own the manual lease, so the next send stays available.
    act(() => {
      useTurnStore.setState({
        byId: new Map([
          ["session-1", { ...EMPTY_SLICE, runState: "idle", compacting: true }],
        ]),
      });
    });
    setComposerText(COMPOSER, "after auto");
    const sendAfterAuto = screen.getByTitle("Send") as HTMLButtonElement;
    expect(sendAfterAuto.disabled).toBe(false);
  });

  it("stacks the three glyphs in one box and scales the live one in", () => {
    render(<AgentChatInput sessionId="session-1" />);
    // Only the live layer is on; the others are held at scale .35 / alpha 0 so
    // they can cross-scale into place when the state flips. The cancel skin nests
    // a box of its own (stop square ↔ cancelling swirl), read separately.
    const onFlags = (box: Element | null) =>
      Array.from(box!.children).map((n) => n.getAttribute("data-on"));
    const layersOf = (btn: HTMLElement) =>
      onFlags(btn.querySelector(".composer-action-icons"));
    const innerOf = (btn: HTMLElement) =>
      onFlags(
        btn.querySelector(".composer-action-icons .composer-action-icons"),
      );

    const send = screen.getByTitle("Send");
    expect(send.getAttribute("type")).toBe("submit");
    expect(layersOf(send)).toEqual(["true", "false", "false"]);
    // The queue glyph is that same arrow turned 90° counter-clockwise (up).
    expect(
      send.querySelector(".composer-action-icons")!.children[1]!.getAttribute(
        "class",
      ),
    ).toContain("-rotate-90");

    act(() => {
      useTurnStore.setState({
        byId: new Map([
          ["session-1", { ...EMPTY_SLICE, runState: "running" }],
        ]),
      });
    });
    const cancel = screen.getByTitle("Cancel");
    expect(cancel.getAttribute("type")).toBe("button");
    expect(layersOf(cancel)).toEqual(["false", "false", "true"]);
    expect(innerOf(cancel)).toEqual(["false", "true"]);

    act(() => {
      useTurnStore.setState({
        byId: new Map([
          ["session-1", { ...EMPTY_SLICE, runState: "cancelling" }],
        ]),
      });
    });
    expect(innerOf(screen.getByTitle("Cancel"))).toEqual(["true", "false"]);

    setComposerText(COMPOSER, "steer");
    const queue = screen.getByTitle("Queue for the next step");
    expect(layersOf(queue)).toEqual(["false", "true", "false"]);
    // One node throughout: the swap only moves the glyphs, so focus and the
    // keyboard press feedback (sendBtnRef → .send-press) survive it.
    expect(queue).toBe(send);
  });

  it("appends a recalled queued batch to the draft instead of replacing it", () => {
    render(<AgentChatInput sessionId="session-1" />);
    setComposerText(COMPOSER, "my draft");

    act(() => {
      appendComposerText("session-1", "queued one\n\nqueued two");
    });
    expect(composerText(COMPOSER)).toBe("my draft\n\nqueued one\n\nqueued two");

    // Another session's recall never lands in this composer.
    act(() => {
      appendComposerText("session-2", "elsewhere");
    });
    expect(composerText(COMPOSER)).toBe("my draft\n\nqueued one\n\nqueued two");
  });

  it("fills an empty draft with the recalled text verbatim", () => {
    render(<AgentChatInput sessionId="session-1" />);
    act(() => {
      appendComposerText("session-1", "queued");
    });
    expect(composerText(COMPOSER)).toBe("queued");
  });

  it("keeps the draft and does not toast when start rejects", () => {
    useConnectionStore.setState({
      state: "connected",
      sendRpc: undefined,
    } as never);
    render(<AgentChatInput sessionId="session-1" />);

    setComposerText(COMPOSER, "hello");
    pressComposerKey(COMPOSER, "Enter");

    expect(useToastStore.getState().toasts).toEqual([]);
    expect(composerText(COMPOSER)).toBe("hello");
    expect(
      useTurnStore.getState().byId.get("session-1")?.runState ?? "idle",
    ).toBe("idle");
  });

  it("keeps Shift+Enter as a newline and does not send", () => {
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({ started: true })),
    } as never);
    render(<AgentChatInput sessionId="session-1" />);
    setComposerText(COMPOSER, "hello");
    composerEditor(COMPOSER).commands.focus("end");
    pressComposerKey(COMPOSER, "Enter", true);
    expect(useConnectionStore.getState().sendRpc).not.toHaveBeenCalled();
    expect(composerText(COMPOSER)).toBe("hello\n");
  });
});

describe("AgentPicker bots", () => {
  const researcher = {
    id: "b1",
    name: "Researcher",
    description: "finds papers",
    body: { system_prompt: "", tools: {}, allowed_subagents: [] },
    created_at: 1,
    session_id: "session-1",
    position: { kind: "none" } as const,
    sort_order: 1,
  };

  it("keeps a bot session's identity fixed and opens the bot editor", async () => {
    const byId = new Map(useSessionStore.getState().byId);
    byId.set("session-1", {
      ...(byId.get("session-1") as object),
      activePrimary: "bot_b1",
    } as never);
    useSessionStore.setState({
      byId,
      primaryAgents: [{ id: "default", description: "" }],
    } as never);
    useBotStore.setState({ byWorkspace: { [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_BOT_BUCKET, bots: [researcher] } } });

    render(<AgentChatInput sessionId="session-1" />);

    // The bot's name is the control label; there is no normal agent switcher
    // and no raw bot profile id.
    const trigger = screen.getByRole("button", { name: "Researcher" });
    expect(trigger.getAttribute("aria-haspopup")).toBe("dialog");
    expect(screen.queryByTitle("default")).toBeNull();
    expect(screen.queryByText("bot_b1")).toBeNull();

    fireEvent.click(trigger);
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("Edit bot")).toBeTruthy();
  });

  it("treats session.bot null as no bot even when the directory has a stale record", () => {
    seedSessionRow({ bot: null });
    useBotStore.setState({ byWorkspace: { [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_BOT_BUCKET, bots: [researcher] } } });

    render(<AgentChatInput sessionId="session-1" />);
    expect(screen.queryByRole("button", { name: "Researcher" })).toBeNull();
  });

  it("labels from session.bot, not the stale directory name", () => {
    seedSessionRow({ bot: { id: "b1", name: "Session identity" } });
    useBotStore.setState({ byWorkspace: { [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_BOT_BUCKET, bots: [researcher] } } });

    render(<AgentChatInput sessionId="session-1" />);
    expect(
      screen.getByRole("button", { name: "Session identity" }),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Researcher" })).toBeNull();
  });
});

describe("AgentChatInput — subagent variant", () => {
  it("keeps model / thinking tier / context mode + the usage ring", () => {
    render(<AgentChatInput sessionId="session-1" variant="subagent" />);

    expect(screen.getByTestId("subagent-controls")).toBeTruthy();
    expect(screen.getByTitle("Model: Model 1")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Med" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Default" })).toBeTruthy();
    expect(screen.getByTitle("Context usage")).toBeTruthy();
  });

  it("mounts no composer: no textarea, no send/cancel, no notification bell", () => {
    render(<AgentChatInput sessionId="session-1" variant="subagent" />);

    expect(document.querySelector("textarea")).toBeNull();
    expect(document.querySelector(`[aria-label="${COMPOSER}"]`)).toBeNull();
    expect(screen.queryByTitle("Send")).toBeNull();
    expect(screen.queryByTitle("Cancel")).toBeNull();
  });

  it("drops the agent picker: a child's identity is fixed by its profile", () => {
    useSessionStore.setState({
      primaryAgents: [{ id: "default", description: "" }],
    } as never);

    const primary = render(<AgentChatInput sessionId="session-1" />);
    expect(screen.getByTitle("default")).toBeTruthy();
    primary.unmount();

    render(<AgentChatInput sessionId="session-1" variant="subagent" />);
    expect(screen.queryByTitle("default")).toBeNull();
  });

  it("keeps the ring but drops its Compaction action (read-only)", () => {
    const primary = render(<AgentChatInput sessionId="session-1" />);
    fireEvent.click(screen.getByTitle("Context usage"));
    expect(screen.getByLabelText("Compact context")).toBeTruthy();
    primary.unmount();

    render(<AgentChatInput sessionId="session-1" variant="subagent" />);
    fireEvent.click(screen.getByTitle("Context usage"));
    expect(screen.getByText("No context usage yet")).toBeTruthy();
    expect(screen.queryByLabelText("Compact context")).toBeNull();
  });
});

describe("AgentChatInput model gate", () => {
  /** A session the server has not repaired yet: no stored model. */
  function dropSessionModel() {
    const byId = new Map(useSessionStore.getState().byId);
    const current = byId.get("session-1");
    byId.set("session-1", {
      ...(current as object),
      modelId: null,
      apiModelId: null,
      label: "",
    } as never);
    useSessionStore.setState({ byId } as never);
  }

  it("sends when the session has no model yet but the catalog has one", async () => {
    dropSessionModel();
    render(<AgentChatInput sessionId="session-1" />);
    setComposerText(COMPOSER, "hello");

    const send = screen.getByTitle("Send") as HTMLButtonElement;
    expect(send.disabled).toBe(false);
    fireEvent.click(send);

    await waitFor(() => {
      expect(useTurnStore.getState().byId.get("session-1")?.runState).toBe(
        "running",
      );
    });
  });

  it("stays blocked when no model exists at all", () => {
    dropSessionModel();
    useSessionStore.setState({ availableModels: [] } as never);
    render(<AgentChatInput sessionId="session-1" />);
    setComposerText(COMPOSER, "hello");

    expect((screen.getByTitle("Send") as HTMLButtonElement).disabled).toBe(true);
    pressComposerKey(COMPOSER, "Enter");
    expect(useTurnStore.getState().byId.get("session-1")?.runState ?? "idle").toBe(
      "idle",
    );
    expect(useConnectionStore.getState().sendRpc).not.toHaveBeenCalled();
  });

  it("stays blocked when availableModels is empty even if sessionModelId is stale", () => {
    useSessionStore.setState({ availableModels: [] } as never);
    render(<AgentChatInput sessionId="session-1" />);
    setComposerText(COMPOSER, "hello");

    expect((screen.getByTitle("Send") as HTMLButtonElement).disabled).toBe(true);
    pressComposerKey(COMPOSER, "Enter");
    expect(useConnectionStore.getState().sendRpc).not.toHaveBeenCalled();
  });
});

describe("AgentChatInput images", () => {
  beforeEach(() => {
    vi.mocked(uploadMedia).mockResolvedValue({
      ref: MEDIA_REF,
      kind: "image",
      mime: "image/jpeg",
      byte_len: 3,
      width: 4,
      height: 4,
      estimated_tokens: 16,
    });
    URL.createObjectURL = vi.fn(() => "blob:preview");
    URL.revokeObjectURL = vi.fn();
  });

  async function pasteShot() {
    const file = new File([new Uint8Array([1, 2, 3])], "shot.png", {
      type: "image/png",
    });
    const field = document.querySelector(`[aria-label="${COMPOSER}"]`);
    if (!field) throw new Error("composer missing");
    fireEvent.paste(field, {
      clipboardData: {
        getData: () => "",
        items: [
          {
            kind: "file",
            type: "image/png",
            getAsFile: () => file,
          },
        ],
        files: [file],
      },
    });
    await waitFor(() => expect(uploadMedia).toHaveBeenCalled());
    await screen.findByTestId("composer-images");
  }

  function allowImages() {
    useSessionStore.setState({
      availableModels: [
        {
          id: "openai/model-1",
          api_model_id: "model-1",
          provider_id: "openai",
          label: "Model 1",
          context_window: 1000,
          modalities: ["text", "image"],
        },
      ],
    } as never);
  }

  it("blocks upload upfront when the model has no image modality", async () => {
    vi.mocked(uploadMedia).mockClear();
    render(<AgentChatInput sessionId="session-1" />);
    const field = document.querySelector(`[aria-label="${COMPOSER}"]`);
    if (!field) throw new Error("composer missing");
    const file = new File([new Uint8Array([1, 2, 3])], "shot.png", { type: "image/png" });
    fireEvent.paste(field, {
      clipboardData: {
        getData: () => "",
        items: [{ kind: "file", type: "image/png", getAsFile: () => file }],
        files: [file],
      },
    });
    expect(uploadMedia).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts.map((toast) => toast.message)).toContain(
      "Switch to a model that supports images",
    );
  });

  it("blocks send and masks recalled attachments when the model lacks that modality", () => {
    render(<AgentChatInput sessionId="session-1" />);
    act(() => {
      appendComposerText("session-1", "", [MEDIA_REF]);
    });
    expect(screen.getByText("Unsupported")).toBeTruthy();
    const send = screen.getByTitle(
      "Switch to a model that supports images",
    ) as HTMLButtonElement;
    expect(send.disabled).toBe(true);
    pressComposerKey(COMPOSER, "Enter");
    expect(useConnectionStore.getState().sendRpc).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts.map((toast) => toast.message)).toContain(
      "Switch to a model that supports images",
    );
  });

  it("sends an image on its own when the model accepts images", async () => {
    allowImages();
    render(<AgentChatInput sessionId="session-1" />);
    await pasteShot();
    expect(screen.queryByText("Unsupported")).toBeNull();
    const send = screen.getByTitle("Send") as HTMLButtonElement;
    expect(send.disabled).toBe(false);
    pressComposerKey(COMPOSER, "Enter");
    await waitFor(() => {
      expect(rpcCalls(useConnectionStore.getState().sendRpc)).toContainEqual([
        "agent/run",
        expect.objectContaining({
          input: "",
          session_id: "session-1",
          images: [{ ref: MEDIA_REF }],
        }),
      ]);
    });
  });

  it("rejects an oversized 500MB video upfront via ctx policy without uploading", async () => {
    vi.mocked(uploadMedia).mockClear();
    render(<AgentChatInput sessionId="session-1" />);
    const hugeVideo = new File([new Uint8Array([0])], "huge.mp4", {
      type: "video/mp4",
    });
    Object.defineProperty(hugeVideo, "size", { value: 500 * 1024 * 1024 });
    const field = document.querySelector(`[aria-label="${COMPOSER}"]`);
    if (!field) throw new Error("composer missing");
    fireEvent.paste(field, {
      clipboardData: {
        getData: () => "",
        items: [{ kind: "file", type: "video/mp4", getAsFile: () => hugeVideo }],
        files: [hugeVideo],
      },
    });
    expect(uploadMedia).not.toHaveBeenCalled();
    expect(
      useToastStore.getState().toasts.some((t) => t.message.includes("ctx limit")),
    ).toBe(true);
  });

  it("puts recalled images back on the draft", () => {
    render(<AgentChatInput sessionId="session-1" />);
    act(() => {
      appendComposerText("session-1", "look", [MEDIA_REF]);
    });
    expect(screen.getByTestId("composer-images")).toBeTruthy();
    expect(composerText(COMPOSER)).toBe("look");
    expect(screen.getByText("Unsupported")).toBeTruthy();
  });
});

describe("AgentChatInput composer height", () => {
  function composerBox(): HTMLElement {
    const field = document.querySelector(`[aria-label="${COMPOSER}"]`);
    const box = field?.closest(".max-h-48");
    if (!box) throw new Error("composer box missing");
    return box as HTMLElement;
  }

  it("keeps a dragged height while a draft is present and drops it when the draft is cleared", () => {
    render(<AgentChatInput sessionId="session-1" />);
    const box = composerBox();
    setComposerText(COMPOSER, "a long draft");
    box.style.height = "280px";
    box.style.maxHeight = "none";

    setComposerText(COMPOSER, "still drafting");
    expect(box.style.height).toBe("280px");
    expect(box.style.maxHeight).toBe("none");

    setComposerText(COMPOSER, "");
    expect(box.style.height).toBe("");
    expect(box.style.maxHeight).toBe("");
  });
});

describe("composer placeholder", () => {
  function shownPlaceholder(): string | null {
    return (
      document
        .querySelector(`[aria-label="${COMPOSER}"] p`)
        ?.getAttribute("data-placeholder") ?? null
    );
  }

  it("picks the hint from connection, model, and turn state", () => {
    expect(
      composerPlaceholder({
        connected: true,
        hasModel: true,
        manualCompacting: false,
        queuing: false,
      }),
    ).toBe("@ file / knowledge · # symbol · / skill");
    expect(
      composerPlaceholder({
        connected: true,
        hasModel: true,
        manualCompacting: false,
        queuing: true,
      }),
    ).toBe("Queue a follow-up…");
    expect(
      composerPlaceholder({
        connected: false,
        hasModel: true,
        manualCompacting: false,
        queuing: true,
      }),
    ).toBe("Reconnecting…");
    expect(
      composerPlaceholder({
        connected: true,
        hasModel: false,
        manualCompacting: true,
        queuing: false,
      }),
    ).toBe("Add a model in Settings");
    expect(
      composerPlaceholder({
        connected: true,
        hasModel: true,
        manualCompacting: true,
        queuing: false,
      }),
    ).toBe("Compacting context…");
  });

  it("shows the queue hint during a live turn and the compact hint when idle", () => {
    useTurnStore.setState({
      byId: new Map([["session-1", { ...EMPTY_SLICE, runState: "running", compacting: true }]]),
    });
    render(<AgentChatInput sessionId="session-1" />);
    expect(shownPlaceholder()).toBe("Queue a follow-up…");

    act(() => {
      useTurnStore.setState({
        byId: new Map([
          [
            "session-1",
            {
              ...EMPTY_SLICE,
              runState: "idle",
              compacting: true,
              manualCompacting: true,
            },
          ],
        ]),
      });
    });
    expect(shownPlaceholder()).toBe("Compacting context…");
  });
});