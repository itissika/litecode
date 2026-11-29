import { create } from "zustand";

import {
  fetchApps,
  installApp,
  startApp,
  stopApp,
  trustApp,
  uninstallApp,
  type AppsSnapshot,
  type AppView,
} from "../api/apps";
import i18n from "../i18n";
import { bucketId, readBucket } from "./workspaceScope";

export type AppAction = "install" | "start" | "stop" | "uninstall" | "trust";

export interface AppsBucket {
  snapshot: AppsSnapshot | null;
  apps: AppView[];
  loading: boolean;
  error: string | null;
  busy: Record<string, AppAction>;
}

export const EMPTY_APPS_BUCKET: AppsBucket = Object.freeze({
  snapshot: null,
  apps: [],
  loading: false,
  error: null,
  busy: {},
});

interface AppsStore {
  byWorkspace: Record<string, AppsBucket>;
  load: (wsId?: string) => Promise<void>;
  install: (id: string, wsId?: string) => Promise<void>;
  start: (id: string, wsId?: string) => Promise<void>;
  stop: (id: string, wsId?: string) => Promise<void>;
  uninstall: (id: string, wsId?: string) => Promise<void>;
  trust: (id: string, definitionHash: string, wsId?: string) => Promise<void>;
  clearError: (wsId?: string) => void;
  clearWorkspace: (wsId: string) => void;
}

export function getAppsBucket(
  state: Pick<AppsStore, "byWorkspace">,
  wsId?: string | null,
): AppsBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_APPS_BUCKET);
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function setBusy(
  busy: Record<string, AppAction>,
  id: string,
  action: AppAction | null,
): Record<string, AppAction> {
  const next = { ...busy };
  if (action) next[id] = action;
  else delete next[id];
  return next;
}

function settleBusy(
  busy: Record<string, AppAction>,
  snapshot: AppsSnapshot,
): Record<string, AppAction> {
  const next = { ...busy };
  for (const app of snapshot.apps) {
    const action = next[app.id];
    if (!action) continue;
    const settled =
      (action === "install" &&
        (app.install?.installed === true || app.install?.error != null)) ||
      (action === "start" && app.running) ||
      (action === "stop" && !app.running) ||
      (action === "uninstall" && app.install?.installed === false) ||
      (action === "trust" && app.trusted);
    if (settled) delete next[app.id];
  }
  return next;
}

export const useAppsStore = create<AppsStore>((set, get) => {
  const loadPromises = new Map<string, Promise<void>>();
  const reloadRequested = new Set<string>();

  const patchBucket = (
    key: string,
    mutate: (prev: AppsBucket) => AppsBucket,
  ) => {
    set((state) => {
      const prev = state.byWorkspace[key] ?? EMPTY_APPS_BUCKET;
      return {
        byWorkspace: {
          ...state.byWorkspace,
          [key]: mutate(prev),
        },
      };
    });
  };

  const applySnapshot = (key: string, snapshot: AppsSnapshot) => {
    patchBucket(key, (prev) => ({
      ...prev,
      snapshot,
      apps: snapshot.apps,
      busy: settleBusy(prev.busy, snapshot),
      error: null,
    }));
  };

  const load = (wsId?: string): Promise<void> => {
    const key = bucketId(wsId);
    const existing = loadPromises.get(key);
    if (existing) {
      reloadRequested.add(key);
      return existing;
    }
    const initial = !(get().byWorkspace[key]?.snapshot);
    const promise = (async () => {
      do {
        reloadRequested.delete(key);
        if (initial) {
          patchBucket(key, (prev) => ({ ...prev, loading: true }));
        }
        try {
          applySnapshot(key, await fetchApps(wsId));
          if (get().byWorkspace[key]?.error) {
            patchBucket(key, (prev) => ({ ...prev, error: null }));
          }
        } catch (error) {
          patchBucket(key, (prev) => ({
            ...prev,
            error:
              error instanceof TypeError
                ? i18n.t("apps.offline")
                : messageOf(error),
          }));
        }
      } while (reloadRequested.has(key));
      patchBucket(key, (prev) => ({ ...prev, loading: false }));
    })().finally(() => {
      loadPromises.delete(key);
      if (reloadRequested.delete(key)) {
        void get().load(wsId);
      }
    });
    loadPromises.set(key, promise);
    return promise;
  };

  const run = async (
    id: string,
    action: AppAction,
    wsId: string | undefined,
    task: () => Promise<void>,
  ) => {
    const key = bucketId(wsId);
    patchBucket(key, (prev) => ({
      ...prev,
      busy: setBusy(prev.busy, id, action),
      error: null,
    }));
    try {
      await task();
      await load(wsId);
    } catch (error) {
      patchBucket(key, (prev) => ({ ...prev, error: messageOf(error) }));
      throw error;
    } finally {
      patchBucket(key, (prev) =>
        prev.busy[id] === action
          ? { ...prev, busy: setBusy(prev.busy, id, null) }
          : prev,
      );
    }
  };

  return {
    byWorkspace: {},

    load,

    install: (id, wsId) => run(id, "install", wsId, () => installApp(id, wsId)),
    start: (id, wsId) => run(id, "start", wsId, () => startApp(id, wsId)),
    stop: (id, wsId) => run(id, "stop", wsId, () => stopApp(id, wsId)),
    uninstall: (id, wsId) =>
      run(id, "uninstall", wsId, () => uninstallApp(id, wsId)),
    trust: (id, definitionHash, wsId) =>
      run(id, "trust", wsId, () => trustApp(id, definitionHash, wsId)),

    clearError: (wsId) => {
      const key = bucketId(wsId);
      patchBucket(key, (prev) => ({ ...prev, error: null }));
    },

    clearWorkspace: (wsId) => {
      if (!wsId) return;
      loadPromises.delete(wsId);
      reloadRequested.delete(wsId);
      set((state) => {
        if (!(wsId in state.byWorkspace)) return state;
        const byWorkspace = { ...state.byWorkspace };
        delete byWorkspace[wsId];
        return { byWorkspace };
      });
    },
  };
});
