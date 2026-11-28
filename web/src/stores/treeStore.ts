import { create } from "zustand";

import {
  fetchTree,
  fetchTreeReveal,
  type TreeEntry,
  type WorkspaceChangeKind,
} from "../api/workspace";
import { parentPath, remapPathPrefix } from "../utils/path";
import { attachSiblingStores } from "./connectionStore";

/** One workspace's file tree. The top-level fields mirror the active workspace. */
export interface TreeBucket {
  children: Record<string, TreeEntry[]>;
  expanded: Set<string>;
  loading: Set<string>;
  error: string | null;
}

interface TreeStore extends TreeBucket {
  /** Per-workspace trees: expanding in A never expands B. */
  byWorkspace: Record<string, TreeBucket>;
  /** Active workspace moved: expose its bucket through the top-level fields. */
  syncActiveWorkspace: (wsId: string | null) => void;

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
  /** Expand every ancestor of `path` so the file becomes visible in the tree. */
  revealPath: (path: string, wsId?: string) => Promise<void>;
  handleWorkspaceChange: (
    paths: string[],
    kind: WorkspaceChangeKind,
    wsId?: string,
  ) => Promise<void>;
}

const WORKSPACE_DEBOUNCE_MS = 200;

/** Workspace whose tree the top-level fields hold (module scope: no cycle). */
let activeWorkspaceId: string | null = null;

const EMPTY_BUCKET: TreeBucket = {
  children: {},
  expanded: new Set<string>(),
  loading: new Set<string>(),
  error: null,
};

interface PendingChange {
  paths: string[];
  kind: WorkspaceChangeKind;
}

const pendingChanges = new Map<string, PendingChange>();
const changeTimers = new Map<string, ReturnType<typeof setTimeout>>();

function bucketKey(wsId?: string | null): string | null {
  return wsId && wsId.length > 0 ? wsId : null;
}

/** Caller-supplied workspace wins; otherwise the routed (active) one. */
function scopeKey(wsId?: string | null): string | null {
  return bucketKey(wsId) ?? activeWorkspaceId;
}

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

export const useTreeStore = create<TreeStore>((set, get) => {
  /** Read the scope's tree (top-level when no workspace is known yet). */
  function readScope(key: string | null): TreeBucket {
    if (!key) {
      const { children, expanded, loading, error } = get();
      return { children, expanded, loading, error };
    }
    return get().byWorkspace[key] ?? EMPTY_BUCKET;
  }

  /** Write one scope's tree and mirror it when that scope is the active one. */
  function writeScope(
    key: string | null,
    mutate: (prev: TreeBucket) => TreeBucket,
  ): TreeBucket {
    const next = mutate(readScope(key));
    if (!key) {
      set({
        children: next.children,
        expanded: next.expanded,
        loading: next.loading,
        error: next.error,
      });
      return next;
    }
    const mirror = key === activeWorkspaceId;
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [key]: next },
      ...(mirror
        ? {
            children: next.children,
            expanded: next.expanded,
            loading: next.loading,
            error: next.error,
          }
        : {}),
    }));
    return next;
  }

  async function loadChildrenIn(
    key: string | null,
    path: string,
  ): Promise<void> {
    if (readScope(key).loading.has(path)) return;
    writeScope(key, (prev) => ({
      ...prev,
      loading: new Set(prev.loading).add(path),
      error: null,
    }));
    try {
      // Explicit routing: a background panel may ask for its own workspace.
      const entries = await fetchTree(path, 1, key ?? undefined);
      writeScope(key, (prev) => {
        const loading = cloneSet(prev.loading);
        loading.delete(path);
        return { ...prev, children: { ...prev.children, [path]: entries }, loading };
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
    key: string | null,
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
    key: string | null,
    paths: string[],
    kind: WorkspaceChangeKind,
  ): void {
    const id = key ?? "";
    const pending = pendingChanges.get(id);
    if (pending) {
      pending.paths.push(...paths);
      pending.kind = kind;
    } else {
      pendingChanges.set(id, { paths: [...paths], kind });
    }
    const timer = changeTimers.get(id);
    if (timer) clearTimeout(timer);
    changeTimers.set(
      id,
      setTimeout(() => {
        changeTimers.delete(id);
        const change = pendingChanges.get(id);
        pendingChanges.delete(id);
        if (!change || change.paths.length === 0) return;
        const flushKey = key ?? activeWorkspaceId;
        void refreshWorkspaceKeys(
          flushKey,
          collectRefreshKeys(change.paths, change.kind),
        );
      }, WORKSPACE_DEBOUNCE_MS),
    );
  }

  return {
    children: {},
    expanded: new Set<string>(),
    loading: new Set<string>(),
    error: null,
    byWorkspace: {},

    syncActiveWorkspace: (wsId) => {
      activeWorkspaceId = bucketKey(wsId);
      const bucket = activeWorkspaceId
        ? (get().byWorkspace[activeWorkspaceId] ?? EMPTY_BUCKET)
        : EMPTY_BUCKET;
      set({
        children: bucket.children,
        expanded: bucket.expanded,
        loading: bucket.loading,
        error: bucket.error,
      });
    },

    loadRoot: async (wsId) => {
      await get().loadChildren("", wsId);
    },

    loadChildren: async (path, wsId) => {
      await loadChildrenIn(scopeKey(wsId), path);
    },

    toggleExpand: async (path, kind, wsId) => {
      if (kind === "file") return;
      const key = scopeKey(wsId);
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
      writeScope(scopeKey(wsId), (prev) => {
        const children = { ...prev.children };
        delete children[path];
        return { ...prev, children };
      });
    },

    collapseAll: (wsId) => {
      writeScope(scopeKey(wsId), (prev) => ({
        ...prev,
        expanded: new Set<string>(),
      }));
    },

    refreshAll: async (wsId) => {
      const key = scopeKey(wsId);
      const { expanded } = readScope(key);
      const dirs = ["", ...Array.from(expanded)];
      await Promise.all(dirs.map((dir) => loadChildrenIn(key, dir)));
    },

    expandDir: async (path, wsId) => {
      if (!path) return;
      const key = scopeKey(wsId);
      const loaded = readScope(key).children[path];
      writeScope(key, (prev) => ({
        ...prev,
        expanded: new Set(prev.expanded).add(path),
      }));
      if (!loaded) {
        await loadChildrenIn(key, path);
      }
    },

    revealPath: async (path, wsId) => {
      if (!path) return;
      const key = scopeKey(wsId);
      try {
        const byDir = await fetchTreeReveal(path, key ?? undefined);
        writeScope(key, (prev) => {
          const children = { ...prev.children };
          const expanded = cloneSet(prev.expanded);
          for (const [dir, entries] of Object.entries(byDir)) {
            children[dir] = entries;
            if (dir) expanded.add(dir);
          }
          return { ...prev, children, expanded, error: null };
        });
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        writeScope(key, (prev) => ({ ...prev, error: msg }));
      }
    },

    handleWorkspaceChange: async (paths, kind, wsId) => {
      const key = scopeKey(wsId);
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
  };
});

attachSiblingStores({ tree: useTreeStore });
