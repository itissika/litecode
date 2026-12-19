import { beforeEach, describe, expect, it, vi } from "vitest";

import { isCompactCutRow } from "../api/adapter";
import type { SessionInfo, SessionSnapshot } from "../api/types";
import { useConnectionStore } from "./connectionStore";
import { useMessageStore } from "./messageStore";
import {
  EMPTY_SESSION_BUCKET,
  getSessionBucket,
  useSessionStore,
} from "./sessionStore";
import { FALLBACK_WORKSPACE_BUCKET } from "./workspaceScope";
import { useTurnStore } from "./turnStore";

function seedSessions(sessions: SessionInfo[]) {
  useSessionStore.setState({
    byWorkspace: {
      [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_SESSION_BUCKET, sessions },
    },
    deletedSessionIds: {},
  });
}

function sessions() {
  return getSessionBucket(useSessionStore.getState()).sessions;
}

vi.stubGlobal(
  "window",
  Object.assign(globalThis, {
    requestAnimationFrame: (fn: FrameRequestCallback) => {
      fn(0);
      return 0;
    },
    cancelAnimationFrame: () => {},
  }),
);

describe("sessionStore lifecycle turn_finished", () => {
  beforeEach(() => {
    useTurnStore.setState({ byId: new Map() });
    seedSessions([
      {
        id: "s1",
        project: "/p",
        updated_at: 1,
        preview: "",
        running: true,
        turn: {
          turn_id: "t1",
          phase: "calling_llm",
          step: 1,
          step_max: 5,
          started_at_ms: 1,
        },
        agent_id: "default",
        model_id: null,
        api_model_id: "m",
        step_kinds: [],
      } satisfies SessionInfo,
    ]);

    useTurnStore.getState().applySnapshotTurn("s1", {
      turn_id: "t1",
      phase: "calling_llm",
      step: 1,
      step_max: 5,
      started_at_ms: 1,
    });
  });

  it("turn_finished forces turnStore idle and clears list running", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "turn_finished",
        turn: null,
      });

    expect(sessions()[0].running).toBe(false);
    expect(sessions()[0].turn).toBeNull();
    expect(useTurnStore.getState().byId.get("s1")!.runState).toBe("idle");
    expect(useTurnStore.getState().byId.get("s1")!.currentTurnId).toBeNull();
  });

  it("turn_finished does not idle an optimistic next start", () => {
    useTurnStore.setState({
      byId: new Map([
        [
          "s1",
          {
            ...useTurnStore.getState().byId.get("s1")!,
            runState: "running",
            currentTurnId: null,
          },
        ],
      ]),
    });
    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "turn_finished",
        turn: {
          turn_id: "t1",
          phase: "idle",
          step: 1,
          step_max: 5,
          started_at_ms: 1,
        },
      });
    expect(useTurnStore.getState().byId.get("s1")!.runState).toBe("running");
    expect(useTurnStore.getState().byId.get("s1")!.currentTurnId).toBeNull();
    expect(sessions()[0].running).toBe(false);
  });
});

describe("sessionStore session list ordering", () => {
  function info(id: string, updated_at: number, preview = ""): SessionInfo {
    return {
      id,
      project: "/p",
      updated_at,
      preview,
      running: false,
      turn: null,
      agent_id: "default",
      model_id: null,
      api_model_id: "m",
      step_kinds: [],
    };
  }

  const MIN = 60_000;

  beforeEach(() => {
    seedSessions([info("s-old", MIN, "old"), info("s-new", 2 * MIN, "new")]);
  });

  it("keeps sessions sorted by updated_at desc on preview_updated", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s-old",
        event: "preview_updated",
        turn: null,
        preview: "fresh",
        updated_at: 3 * MIN,
      });
    expect(sessions().map((s) => s.id)).toEqual(["s-old", "s-new"]);
  });

  it("does not reorder sessions whose activity is inside the same minute", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionList(
        FALLBACK_WORKSPACE_BUCKET,
        [info("s-old", MIN), info("s-new", 2 * MIN)],
        [],
      );
    expect(sessions().map((s) => s.id)).toEqual(["s-new", "s-old"]);

    const flush = (sessionId: string, ms: number) =>
      useSessionStore
        .getState()
        .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
          session_id: sessionId,
          event: "preview_updated",
          turn: null,
          assistant_preview: `${sessionId} token ${ms}`,
          updated_at: 2 * MIN + 1000 + ms,
        });
    const ticks: Array<[string, number]> = [];
    for (let i = 0; i < 8; i++) {
      const ms = i * 160;
      ticks.push(
        i % 2 === 0 ? ["s-old", ms] : ["s-new", ms],
        i % 2 === 0 ? ["s-new", ms + 80] : ["s-old", ms + 80],
      );
    }

    for (const [sessionId, ms] of ticks) {
      flush(sessionId, ms);
      expect(sessions().map((s) => s.id)).toEqual(["s-new", "s-old"]);
    }
  });

  it("sorts an upserted new session into place instead of appending", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s-brand",
        event: "turn_started",
        turn: {
          turn_id: "t1",
          phase: "calling_llm",
          step: 1,
          step_max: 5,
          started_at_ms: 1,
        },
        updated_at: 0,
      });
    expect(sessions().map((s) => s.id)).toEqual([
      "s-new",
      "s-old",
      "s-brand",
    ]);
    const fresh = sessions().find((s) => s.id === "s-brand");
    expect(fresh?.title).toBeNull();
    expect(fresh?.folder_id).toBeNull();
  });

  it("sorts the list handed to onWorkspaceSessionList", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionList(
        FALLBACK_WORKSPACE_BUCKET,
        [info("a", 0), info("b", 2 * MIN), info("c", MIN)],
        [],
      );
    expect(sessions().map((s) => s.id)).toEqual(["b", "c", "a"]);
  });
});

describe("sessionStore applySnapshot transcript hydrate", () => {
  function snap(
    sessionId: string,
    len: number,
    turn: SessionSnapshot["turn"] = null,
  ): SessionSnapshot {
    return {
      session_id: sessionId,
      project: "/p",
      agent_id: "default",
      api_model_id: "m",
      buffer: { last_seq: len - 1, next_seq: len, revision: 1 },
      turn,
      context_window: 0,
    };
  }

  beforeEach(() => {
    useTurnStore.setState({ byId: new Map() });
    useMessageStore.setState({ bySession: new Map() });
    useConnectionStore.setState({
      sendRpc: vi.fn(async () => ({
        session_id: "s-snap",
        from_seq: 0,
        to_seq: 0,
        events: [],
      })),
    } as never);
  });

  it("cold-opens a history session with buffer/load of the last 40", () => {
    const sendRpc = vi.fn(async () => ({
      session_id: "s-cold",
      from_seq: 0,
      to_seq: 3,
      events: [],
    }));
    useConnectionStore.setState({ sendRpc } as never);
    useSessionStore.getState().applySnapshot(snap("s-cold", 3));
    expect(sendRpc).toHaveBeenCalledWith("buffer/load", {
      from_seq: 0,
      to_seq: 3,
      session_id: "s-cold",
    });
  });

  it("appends only the missing tail after compact, not a fresh last-40", () => {
    const sid = "s-compact-snap";
    const sendRpc = vi.fn();
    useConnectionStore.setState({ sendRpc } as never);
    useMessageStore.getState().onBufferLoaded(sid, {
      session_id: sid,
      from_seq: 0,
      to_seq: 3,
      events: [
        {
          seq: 0,
          kind: "item/user",
          state: "final",
          body: {
            type: "message",
            role: "user",
            content: [{ type: "input_text", text: "a" }],
          },
        },
        {
          seq: 1,
          kind: "item/assistant",
          state: "final",
          body: {
            type: "message",
            role: "assistant",
            id: "a0",
            status: "completed",
            content: [{ type: "output_text", text: "b", annotations: [] }],
          },
        },
        {
          seq: 2,
          kind: "item/user",
          state: "final",
          body: {
            type: "message",
            role: "user",
            content: [{ type: "input_text", text: "c" }],
          },
        },
      ],
    });
    useTurnStore.getState().onTurnStarted({
      session_id: sid,
      turn_id: "t-next",
      input: "nightly",
      step_max: 8,
    });

    useSessionStore.getState().applySnapshot({
      ...snap(sid, 4),
      turn: null,
      last_turn_token_stats: null,
    });

    // Only the gap is fetched — never the cold last-40 window (0..4 here).
    expect(sendRpc).toHaveBeenCalledWith("buffer/load", {
      from_seq: 3,
      to_seq: 4,
      session_id: sid,
    });
    expect(sendRpc).not.toHaveBeenCalledWith("buffer/load", {
      from_seq: 0,
      to_seq: 4,
      session_id: sid,
    });
    const turn = useTurnStore.getState().byId.get(sid)!;
    expect(turn.runState).toBe("running");
    expect(turn.currentTurnId).toBe("t-next");
  });

  it("does not pull a reverted tail back from a stale snapshot", () => {
    const sid = "s-revert-snap";
    const sendRpc = vi.fn();
    useConnectionStore.setState({ sendRpc } as never);
    useMessageStore.getState().onBufferLoaded(sid, {
      session_id: sid,
      from_seq: 0,
      to_seq: 3,
      events: [
        {
          seq: 0,
          kind: "item/user",
          state: "final",
          body: {
            type: "message",
            role: "user",
            content: [{ type: "input_text", text: "a" }],
          },
        },
        {
          seq: 1,
          kind: "item/assistant",
          state: "final",
          body: {
            type: "message",
            role: "assistant",
            id: "a0",
            status: "completed",
            content: [{ type: "output_text", text: "b", annotations: [] }],
          },
        },
        {
          seq: 2,
          kind: "item/user",
          state: "final",
          body: {
            type: "message",
            role: "user",
            content: [{ type: "input_text", text: "c" }],
          },
        },
      ],
    });
    // Revert to seq 2: the rows at 2.. are gone and growth is blocked.
    useMessageStore
      .getState()
      .onBufferReverted(sid, { session_id: sid, last_seq: 1, next_seq: 2 });

    // A stale in-flight snapshot still advertises the pre-revert next_seq.
    useSessionStore.getState().applySnapshot(snap(sid, 3));

    expect(sendRpc).not.toHaveBeenCalled();
  });

  it("keeps a compacted cut from buffer/item without a mid-turn snapshot", () => {
    const sid = "s-compact-item";
    const sendRpc = vi.fn();
    useConnectionStore.setState({ sendRpc } as never);
    useMessageStore.getState().onBufferLoaded(sid, {
      session_id: sid,
      from_seq: 0,
      to_seq: 3,
      events: [
        {
          seq: 0,
          kind: "item/user",
          state: "final",
          body: {
            type: "message",
            role: "user",
            content: [{ type: "input_text", text: "a" }],
          },
        },
        {
          seq: 1,
          kind: "item/assistant",
          state: "final",
          body: {
            type: "message",
            role: "assistant",
            id: "a0",
            status: "completed",
            content: [{ type: "output_text", text: "b", annotations: [] }],
          },
        },
        {
          seq: 2,
          kind: "item/user",
          state: "final",
          body: {
            type: "message",
            role: "user",
            content: [{ type: "input_text", text: "c" }],
          },
        },
      ],
    });

    useMessageStore.getState().onBufferItem(sid, {
      session_id: sid,
      seq: 3,
      kind: "compacted",
      state: "final",
      body: { summary: "first-cut", from: 0, to: 3 },
    });

    const slice = useMessageStore.getState().bySession.get(sid)!;
    expect(slice.messages.map((row) => row.seq)).toEqual([0, 1, 2, 3]);
    expect(isCompactCutRow(slice.messages[3]!)).toBe(true);
    expect(slice.toSeq).toBe(4);
    expect(sendRpc).not.toHaveBeenCalled();
  });

  it("truncates loaded transcript from a successful revert snapshot when buffer/reverted was missed", () => {
    const sid = "s-revert-fallback";
    useMessageStore.getState().onBufferLoaded(sid, {
      session_id: sid,
      from_seq: 0,
      to_seq: 3,
      events: [
        {
          seq: 0,
          kind: "item/user",
          state: "final",
          body: {
            type: "message",
            role: "user",
            content: [{ type: "input_text", text: "keep" }],
          },
        },
        {
          seq: 1,
          kind: "item/assistant",
          state: "final",
          body: {
            type: "message",
            role: "assistant",
            id: "a0",
            status: "completed",
            content: [{ type: "output_text", text: "drop", annotations: [] }],
          },
        },
        {
          seq: 2,
          kind: "item/user",
          state: "final",
          body: {
            type: "message",
            role: "user",
            content: [{ type: "input_text", text: "drop too" }],
          },
        },
      ],
    });

    // Post-revert snapshot: the surviving tail is seq 0 while the allocator
    // high-water (`next_seq`) stays at 5, so "window reaches past the tail" —
    // not "window reaches past next_seq" — is what decides the trim.
    useSessionStore.getState().onOperationResult({
      op: "revert_to_user_anchor",
      ok: true,
      error: null,
      snapshot: {
        ...snap(sid, 1),
        buffer: { last_seq: 0, next_seq: 5, revision: 2 },
      },
    });

    const slice = useMessageStore.getState().bySession.get(sid)!;
    expect(slice.messages.map((row) => row.seq)).toEqual([0]);
    expect(slice.toSeq).toBe(5);
    expect(slice.blockLogGrowth).toBe(true);
  });

  it("turn_finished still forces idle after a compact-style snapshot", () => {
    const sid = "s-finish";
    useTurnStore.getState().applySnapshotTurn(sid, {
      turn_id: "t1",
      phase: "calling_llm",
      step: 1,
      step_max: 5,
      started_at_ms: 1,
    });
    useSessionStore.getState().applySnapshot({ ...snap(sid, 2), turn: null });
    expect(useTurnStore.getState().byId.get(sid)!.runState).toBe("running");

    useTurnStore.getState().applySnapshotTurn(sid, null);
    expect(useTurnStore.getState().byId.get(sid)!.runState).toBe("idle");
    expect(useTurnStore.getState().byId.get(sid)!.currentTurnId).toBeNull();
  });
});

describe("sessionStore lifecycle — subagent child metadata (P7)", () => {
  beforeEach(() => {
    useSessionStore.setState({ byWorkspace: {}, byId: new Map(), deletedSessionIds: {} });
  });

  it("keeps the parent ids when a subagent `created` event upserts the child", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "child-1",
        event: "created",
        project: "/p",
        agent_id: "researcher",
        parent_session_id: "parent-1",
        parent_call_id: "call_a",
        updated_at: 123,
        turn: null,
      });

    const entry = sessions().find((s) => s.id === "child-1");
    expect(entry?.parent_session_id).toBe("parent-1");
    expect(entry?.parent_call_id).toBe("call_a");
    expect(entry?.agent_id).toBe("researcher");
  });

  it("leaves a root's parent ids empty so the sidebar keeps listing it", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "root-1",
        event: "created",
        project: "/p",
        agent_id: "default",
        updated_at: 1,
        turn: null,
      });

    const entry = sessions().find((s) => s.id === "root-1");
    expect(entry?.parent_session_id).toBeNull();
  });

  it("patches assistant_preview on preview_updated", () => {
    seedSessions([
      {
        id: "child-1",
        project: "/p",
        updated_at: 0,
        preview: "user prompt",
        running: false,
        turn: null,
        agent_id: "researcher",
        api_model_id: "m",
        parent_session_id: "parent-1",
      },
    ]);

    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "child-1",
        event: "preview_updated",
        preview: "user prompt",
        assistant_preview: "read the panel wiring",
        updated_at: 5,
        turn: null,
      });

    const entry = sessions().find((s) => s.id === "child-1");
    expect(entry?.assistant_preview).toBe("read the panel wiring");
    expect(entry?.updated_at).toBe(5);
  });

  it("keeps newly created sessions idle when created lifecycle omits status", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "bot-sess-1",
        event: "created",
        project: "/repo/a",
        agent_id: "bot-1",
        updated_at: 1000,
        turn: null,
      });
    const created = sessions().find((s) => s.id === "bot-sess-1");
    expect(created).toBeDefined();
    expect(created?.running).toBe(false);
  });

  it("updates roster row and open session slice on model_changed, including clearing to null", () => {
    seedSessions([
      {
        id: "s-model",
        project: "/p",
        updated_at: 10,
        preview: "hi",
        running: false,
        turn: null,
        agent_id: "default",
        model_id: "openai/gpt-5",
        api_model_id: "gpt-5",
        label: "GPT-5",
      },
    ]);
    useSessionStore.getState().applySnapshot({
      session_id: "s-model",
      project: "/p",
      agent_id: "default",
      model_id: "openai/gpt-5",
      api_model_id: "gpt-5",
      label: "GPT-5",
      thinking_tier: "medium",
      context_mode: "standard",
      context_window: 128000,
      max_output_tokens: 4096,
      turn: null,
      buffer: { last_seq: 0, next_seq: 0, revision: 0 },
    } as never);

    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s-model",
        event: "model_changed",
        turn: null,
        model_id: "anthropic/claude",
        api_model_id: "claude",
        label: "Claude",
      });

    expect(sessions().find((s) => s.id === "s-model")?.model_id).toBe(
      "anthropic/claude",
    );
    expect(useSessionStore.getState().byId.get("s-model")).toMatchObject({
      modelId: "anthropic/claude",
      apiModelId: "claude",
      label: "Claude",
    });

    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s-model",
        event: "model_changed",
        turn: null,
        model_id: null,
        api_model_id: "",
        label: "",
      });

    expect(sessions().find((s) => s.id === "s-model")?.model_id).toBeNull();
    expect(useSessionStore.getState().byId.get("s-model")).toMatchObject({
      modelId: null,
      apiModelId: "",
      label: "",
    });
  });
});
