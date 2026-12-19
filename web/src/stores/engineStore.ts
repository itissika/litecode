import { create } from "zustand";

import type { EngineStatus, EngineWarmupState } from "../api/settings";
import { getEnginesDetail, type EnginesDetail } from "../api/workspace";
import { useToastStore } from "./toastStore";
import { bucketId, readBucket, wireWorkspaceId } from "./workspaceScope";

const WARMUP_BASE_MS = 500;
const WARMUP_MAX_DELAY_MS = 8000;
const WARMUP_MAX_ATTEMPTS = 8;
let warmupAttempts = 0;
let catalogPollTimer: ReturnType<typeof setTimeout> | null = null;
let pollWorkspaceId: string | null = null;
let catalogFetchErrorToasted = false;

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

let detailPolling = false;

export function setEngineDetailPolling(on: boolean, wsId?: string): void {
  detailPolling = on;
  if (on) {
    clearCatalogPollTimer();
    return;
  }
  const bucket = getEngineBucket(useEngineStore.getState(), wsId);
  const warming = Object.values(bucket.engineStatuses).some(
    (engine) => engine?.state === "warming",
  );
  if (warming) {
    if (wsId) pollWorkspaceId = wsId;
    scheduleCatalogPoll();
  }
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
    void useEngineStore.getState().ensureLoaded(pollWorkspaceId ?? undefined);
  }, delay);
}

function toWarmupState(raw: string | null | undefined): EngineWarmupState | null {
  switch (raw) {
    case "idle":
    case "warming":
    case "warm":
    case "failed":
    case "stopped":
      return raw;
    default:
      return null;
  }
}

function enginesFromDetail(
  detail: EnginesDetail,
): Record<string, EngineStatus> {
  const lspState: EngineWarmupState = !detail.lsp.enabled
    ? "stopped"
    : detail.lsp.active
      ? "warm"
      : "idle";
  return {
    lsp: {
      desired: detail.lsp.enabled,
      state: lspState,
      error: null,
    },
    code_search: {
      desired: detail.retrieval.enabled,
      state: toWarmupState(detail.retrieval.state),
      error: detail.retrieval.error ?? null,
    },
  };
}

export interface EngineBucket {
  engineStatuses: Record<string, EngineStatus>;
  lspPids: number[];
}

export const EMPTY_ENGINE_BUCKET: EngineBucket = Object.freeze({
  engineStatuses: {},
  lspPids: [],
}) as EngineBucket;

interface EngineStore {
  byWorkspace: Record<string, EngineBucket>;
  ensureLoaded: (wsId?: string) => Promise<void>;
  applyFromDetail: (detail: EnginesDetail, wsId?: string) => void;
  clearWorkspace: (wsId: string) => void;
}

export function getEngineBucket(
  state: Pick<EngineStore, "byWorkspace">,
  wsId?: string | null,
): EngineBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_ENGINE_BUCKET);
}

export const useEngineStore = create<EngineStore>((set, get) => {
  function writeScope(key: string, next: EngineBucket): void {
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [key]: next },
    }));
  }

  function trackWarmup(bucket: EngineBucket): void {
    const warming = Object.values(bucket.engineStatuses).some(
      (engine) => engine?.state === "warming",
    );
    if (warming) scheduleCatalogPoll();
    else markCatalogSettled();
  }

  return {
    byWorkspace: {},

    ensureLoaded: async (wsId) => {
      const key = bucketId(wsId);
      const wireWs = wireWorkspaceId(wsId);
      pollWorkspaceId = wireWs ?? null;
      try {
        const detail = await getEnginesDetail(wireWs);
        get().applyFromDetail(detail, key);
      } catch (err) {
        scheduleCatalogPoll(err);
      }
    },

    applyFromDetail: (detail, wsId) => {
      const key = bucketId(wsId);
      const bucket: EngineBucket = {
        engineStatuses: enginesFromDetail(detail),
        lspPids: detail.lsp.pids ?? [],
      };
      writeScope(key, bucket);
      trackWarmup(bucket);
    },

    clearWorkspace: (wsId) => {
      if (!wsId) return;
      if (pollWorkspaceId === wsId) {
        pollWorkspaceId = null;
        clearCatalogPollTimer();
      }
      set((state) => {
        if (!(wsId in state.byWorkspace)) return state;
        const next = { ...state.byWorkspace };
        delete next[wsId];
        return { byWorkspace: next };
      });
    },
  };
});
