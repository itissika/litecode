import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { SessionInfo } from "../api/types";
import { bindDockview } from "../dockview/workbench/host";
import {
  EMPTY_SESSION_BUCKET,
  getSessionBucket,
  useSessionStore,
} from "./sessionStore";
import { FALLBACK_WORKSPACE_BUCKET } from "./workspaceScope";
import { noteSessionFinished, useUnreadStore } from "./unreadStore";

function session(patch: Partial<SessionInfo> = {}): SessionInfo {
  return {
    id: "s1",
    project: "/p",
    updated_at: 1,
    preview: "one",
    running: false,
    turn: null,
    agent_id: "default",
    api_model_id: "m",
    ...patch,
  };
}

function seedSessions(sessions: SessionInfo[]) {
  useSessionStore.setState({
    byWorkspace: {
      [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_SESSION_BUCKET, sessions },
    },
    deletedSessionIds: {},
  });
}

beforeEach(() => {
  useUnreadStore.setState({ unread: {} });
  useSessionStore.setState({ byWorkspace: {}, deletedSessionIds: {} });
});

afterEach(() => {
  bindDockview(null);
});

describe("unreadStore", () => {
  it("marks and consumes idempotently", () => {
    useUnreadStore.getState().mark("s1");
    useUnreadStore.getState().mark("s1");
    expect(useUnreadStore.getState().unread).toEqual({ s1: true });

    useUnreadStore.getState().consume("s1");
    useUnreadStore.getState().consume("s1");
    expect(useUnreadStore.getState().unread).toEqual({});
  });

  it("only marks a finish while the transcript is not visible", () => {
    noteSessionFinished("s1");
    expect(useUnreadStore.getState().unread).toEqual({ s1: true });

    useUnreadStore.setState({ unread: {} });
    bindDockview({
      getPanel: () => ({ api: { isVisible: false } }),
    } as never);
    noteSessionFinished("s1");
    expect(useUnreadStore.getState().unread).toEqual({ s1: true });

    useUnreadStore.setState({ unread: {} });
    bindDockview({
      getPanel: () => ({ api: { isVisible: true } }),
    } as never);
    noteSessionFinished("s1");
    expect(useUnreadStore.getState().unread).toEqual({});

    useUnreadStore.setState({ unread: {} });
    bindDockview({
      getPanel: (id: string) =>
        id === "subagent-s1" ? { api: { isVisible: true } } : undefined,
    } as never);
    noteSessionFinished("s1");
    expect(useUnreadStore.getState().unread).toEqual({});
  });
});

describe("unreadStore — lifecycle", () => {
  it("marks a root that settles from running to idle", () => {
    seedSessions([session({ running: true, status: "running" })]);

    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "turn_finished",
        turn: null,
        status: "idle",
      });

    expect(useUnreadStore.getState().unread).toEqual({ s1: true });
  });

  it("waits for a subagent run to settle before marking", () => {
    seedSessions([session({ running: true, status: "running_with_subagent" })]);

    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "turn_finished",
        turn: null,
        status: "running_with_subagent",
      });
    expect(useUnreadStore.getState().unread).toEqual({});

    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "status_changed",
        turn: null,
        status: "idle",
      });
    expect(useUnreadStore.getState().unread).toEqual({ s1: true });
  });

  it("never marks a subagent child", () => {
    seedSessions([
      session({
        running: true,
        parent_session_id: "root",
        parent_call_id: "call_a",
      }),
    ]);

    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "turn_finished",
        turn: null,
        status: "idle",
      });

    expect(useUnreadStore.getState().unread).toEqual({});
  });

  it("does not re-mark after a replayed idle update", () => {
    seedSessions([session({ running: true, status: "running" })]);
    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "turn_finished",
        turn: null,
        status: "idle",
      });
    useUnreadStore.getState().consume("s1");

    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "status_changed",
        turn: null,
        status: "idle",
      });

    expect(useUnreadStore.getState().unread).toEqual({});
  });

  it("drops the mark when the session is deleted", () => {
    seedSessions([session({ running: false, status: "idle" })]);
    useUnreadStore.getState().mark("s1");

    useSessionStore
      .getState()
      .onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "deleted",
        turn: null,
      });

    expect(getSessionBucket(useSessionStore.getState()).sessions).toHaveLength(
      0,
    );
    expect(useUnreadStore.getState().unread).toEqual({});
  });
});
