import { create } from "zustand";

import type { EngineStatus } from "../api/settings";
import {
  getEnginesDetail,
  type EnginesDetail,
  type LspInstanceStatusView,
} from "../api/workspace";
import { useToastStore } from "./toastStore";

const WARMUP_BASE_MS = 500;
const WARMUP_MAX_DELAY_MS = 8000;
const WARMUP_MAX_ATTEMPTS = 8;
let warmupAttempts = 0;
let catalogPollTimer: ReturnType<typeof setTimeout> | null = null;
/** Workspace whose poll armed the current timer (null = unscoped harness). */
let pollWorkspaceId: string | null = null;
let catalogFetchErrorToasted = false;

/** Exponential backoff delay (ms) for the `attempt`-th catalog poll (1-based). */
export function catalogPollDelayMs(attempt: number): number {
  const n = Math.max(0, attempt - 1);
  return Math.min(WARMUP_BASE_MS * 2 ** n, WARMUP_MAX_DELAY_MS);
}

function clearCatalogPollTimer(): void {
  if (catalogPollTimer !== null) {
    clearTimeout(catalogPollTimer);
    catalogPollTimer = null;
  }
}

/** Test hook: module poll state is not in the zustand store. */
export function resetCatalogPollState(): void {
  warmupAttempts = 0;
  catalogFetchErrorToasted = false;
  detailPolling = false;
  pollWorkspaceId = null;
  clearCatalogPollTimer();
}

function markCatalogSettled(): void {
  warmupAttempts = 0;
  catalogFetchErrorToasted = false;
  clearCatalogPollTimer();
}

/** When the Engines page polls /engines/detail, the cheap poll must not also run. */
let detailPolling = false;

export function setEngineDetailPolling(on: boolean): void {
  detailPolling = on;
  if (on) {
    clearCatalogPollTimer();
    return;
  }
  const warming = Object.values(useEngineStore.getState().engineStatuses).some(
    (engine) => engine?.state === "warming",
  );
  if (warming) scheduleCatalogPoll();
}

function scheduleCatalogPoll(error?: unknown): void {
  if (detailPolling) return;
  if (catalogPollTimer !== null) {
    return;
  }
  warmupAttempts += 1;
  if (warmupAttempts > WARMUP_MAX_ATTEMPTS) {
    warmupAttempts = WARMUP_MAX_ATTEMPTS;
    if (error instanceof Error && !catalogFetchErrorToasted) {
      catalogFetchErrorToasted = true;
      useToastStore.getState().showToast(error.message, "error");
    }
  }
  const delay = catalogPollDelayMs(warmupAttempts);
  catalogPollTimer = setTimeout(() => {
    catalogPollTimer = null;
    // The poll must land in the bucket that armed it, not the active one.
    void useEngineStore.getState().ensureLoaded(pollWorkspaceId ?? undefined);
  }, delay);
}

function enginesFromDetail(
  detail: EnginesDetail,
): Record<string, EngineStatus> {
  return {
    lsp: {
      desired: detail.lsp.desired,
      state: detail.lsp.state,
      error: detail.lsp.error,
    },
    code_search: {
      desired: detail.retrieval.desired,
      state: detail.retrieval.state,
      error: detail.retrieval.error,
    },
  };
}

/** One workspace's engine view. The shared model lives on `getDaemonEngines()`. */
export interface EngineBucket {
  engineStatuses: Record<string, EngineStatus>;
  lspServers: LspInstanceStatusView[];
}

const EMPTY_BUCKET: EngineBucket = { engineStatuses: {}, lspServers: [] };

interface EngineStore extends EngineBucket {
  /** Per-workspace engine state: A's warming LSP never shows under B. */
  byWorkspace: Record<string, EngineBucket>;
  /** Active workspace moved: expose its bucket through the top-level fields. */
  syncActiveWorkspace: (wsId: string | null) => void;
  ensureLoaded: (wsId?: string) => Promise<void>;
  applyFromDetail: (detail: EnginesDetail, wsId?: string) => void;
}

/** Workspace whose engine state the top-level fields hold. */
let activeWorkspaceId: string | null = null;

function bucketKey(wsId?: string | null): string | null {
  return wsId && wsId.length > 0 ? wsId : null;
}

function scopeKey(wsId?: string | null): string | null {
  return bucketKey(wsId) ?? activeWorkspaceId;
}

export const useEngineStore = create<EngineStore>((set, get) => {
  function writeScope(key: string | null, next: EngineBucket): void {
    if (!key) {
      set(next);
      return;
    }
    const mirror = key === activeWorkspaceId;
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [key]: next },
      ...(mirror ? next : {}),
    }));
  }

  /** Warming rows keep the cheap poll alive for the workspace that owns them. */
  function trackWarmup(bucket: EngineBucket): void {
    const warming = Object.values(bucket.engineStatuses).some(
      (engine) => engine?.state === "warming",
    );
    if (warming) scheduleCatalogPoll();
    else markCatalogSettled();
  }

  return {
    engineStatuses: {},
    lspServers: [],
    byWorkspace: {},

    syncActiveWorkspace: (wsId) => {
      activeWorkspaceId = bucketKey(wsId);
      const bucket = activeWorkspaceId
        ? (get().byWorkspace[activeWorkspaceId] ?? EMPTY_BUCKET)
        : EMPTY_BUCKET;
      set({
        engineStatuses: bucket.engineStatuses,
        lspServers: bucket.lspServers,
      });
    },

    ensureLoaded: async (wsId) => {
      const key = scopeKey(wsId);
      if (key) pollWorkspaceId = key;
      try {
        // `/api/workspace/engines` is gone: detail is the one workspace view.
        const detail = await getEnginesDetail(key ?? undefined);
        get().applyFromDetail(detail, key ?? undefined);
      } catch (err) {
        scheduleCatalogPoll(err);
      }
    },

    applyFromDetail: (detail, wsId) => {
      const key = scopeKey(wsId);
      const bucket: EngineBucket = {
        engineStatuses: enginesFromDetail(detail),
        lspServers: detail.lsp.servers ?? [],
      };
      writeScope(key, bucket);
      trackWarmup(bucket);
    },
  };
});
