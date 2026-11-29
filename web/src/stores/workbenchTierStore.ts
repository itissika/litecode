import { create } from "zustand";

export type WorkbenchTier = 0 | 1 | 2;

interface TierInput {
  activeId: string | null;
  lruOrder: string[];
  maxKeepAlive: number;
  popoutCounts: Record<string, number>;
  ptyCounts: Record<string, number>;
}

interface WorkbenchTierStore extends TierInput {
  /** Workspaces that must stay mounted (tier 0 or 1). */
  liveIds: string[];
  tiers: Record<string, WorkbenchTier>;
  touch: (wsId: string) => void;
  setPopoutCount: (wsId: string, count: number) => void;
  setLivePtyCount: (wsId: string, count: number) => void;
  forget: (wsId: string) => void;
  getTier: (wsId: string) => WorkbenchTier;
}

function tierOf(wsId: string, s: TierInput): WorkbenchTier {
  if (wsId === s.activeId) return 0;
  // HARD BAN: a popout window or live PTY is never evicted.
  if ((s.popoutCounts[wsId] ?? 0) > 0) return 1;
  if ((s.ptyCounts[wsId] ?? 0) > 0) return 1;
  const index = s.lruOrder.indexOf(wsId);
  return index >= 0 && index < s.maxKeepAlive ? 1 : 2;
}

function project(
  s: TierInput,
  prevLiveIds: readonly string[],
): {
  tiers: Record<string, WorkbenchTier>;
  liveIds: string[];
} {
  const ids = new Set<string>([
    ...s.lruOrder,
    ...Object.keys(s.popoutCounts),
    ...Object.keys(s.ptyCounts),
  ]);
  if (s.activeId) ids.add(s.activeId);
  const tiers: Record<string, WorkbenchTier> = {};
  const nextLiveSet = new Set<string>();
  for (const wsId of ids) {
    const tier = tierOf(wsId, s);
    tiers[wsId] = tier;
    if (tier !== 2) nextLiveSet.add(wsId);
  }
  // Keep already-mounted workspaces in their existing DOM order and append new
  // ones so React never calls insertBefore (which resets scrollTop to 0).
  const liveIds = prevLiveIds.filter((wsId) => nextLiveSet.has(wsId));
  const kept = new Set(liveIds);
  for (const wsId of nextLiveSet) {
    if (!kept.has(wsId)) liveIds.push(wsId);
  }
  return { tiers, liveIds };
}

function without(record: Record<string, number>, key: string) {
  const next = { ...record };
  delete next[key];
  return next;
}

export const useWorkbenchTierStore = create<WorkbenchTierStore>((set, get) => {
  const commit = (patch: Partial<TierInput>) => {
    set((state) => {
      const next: TierInput = {
        activeId: patch.activeId !== undefined ? patch.activeId : state.activeId,
        lruOrder: patch.lruOrder ?? state.lruOrder,
        maxKeepAlive: patch.maxKeepAlive ?? state.maxKeepAlive,
        popoutCounts: patch.popoutCounts ?? state.popoutCounts,
        ptyCounts: patch.ptyCounts ?? state.ptyCounts,
      };
      return { ...next, ...project(next, state.liveIds) };
    });
  };

  return {
    activeId: null,
    lruOrder: [],
    maxKeepAlive: 3,
    popoutCounts: {},
    ptyCounts: {},
    liveIds: [],
    tiers: {},

    touch: (wsId) => {
      if (!wsId) return;
      const { lruOrder } = get();
      commit({
        activeId: wsId,
        lruOrder: [wsId, ...lruOrder.filter((id) => id !== wsId)],
      });
    },

    setPopoutCount: (wsId, count) => {
      if (!wsId) return;
      const { popoutCounts } = get();
      commit({
        popoutCounts:
          count > 0
            ? { ...popoutCounts, [wsId]: count }
            : without(popoutCounts, wsId),
      });
    },

    setLivePtyCount: (wsId, count) => {
      if (!wsId) return;
      const { ptyCounts } = get();
      commit({
        ptyCounts:
          count > 0 ? { ...ptyCounts, [wsId]: count } : without(ptyCounts, wsId),
      });
    },

    forget: (wsId) => {
      if (!wsId) return;
      const state = get();
      commit({
        activeId: state.activeId === wsId ? null : state.activeId,
        lruOrder: state.lruOrder.filter((id) => id !== wsId),
        popoutCounts: without(state.popoutCounts, wsId),
        ptyCounts: without(state.ptyCounts, wsId),
      });
    },

    getTier: (wsId) => (wsId ? tierOf(wsId, get()) : 2),
  };
});

/** Workspaces whose Dockview instance must stay mounted. */
export function liveWorkspaceIds(): string[] {
  return useWorkbenchTierStore.getState().liveIds;
}
