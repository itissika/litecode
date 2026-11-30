import { create } from "zustand";

import {
  fetchTree,
  fetchTreeReveal,
  type TreeEntry,
  type TreeEntryKind,
  type WorkspaceChangeKind,
} from "../api/workspace";
import { parentPath, remapPathPrefix } from "../utils/path";
import { bucketId, readBucket, wireWorkspaceId } from "./workspaceScope";

export interface TreeBucket {
  children: Record<string, TreeEntry[]>;
  expanded: Set<string>;
  loading: Set<string>;
  error: string | null;
}

export const EMPTY_TREE_BUCKET: TreeBucket = Object.freeze({
  children: {},
  expanded: new Set<string>(),
  loading: new Set<string>(),
  error: null,
}) as TreeBucket;

interface TreeStore {
  byWorkspace: Record<string, TreeBucket>;

  loadRoot: (wsId?: string) => Promise<void>;
  loadChildren: (path: string, wsId?: string) => Promise<void>;
  toggleExpand: (
    path: string,
    kind: "file" | "dir",
    wsId?: string,
  ) => Promise<void>;
  invalidate: (path: string, wsId?: string) => void;
  collapseAll: (wsId?: string) => void;
  refreshAll: (wsId?: string) => Promise<void>;
  expandDir: (path: string, wsId?: string) => Promise<void>;
  revealPath: (
    path: string,
    wsId?: string,
    opts?: { quiet?: boolean },
  ) => Promise<TreeEntryKind | null>;
  handleWorkspaceChange: (
    paths: string[],
    kind: WorkspaceChangeKind,
    wsId?: string,
  ) => Promise<void>;
  clearWorkspace: (wsId: string) => void;
}

const WORKSPACE_DEBOUNCE_MS = 200;

interface PendingChange {
  paths: string[];
  kind: WorkspaceChangeKind;
}

const pendingChanges = new Map<string, PendingChange>();
const changeTimers = new Map<string, ReturnType<typeof setTimeout>>();

function cloneSet(s: Set<string>): Set<string> {
  return new Set(s);
}

function parentsToRefresh(path: string): string[] {
  const parents: string[] = [""];
  let cur = parentPath(path);
  while (cur) {
    parents.push(cur);
    cur = parentPath(cur);
  }
  return parents;
}

function collectRefreshKeys(
  paths: string[],
  kind: WorkspaceChangeKind,
): Set<string> {
  const toRefresh = new Set<string>();
  for (const p of paths) {
    for (const parent of parentsToRefresh(p)) {
      toRefresh.add(parent);
    }
    if (kind !== "deleted") {
      toRefresh.add(parentPath(p));
    }
  }
  return toRefresh;
}

export function getTreeBucket(
  state: Pick<TreeStore, "byWorkspace">,
  wsId?: string | null,
): TreeBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_TREE_BUCKET);
}

export const useTreeStore = create<TreeStore>((set, get) => {
  function readScope(key: string): TreeBucket {
    return get().byWorkspace[key] ?? EMPTY_TREE_BUCKET;
  }

  function writeScope(
    key: string,
    mutate: (prev: TreeBucket) => TreeBucket,
  ): TreeBucket {
    const next = mutate(readScope(key));
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [key]: next },
    }));
    return next;
  }

  async function loadChildrenIn(key: string, path: string): Promise<void> {
    if (readScope(key).loading.has(path)) return;
    writeScope(key, (prev) => ({
      ...prev,
      loading: new Set(prev.loading).add(path),
      error: null,
    }));
    try {
      const entries = await fetchTree(path, 1, wireWorkspaceId(key));
      writeScope(key, (prev) => {
        const loading = cloneSet(prev.loading);
        loading.delete(path);
        return {
          ...prev,
          children: { ...prev.children, [path]: entries },
          loading,
        };
      });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      writeScope(key, (prev) => {
        const loading = cloneSet(prev.loading);
        loading.delete(path);
        return { ...prev, loading, error: msg };
      });
    }
  }

  async function refreshWorkspaceKeys(
    key: string,
    keys: Set<string>,
  ): Promise<void> {
    const { expanded, children } = readScope(key);
    const reloads: Promise<void>[] = [];
    const toInvalidate: string[] = [];

    for (const dir of keys) {
      if (dir === "" || expanded.has(dir)) {
        if (children[dir] || dir === "") {
          reloads.push(loadChildrenIn(key, dir));
        }
      } else {
        toInvalidate.push(dir);
      }
    }

    if (toInvalidate.length > 0) {
      writeScope(key, (prev) => {
        const next = { ...prev.children };
        for (const dir of toInvalidate) delete next[dir];
        return { ...prev, children: next };
      });
    }

    await Promise.all(reloads);
  }

  function queueWorkspaceChange(
    key: string,
    paths: string[],
    kind: WorkspaceChangeKind,
  ): void {
    const pending = pendingChanges.get(key);
    if (pending) {
      pending.paths.push(...paths);
      pending.kind = kind;
    } else {
      pendingChanges.set(key, { paths: [...paths], kind });
    }
    const timer = changeTimers.get(key);
    if (timer) clearTimeout(timer);
    changeTimers.set(
      key,
      setTimeout(() => {
        changeTimers.delete(key);
        const change = pendingChanges.get(key);
        pendingChanges.delete(key);
        if (!change || change.paths.length === 0) return;
        void refreshWorkspaceKeys(
          key,
          collectRefreshKeys(change.paths, change.kind),
        );
      }, WORKSPACE_DEBOUNCE_MS),
    );
  }

  return {
    byWorkspace: {},

    loadRoot: async (wsId) => {
      await get().loadChildren("", wsId);
    },

    loadChildren: async (path, wsId) => {
      await loadChildrenIn(bucketId(wsId), path);
    },

    toggleExpand: async (path, kind, wsId) => {
      if (kind === "file") return;
      const key = bucketId(wsId);
      const scope = readScope(key);
      if (scope.expanded.has(path)) {
        writeScope(key, (prev) => {
          const expanded = cloneSet(prev.expanded);
          expanded.delete(path);
          return { ...prev, expanded };
        });
        return;
      }
      writeScope(key, (prev) => ({
        ...prev,
        expanded: new Set(prev.expanded).add(path),
      }));
      if (!scope.children[path]) {
        await loadChildrenIn(key, path);
      }
    },

    invalidate: (path, wsId) => {
      writeScope(bucketId(wsId), (prev) => {
        const children = { ...prev.children };
        delete children[path];
        return { ...prev, children };
      });
    },

    collapseAll: (wsId) => {
      writeScope(bucketId(wsId), (prev) => ({
        ...prev,
        expanded: new Set<string>(),
      }));
    },

    refreshAll: async (wsId) => {
      const key = bucketId(wsId);
      const { expanded } = readScope(key);
      const dirs = ["", ...Array.from(expanded)];
      await Promise.all(dirs.map((dir) => loadChildrenIn(key, dir)));
    },

    expandDir: async (path, wsId) => {
      if (!path) return;
      const key = bucketId(wsId);
      const loaded = readScope(key).children[path];
      writeScope(key, (prev) => ({
        ...prev,
        expanded: new Set(prev.expanded).add(path),
      }));
      if (!loaded) {
        await loadChildrenIn(key, path);
      }
    },

    revealPath: async (path, wsId, opts) => {
      if (!path) return null;
      const key = bucketId(wsId);
      try {
        const byDir = await fetchTreeReveal(path, wireWorkspaceId(key));
        writeScope(key, (prev) => {
          const children = { ...prev.children };
          const expanded = cloneSet(prev.expanded);
          for (const [dir, entries] of Object.entries(byDir)) {
            children[dir] = entries;
            if (dir) expanded.add(dir);
          }
          return { ...prev, children, expanded, error: null };
        });
        const leaf = byDir[parentPath(path)]?.find(
          (entry) => entry.path === path,
        );
        return leaf?.kind ?? null;
      } catch (e) {
        if (!opts?.quiet) {
          const msg = e instanceof Error ? e.message : String(e);
          writeScope(key, (prev) => ({ ...prev, error: msg }));
        }
        return null;
      }
    },

    handleWorkspaceChange: async (paths, kind, wsId) => {
      const key = bucketId(wsId);
      if (kind === "renamed" && paths.length >= 2) {
        const [from, to] = paths;
        if (from && to) {
          writeScope(key, (prev) => ({
            ...prev,
            children: Object.fromEntries(
              Object.entries(prev.children).map(([dir, entries]) => [
                remapPathPrefix(dir, from, to),
                entries.map((entry) => ({
                  ...entry,
                  path: remapPathPrefix(entry.path, from, to),
                })),
              ]),
            ),
            expanded: new Set(
              Array.from(prev.expanded).map((p) => remapPathPrefix(p, from, to)),
            ),
            loading: new Set(
              Array.from(prev.loading).map((p) => remapPathPrefix(p, from, to)),
            ),
          }));
        }
      }
      queueWorkspaceChange(key, paths, kind);
    },

    clearWorkspace: (wsId) => {
      if (!wsId) return;
      const timer = changeTimers.get(wsId);
      if (timer) {
        clearTimeout(timer);
        changeTimers.delete(wsId);
      }
      pendingChanges.delete(wsId);
      set((state) => {
        if (!(wsId in state.byWorkspace)) return state;
        const next = { ...state.byWorkspace };
        delete next[wsId];
        return { byWorkspace: next };
      });
    },
  };
});
