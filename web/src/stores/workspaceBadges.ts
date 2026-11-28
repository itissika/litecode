import { create } from "zustand";

import type {
  SessionInfo,
  SessionLifecycle,
  SessionStatus,
} from "../api/types";
import { isWaitingForUserPhase } from "../api/types";
import { unreadCountForWorkspace } from "./unreadStore";

/** The roster row the session list already speaks; badges never re-type it. */
export type SessionListRow = SessionInfo;

export interface WorkspaceBadge {
  /** Last roster pushed for this workspace (`session/list`). */
  sessions: SessionListRow[];
  /** Session ids with a live turn. */
  running: string[];
  /** Session ids blocked on the user (permission / user gate). */
  asking: string[];
  updatedAt: number;
}

export interface WorkspaceBadgeSummary {
  runningCount: number;
  askingCount: number;
  unreadCount: number;
  sessions: SessionListRow[];
}

interface WorkspaceBadgesStore {
  byWorkspace: Record<string, WorkspaceBadge>;
  applySessionList: (wsId: string, rows: SessionListRow[]) => void;
  applyLifecycle: (wsId: string, event: SessionLifecycle) => void;
  getSummary: (wsId: string) => WorkspaceBadgeSummary;
  forget: (wsId: string) => void;
}

const EMPTY: WorkspaceBadge = {
  sessions: [],
  running: [],
  asking: [],
  updatedAt: 0,
};

function statusRuns(status: SessionStatus | undefined): boolean {
  return (
    status === "running" ||
    status === "running_with_subagent" ||
    status === "stopping"
  );
}

function rowRuns(row: SessionInfo): boolean {
  return row.running === true || statusRuns(row.status);
}

function rowAsks(row: SessionInfo): boolean {
  const turn = row.turn;
  if (!turn) return false;
  return turn.awaiting_permission === true || isWaitingForUserPhase(turn.phase);
}

export const useWorkspaceBadgesStore = create<WorkspaceBadgesStore>(
  (set, get) => ({
    byWorkspace: {},

    applySessionList: (wsId, rows) => {
      if (!wsId) return;
      const list = rows ?? [];
      set((state) => ({
        byWorkspace: {
          ...state.byWorkspace,
          [wsId]: {
            sessions: list,
            running: list.filter(rowRuns).map((row) => row.id),
            asking: list.filter(rowAsks).map((row) => row.id),
            updatedAt: Date.now(),
          },
        },
      }));
    },

    applyLifecycle: (wsId, event) => {
      if (!wsId || !event?.session_id) return;
      const sid = event.session_id;
      // `waiting_for_user` is pushed as a lifecycle kind by the daemon even
      // though the pinned union lists it only as a turn phase.
      const kind: string = event.event;
      set((state) => {
        const badge = state.byWorkspace[wsId] ?? EMPTY;
        const running = new Set(badge.running);
        const asking = new Set(badge.asking);
        let sessions = badge.sessions;
        let touched = true;

        switch (kind) {
          case "turn_started":
            running.add(sid);
            asking.delete(sid);
            break;
          case "turn_finished":
            running.delete(sid);
            asking.delete(sid);
            break;
          case "status_changed":
            if (statusRuns(event.status)) running.add(sid);
            else running.delete(sid);
            if (!statusRuns(event.status)) asking.delete(sid);
            break;
          case "waiting_for_user":
            asking.add(sid);
            running.add(sid);
            break;
          case "created":
            if (statusRuns(event.status)) running.add(sid);
            break;
          case "deleted":
            running.delete(sid);
            asking.delete(sid);
            sessions = badge.sessions.filter((row) => row.id !== sid);
            break;
          default:
            touched = false;
            break;
        }

        if (!touched) return state;

        const index = sessions.findIndex((row) => row.id === sid);
        if (index >= 0) {
          const next = sessions.slice();
          const row = next[index];
          next[index] = {
            ...row,
            running: running.has(sid),
            status: event.status ?? row.status,
            turn: event.turn === undefined ? row.turn : event.turn,
            preview: event.preview ?? row.preview,
            updated_at: event.updated_at ?? row.updated_at,
          };
          sessions = next;
        }

        return {
          byWorkspace: {
            ...state.byWorkspace,
            [wsId]: {
              sessions,
              running: [...running],
              asking: [...asking],
              updatedAt: Date.now(),
            },
          },
        };
      });
    },

    getSummary: (wsId) => {
      const badge = get().byWorkspace[wsId] ?? EMPTY;
      return {
        runningCount: badge.running.length,
        askingCount: badge.asking.length,
        unreadCount: unreadCountForWorkspace(wsId),
        sessions: badge.sessions,
      };
    },

    forget: (wsId) => {
      if (!wsId) return;
      set((state) => {
        if (!state.byWorkspace[wsId]) return state;
        const byWorkspace = { ...state.byWorkspace };
        delete byWorkspace[wsId];
        return { byWorkspace };
      });
    },
  }),
);
