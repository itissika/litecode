import { create } from "zustand";

import type { WorkspaceChangeKind } from "../api/workspace";
import { bucketId, readBucket } from "./workspaceScope";

export interface WorkspaceChangeTick {
  seq: number;
  paths: string[];
  kind: WorkspaceChangeKind;
}

export interface WorkspaceChangeBucket {
  last: WorkspaceChangeTick | null;
  headSeq: number;
}

export const EMPTY_WORKSPACE_CHANGE_BUCKET: WorkspaceChangeBucket = Object.freeze({
  last: null,
  headSeq: 0,
});

interface WorkspaceChangeStore {
  byWorkspace: Record<string, WorkspaceChangeBucket>;
  record: (paths: string[], kind: WorkspaceChangeKind, wsId?: string) => void;
  recordHead: (wsId?: string) => void;
  clearWorkspace: (wsId: string) => void;
}

let nextSeq = 0;

export function getWorkspaceChangeBucket(
  state: Pick<WorkspaceChangeStore, "byWorkspace">,
  wsId?: string | null,
): WorkspaceChangeBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_WORKSPACE_CHANGE_BUCKET);
}

export const useWorkspaceChangeStore = create<WorkspaceChangeStore>((set) => ({
  byWorkspace: {},

  record: (paths, kind, wsId) => {
    const key = bucketId(wsId);
    set((s) => {
      const prev = s.byWorkspace[key] ?? EMPTY_WORKSPACE_CHANGE_BUCKET;
      return {
        byWorkspace: {
          ...s.byWorkspace,
          [key]: {
            ...prev,
            last: { seq: ++nextSeq, paths: [...paths], kind },
          },
        },
      };
    });
  },

  recordHead: (wsId) => {
    const key = bucketId(wsId);
    set((s) => {
      const prev = s.byWorkspace[key] ?? EMPTY_WORKSPACE_CHANGE_BUCKET;
      return {
        byWorkspace: {
          ...s.byWorkspace,
          [key]: { ...prev, headSeq: prev.headSeq + 1 },
        },
      };
    });
  },

  clearWorkspace: (wsId) => {
    if (!wsId) return;
    set((s) => {
      if (!(wsId in s.byWorkspace)) return s;
      const byWorkspace = { ...s.byWorkspace };
      delete byWorkspace[wsId];
      return { byWorkspace };
    });
  },
}));
