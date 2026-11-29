import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { IDockviewPanelProps } from "dockview-react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { userTextItem } from "../../api/adapter";
import type { HumanRow } from "../../api/types";
import { useConnectionStore } from "../../stores/connectionStore";
import { useMessageStore } from "../../stores/messageStore";
import { EMPTY_SESSION_BUCKET, getSessionBucket, useSessionStore } from "../../stores/sessionStore";
import { FALLBACK_WORKSPACE_BUCKET } from "../../stores/workspaceScope";
import { useTurnStore } from "../../stores/turnStore";
import { useUnreadStore } from "../../stores/unreadStore";
import { AgentPanel } from "./AgentPanel";

// Keep the writable surface cheap and observable. The variant is surfaced as a
// distinct testid so "the Composer is never mounted for a child" stays a real
// assertion now that the read-only branch mounts the derived subagent views.
vi.mock("../../components/AgentChatInput", () => ({
  AgentChatInput: ({ variant }: { variant?: string }) => (
    <div
      data-testid={variant === "subagent" ? "subagent-controls" : "chat-input"}
    />
  ),
}));
vi.mock("../../components/SessionStatusLine", () => ({
  SessionStatusLine: ({ variant }: { variant?: string }) => (
    <div
      data-testid={
        variant === "subagent" ? "subagent-status-line" : "session-status-line"
      }
    />
  ),
}));
vi.mock("../../components/PermissionModal", () => ({
  PermissionCard: () => <div data-testid="permission-card" />,
}));
vi.mock("../../components/sessionTeardown", () => ({
  releaseSessionTab: vi.fn(),
}));

vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: ({
    count,
    getItemKey,
  }: {
    count: number;
    getItemKey?: (index: number) => string | number;
  }) => ({
    getVirtualItems: () =>
      Array.from({ length: count }, (_, index) => ({
        key: getItemKey?.(index) ?? index,
        index,
        start: index * 200,
        size: 200,
        end: (index + 1) * 200,
      })),
    getTotalSize: () => count * 200,
    measureElement: () => {},
    containerRef: () => {},
    scrollToEnd: () => {},
    scrollToIndex: () => {},
    isAtEnd: () => true,
    options: {},
  }),
}));

class ResizeObserverStub {
  observe() {}
  unobserve() {}
  disconnect() {}
}
vi.stubGlobal("ResizeObserver", ResizeObserverStub);

const ID = "session-1";

const userRow = (seq: number, text: string): HumanRow => ({
  seq,
  kind: "item/user",
  state: "final",
  body: userTextItem(text),
});

function seedMessages(rows: HumanRow[]): void {
  useMessageStore.setState((s) => {
    const bySession = new Map(s.bySession);
    bySession.set(ID, {
      bySeq: new Map(rows.map((r) => [r.seq, r])),
      messages: rows,
      display: rows,
      pendingUser: null,
      pendingQueue: null,
      landedQueueSeq: null,
      fromSeq: 0,
      toSeq: rows.length,
      loadingHistory: false,
      hydrated: true,
      shapeError: null,
      subagentBindings: {},
      blockLogGrowth: false,
      turnEndNotice: null,
    });
    return { bySession };
  });
}

function seedSession(parentSessionId: string | null | undefined): void {
  if (parentSessionId === undefined) {
    useSessionStore.setState({ byWorkspace: {}, byId: new Map() });
    return;
  }
  useSessionStore.setState({
    byWorkspace: {
      [FALLBACK_WORKSPACE_BUCKET]: {
        ...EMPTY_SESSION_BUCKET,
        sessions: [
          {
            id: ID,
            project: "/p",
            updated_at: 0,
            preview: "preview",
            running: false,
            turn: null,
            agent_id: "default",
            api_model_id: "m",
            parent_session_id: parentSessionId,
            parent_call_id: parentSessionId ? "call_a" : null,
          },
        ],
      },
    },
  });
}

function panelProps(
  sessionId: string,
  extraParams?: Record<string, unknown>,
): IDockviewPanelProps {
  return {
    params: { sessionId, ...extraParams },
    api: {
      isActive: true,
      isVisible: true,
      onDidActiveChange: () => ({ dispose: () => {} }),
      onDidVisibilityChange: () => ({ dispose: () => {} }),
      setActive: vi.fn(),
      close: vi.fn(),
      setTitle: vi.fn(),
    },
  } as unknown as IDockviewPanelProps;
}

beforeEach(() => {
  useConnectionStore.setState({
    state: "connected",
    ensureSubscribe: vi.fn(async () => {}) as never,
  });
});

afterEach(() => {
  cleanup();
  useConnectionStore.setState({ state: "disconnected" });
  useMessageStore.getState().reset(ID);
  useTurnStore.getState().resetTurn(ID);
  useSessionStore.setState({ byWorkspace: {}, byId: new Map() });
  useUnreadStore.setState({ unread: {} });
  vi.restoreAllMocks();
});

describe("AgentPanel — unread marker", () => {
  it("clears a mark raised by the lifecycle feed when the panel is activated", () => {
    seedSession(null);
    useSessionStore.setState({
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...EMPTY_SESSION_BUCKET,
          sessions: getSessionBucket(useSessionStore.getState()).sessions.map((row) => ({
            ...row,
            running: true,
            status: "running" as const,
          })),
        },
      },
    });
    let activate: ((event: { isActive: boolean }) => void) | undefined;
    const props = {
      params: { sessionId: ID },
      api: {
        isActive: false,
        isVisible: true,
        onDidActiveChange: (cb: (event: { isActive: boolean }) => void) => {
          activate = cb;
          return { dispose: () => {} };
        },
        onDidVisibilityChange: () => ({ dispose: () => {} }),
        close: vi.fn(),
        setTitle: vi.fn(),
      },
    } as unknown as IDockviewPanelProps;

    render(<AgentPanel {...props} />);

    // The wire settles the turn while the transcript is hidden: the mark must
    // come from the lifecycle path, not from a test calling mark() directly.
    act(() => {
      useSessionStore.getState().onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: ID,
        event: "turn_finished",
        turn: null,
        status: "idle",
      });
    });
    expect(useUnreadStore.getState().unread[ID]).toBe(true);

    act(() => activate?.({ isActive: true }));
    expect(useUnreadStore.getState().unread[ID]).toBeUndefined();
  });

  it("consumes the mark only once the panel is focused", () => {
    seedSession(null);
    let activate: ((event: { isActive: boolean }) => void) | undefined;
    const props = {
      params: { sessionId: ID },
      api: {
        isActive: false,
        isVisible: true,
        onDidActiveChange: (
          cb: (event: { isActive: boolean }) => void,
        ) => {
          activate = cb;
          return { dispose: () => {} };
        },
        onDidVisibilityChange: () => ({ dispose: () => {} }),
        close: vi.fn(),
        setTitle: vi.fn(),
      },
    } as unknown as IDockviewPanelProps;

    useUnreadStore.getState().mark(ID);
    render(<AgentPanel {...props} />);
    expect(useUnreadStore.getState().unread[ID]).toBe(true);

    act(() => activate?.({ isActive: true }));
    expect(useUnreadStore.getState().unread[ID]).toBeUndefined();
  });
});

describe("AgentPanel — panel visibility", () => {
  it("subscribes to the panel's visibility so a hidden transcript stops animating", () => {
    seedSession(null);
    const onDidVisibilityChange = vi.fn(() => ({ dispose: () => {} }));
    const props = {
      params: { sessionId: ID },
      api: {
        isActive: true,
        isVisible: true,
        onDidActiveChange: () => ({ dispose: () => {} }),
        onDidVisibilityChange,
        setActive: vi.fn(),
        close: vi.fn(),
        setTitle: vi.fn(),
      },
    } as unknown as IDockviewPanelProps;

    render(<AgentPanel {...props} />);

    expect(onDidVisibilityChange).toHaveBeenCalledTimes(1);
  });
});

describe("AgentPanel — pointer activation", () => {
  it("activates the panel on a content pointerdown", () => {
    seedSession(null);
    const props = panelProps(ID);
    render(<AgentPanel {...props} />);

    fireEvent.pointerDown(screen.getByTestId("chat-input"));

    expect(props.api.setActive).toHaveBeenCalledTimes(1);
  });
});

describe("AgentPanel — fail-closed identity classification", () => {
  it("renders the writable AgentChatShell only for a confirmed root", () => {
    seedSession(null);
    seedMessages([userRow(0, "hello")]);

    render(<AgentPanel {...panelProps(ID)} />);

    expect(screen.getByTestId("chat-input")).toBeTruthy();
    expect(screen.getByTestId("session-status-line")).toBeTruthy();
  });

  it("renders read-only (the derived subagent controls, never the Composer) for a known child", () => {
    seedSession("root");
    seedMessages([userRow(0, "hello")]);

    render(<AgentPanel {...panelProps(ID)} />);

    expect(screen.getByTestId("message-list")).toBeTruthy();
    // The child gets the subagent variants (session-row knobs only)…
    expect(screen.getByTestId("subagent-controls")).toBeTruthy();
    expect(screen.getByTestId("subagent-status-line")).toBeTruthy();
    // …and never the writable surface.
    expect(screen.queryByTestId("chat-input")).toBeNull();
    expect(screen.queryByTestId("session-status-line")).toBeNull();
    expect(document.querySelector("textarea")).toBeNull();
  });

  it("fails closed to read-only while the session identity is unknown", () => {
    // Not in the session list yet (list still loading / never seen).
    seedSession(undefined);
    seedMessages([userRow(0, "hello"), userRow(1, "again")]);

    render(<AgentPanel {...panelProps(ID)} />);

    // Transcript is shown read-only (derived subagent controls); never the Composer.
    expect(screen.getByTestId("message-list")).toBeTruthy();
    expect(screen.getByTestId("subagent-controls")).toBeTruthy();
    expect(screen.queryByTestId("chat-input")).toBeNull();
  });

  it("read-only content really disables the user bubble edit affordance", () => {
    seedSession(undefined);
    seedMessages([userRow(0, "hello")]);
    const replay = vi.spyOn(useTurnStore.getState(), "replayFromAnchor");

    render(<AgentPanel {...panelProps(ID)} />);

    const bubble = document.querySelector("[data-user-message-bubble]");
    expect(bubble).toBeTruthy();
    expect(bubble?.className ?? "").not.toContain("cursor-text");
    fireEvent.click(bubble as Element);
    expect(screen.queryByTestId("mini-chat-input")).toBeNull();
    expect(replay).not.toHaveBeenCalled();
  });

  it("switches to the writable shell once the list confirms the session is a root", () => {
    seedSession(undefined);
    seedMessages([userRow(0, "hello")]);

    const view = render(<AgentPanel {...panelProps(ID)} />);
    expect(screen.queryByTestId("chat-input")).toBeNull();

    // The list arrives and classifies the id as a root.
    seedSession(null);
    view.rerender(<AgentPanel {...panelProps(ID)} />);

    expect(screen.getByTestId("chat-input")).toBeTruthy();
  });

  it("renders the writable shell immediately for a freshly-created root (trusted provenance, absent from the list)", () => {
    // `newSession()` → `openSessionPanel(newId)`: the new root is not in
    // `session/list` yet, so absent=unknown would otherwise blank it. The trusted
    // entry tags params with `sessionKind: "root"`.
    seedSession(undefined);
    seedMessages([]);

    render(<AgentPanel {...panelProps(ID, { sessionKind: "root" })} />);

    expect(screen.getByTestId("chat-input")).toBeTruthy();
    expect(screen.getByTestId("session-status-line")).toBeTruthy();
  });

  it("stays read-only for an unknown id without provenance", () => {
    seedSession(undefined);
    seedMessages([userRow(0, "hello")]);

    render(<AgentPanel {...panelProps(ID)} />);

    expect(screen.getByTestId("message-list")).toBeTruthy();
    expect(screen.queryByTestId("chat-input")).toBeNull();
  });

  it("stays read-only for a known child even if a legacy panel carries no provenance", () => {
    seedSession("root");
    seedMessages([userRow(0, "hello")]);

    render(<AgentPanel {...panelProps(ID)} />);

    expect(screen.queryByTestId("chat-input")).toBeNull();
  });

  it("keeps a known child read-only even with stale or forged root provenance", () => {
    // Durable parent metadata is authoritative once present. A damaged/restored
    // layout param must never upgrade a child session to the writable surface.
    seedSession("root");
    seedMessages([userRow(0, "hello")]);

    render(<AgentPanel {...panelProps(ID, { sessionKind: "root" })} />);

    expect(screen.queryByTestId("chat-input")).toBeNull();
    expect(screen.getByTestId("message-list")).toBeTruthy();
  });

  it("dismantles AgentChatInput when the session is in trash and restores it when reverted", () => {
    useSessionStore.setState({
      byWorkspace: {
        __default__: {
          sessions: [
            {
              id: "s-trash",
              project: "/repo",
              updated_at: 1,
              preview: "Trashed chat",
              running: false,
              turn: null,
              agent_id: "default",
              api_model_id: "m",
              trashed_at: 9999,
            },
          ],
          folders: [],
          loading: false,
          error: null,
        },
      },
    });
    const { container } = render(
      <AgentPanel
        params={{ sessionId: "s-trash" }}
        api={{ isActive: true, isVisible: true, onDidActiveChange: () => ({ dispose: () => {} }), onDidVisibilityChange: () => ({ dispose: () => {} }), setActive: () => {} } as never}
        containerApi={{} as never}
      />,
    );
    expect(container.querySelector("[data-session-readonly='true']")).toBeTruthy();
    expect(screen.queryByTestId("composer-dock-content")).toBeNull();

    // Restore session -> composer mounts back in place
    act(() => {
      useSessionStore.setState({
        byWorkspace: {
          __default__: {
            sessions: [
              {
                id: "s-trash",
                project: "/repo",
                updated_at: 1,
                preview: "Trashed chat",
                running: false,
                turn: null,
                agent_id: "default",
                api_model_id: "m",
                trashed_at: null,
              },
            ],
            folders: [],
            loading: false,
            error: null,
          },
        },
      });
    });
    expect(container.querySelector("[data-session-readonly='true']")).toBeNull();
    expect(screen.getByTestId("composer-dock-content")).toBeTruthy();
  });
});
