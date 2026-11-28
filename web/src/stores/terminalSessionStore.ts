import { create } from "zustand";

import { useWorkbenchTierStore } from "./workbenchTierStore";

/** PTY authority is per (workspace, tab): one map, never per-store copies. */
function keyOf(wsId: string, tabKey: string): string {
  return `${wsId}::${tabKey}`;
}

function countIn(ptyByKey: Record<string, string>, wsId: string): number {
  const prefix = `${wsId}::`;
  let count = 0;
  for (const key of Object.keys(ptyByKey)) {
    if (key.startsWith(prefix)) count += 1;
  }
  return count;
}

/** Mirror the live count into the tier controller so eviction can see it. */
function syncTier(ptyByKey: Record<string, string>, wsIds: string[]): void {
  const tiers = useWorkbenchTierStore.getState();
  for (const wsId of wsIds) {
    tiers.setLivePtyCount(wsId, countIn(ptyByKey, wsId));
  }
}

interface TerminalSessionStore {
  ptyByKey: Record<string, string>;
  getPtyId: (wsId: string, tabKey: string) => string | undefined;
  setPtyId: (wsId: string, tabKey: string, ptyId: string) => void;
  clearPty: (wsId: string, tabKey: string) => void;
  clearWorkspace: (wsId: string) => void;
  countForWorkspace: (wsId: string) => number;
  /** Live pty ids owned by one workspace (unmount cleanup). */
  listPtyIdsForWorkspace: (wsId: string) => string[];
}

export const useTerminalSessionStore = create<TerminalSessionStore>(
  (set, get) => ({
    ptyByKey: {},

    getPtyId: (wsId, tabKey) => get().ptyByKey[keyOf(wsId, tabKey)],

    setPtyId: (wsId, tabKey, ptyId) => {
      if (!wsId || !tabKey || !ptyId) return;
      const ptyByKey = { ...get().ptyByKey, [keyOf(wsId, tabKey)]: ptyId };
      set({ ptyByKey });
      syncTier(ptyByKey, [wsId]);
    },

    clearPty: (wsId, tabKey) => {
      const key = keyOf(wsId, tabKey);
      const current = get().ptyByKey;
      if (!(key in current)) return;
      const ptyByKey = { ...current };
      delete ptyByKey[key];
      set({ ptyByKey });
      syncTier(ptyByKey, [wsId]);
    },

    clearWorkspace: (wsId) => {
      const current = get().ptyByKey;
      const prefix = `${wsId}::`;
      const ptyByKey: Record<string, string> = {};
      let dropped = false;
      for (const [key, value] of Object.entries(current)) {
        if (key.startsWith(prefix)) {
          dropped = true;
          continue;
        }
        ptyByKey[key] = value;
      }
      if (!dropped) return;
      set({ ptyByKey });
      syncTier(ptyByKey, [wsId]);
    },

    countForWorkspace: (wsId) => countIn(get().ptyByKey, wsId),

    listPtyIdsForWorkspace: (wsId) => {
      const prefix = `${wsId}::`;
      return Object.keys(get().ptyByKey)
        .filter((key) => key.startsWith(prefix))
        .map((key) => get().ptyByKey[key]);
    },
  }),
);
