import { create } from "zustand";

import { panelVisible } from "../dockview/workbench/queries";

/**
 * Frontend-only "finished while you were not looking" marks for the sidebar.
 * Nothing is persisted: a reload starts with every session read.
 */
interface UnreadStore {
  /** Root sessions that settled to idle while their transcript was hidden. */
  unread: Record<string, true>;
  /** Origin workspace per marked session; absent in single-workspace mode. */
  wsBySession: Record<string, string>;
  mark: (sessionId: string, wsId?: string) => void;
  /** The panel became active; the mark has been seen. */
  consume: (sessionId: string) => void;
  forgetWorkspace: (wsId: string) => void;
}

export const useUnreadStore = create<UnreadStore>((set) => ({
  unread: {},
  wsBySession: {},

  mark: (sessionId, wsId) => {
    set((state) => {
      const known = state.unread[sessionId] === true;
      const tagged = wsId ? state.wsBySession[sessionId] === wsId : true;
      if (known && tagged) return state;
      return {
        unread: { ...state.unread, [sessionId]: true },
        wsBySession: wsId
          ? { ...state.wsBySession, [sessionId]: wsId }
          : state.wsBySession,
      };
    });
  },

  consume: (sessionId) => {
    set((state) => {
      if (!state.unread[sessionId]) return state;
      const unread = { ...state.unread };
      delete unread[sessionId];
      const wsBySession = { ...state.wsBySession };
      delete wsBySession[sessionId];
      return { unread, wsBySession };
    });
  },

  forgetWorkspace: (wsId) => {
    set((state) => {
      const unread = { ...state.unread };
      const wsBySession = { ...state.wsBySession };
      let changed = false;
      for (const [sessionId, owner] of Object.entries(state.wsBySession)) {
        if (owner !== wsId) continue;
        delete wsBySession[sessionId];
        delete unread[sessionId];
        changed = true;
      }
      return changed ? { unread, wsBySession } : state;
    });
  },
}));

/** Workspace-tagged variant of `mark`; unchanged for untagged callers. */
export function markUnread(sessionId: string, wsId?: string): void {
  useUnreadStore.getState().mark(sessionId, wsId);
}

/** Badge count for one workspace row. */
export function unreadCountForWorkspace(wsId: string): number {
  if (!wsId) return 0;
  const { unread, wsBySession } = useUnreadStore.getState();
  let count = 0;
  for (const sessionId of Object.keys(unread)) {
    if (wsBySession[sessionId] === wsId) count += 1;
  }
  return count;
}

/**
 * A root session settled to idle. Only a transcript the user could not see
 * earns a mark; focusing that panel consumes it (see the dock panel bootstrap).
 */
export function noteSessionFinished(sessionId: string, wsId?: string): void {
  // A root is normally hosted by `agent-*`, but it can be classified before
  // the session list arrives and land in the read-only `subagent-*` host.
  if (
    panelVisible(`agent-${sessionId}`) ||
    panelVisible(`subagent-${sessionId}`)
  ) {
    return;
  }
  markUnread(sessionId, wsId);
}
