import { create } from "zustand";

import type {
  SessionInfo,
  SessionLifecycle,
  SessionStatus,
} from "../api/types";
import type { WorkspaceRosterEntry } from "../api/workspaces";
import { isWaitingForUserPhase } from "../api/types";
import { unreadCountForWorkspace } from "./unreadStore";

export type SessionListRow = SessionInfo;

/** Lightweight per-workspace activity badges (session rows live solely in sessionStore). */
export interface WorkspaceBadge {
  running: string[];
  asking: string[];
  updatedAt: number;
}

export interface WorkspaceBadgeSummary {
  runningCount: number;
  askingCount: number;
  unreadCount: number;
}

interface WorkspaceBadgesStore {
  byWorkspace: Record<string, WorkspaceBadge>;
  applyDaemonRoster: (rosters: WorkspaceRosterEntry[]) => void;
  applySessionList: (wsId: string, rows: SessionListRow[]) => void;
  applyLifecycle: (wsId: string, event: SessionLifecycle) => void;
  getSummary: (wsId: string) => WorkspaceBadgeSummary;
  forget: (wsId: string) => void;
}

const EMPTY: WorkspaceBadge = {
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

    applyDaemonRoster: (rosters) => {
      const now = Date.now();
      const next: Record<string, WorkspaceBadge> = {};
      for (const entry of rosters) {
        if (!entry.workspace_id) continue;
        const list = entry.sessions ?? [];
        next[entry.workspace_id] = {
          running: list.filter(rowRuns).map((row) => row.id),
          asking: list.filter(rowAsks).map((row) => row.id),
          updatedAt: now,
        };
      }
      set({ byWorkspace: next });
    },

    applySessionList: (wsId, rows) => {
      if (!wsId) return;
      const list = rows ?? [];
      set((state) => ({
        byWorkspace: {
          ...state.byWorkspace,
          [wsId]: {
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
      const kind: string = event.event;
      set((state) => {
        const badge = state.byWorkspace[wsId] ?? EMPTY;
        const running = new Set(badge.running);
        const asking = new Set(badge.asking);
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
            break;
          default:
            touched = false;
            break;
        }

        if (!touched) return state;

        return {
          byWorkspace: {
            ...state.byWorkspace,
            [wsId]: {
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
