import { create } from "zustand";

import {
  gitCommit,
  gitLog,
  gitPull,
  gitPush,
  gitRestore,
  gitStage,
  gitStatus,
  gitUnstage,
  type GitCommitInfo,
  type GitFile,
  type GitStatus,
} from "../api/workspace";
import { applyListSelection } from "../lib/listSelection";
import { useToastStore } from "./toastStore";
import { bucketId, readBucket, wireWorkspaceId } from "./workspaceScope";

export type GitSection = "staged" | "changes";

export function gitRowId(section: GitSection, path: string): string {
  return `${section}:${path}`;
}

export function parseGitRowId(
  id: string,
): { section: GitSection; path: string } | null {
  const split = id.indexOf(":");
  if (split <= 0) return null;
  const section = id.slice(0, split);
  if (section !== "staged" && section !== "changes") return null;
  return { section, path: id.slice(split + 1) };
}

export function isGitMetaPath(path: string): boolean {
  const n = path.replace(/\\/g, "/").replace(/^\.\//, "");
  return n === ".git" || n.startsWith(".git/") || n.includes("/.git/");
}

export function watchPathsAffectGitWorktree(
  paths: string[] | undefined,
): boolean {
  if (!paths || paths.length === 0) return true;
  return paths.some((p) => !isGitMetaPath(p));
}

const emptyStatus = (): GitStatus => ({
  is_repo: false,
  branch: null,
  upstream_ahead: 0,
  upstream_behind: 0,
  staged: [],
  changes: [],
});

export const EMPTY_GIT_STATUS: GitStatus = Object.freeze(emptyStatus()) as GitStatus;

export interface GitBucket {
  status: GitStatus;
  commits: GitCommitInfo[];
  message: string;
  selected: Set<string>;
  anchorId: string | null;
  loading: boolean;
  mutating: boolean;
  error: string | null;
}

const emptyBucket = (): GitBucket => ({
  status: emptyStatus(),
  commits: [],
  message: "",
  selected: new Set<string>(),
  anchorId: null,
  loading: false,
  mutating: false,
  error: null,
});

export const EMPTY_GIT_BUCKET: GitBucket = Object.freeze(emptyBucket()) as GitBucket;

interface GitStore {
  byWorkspace: Record<string, GitBucket>;
  visible: boolean;

  setMessage: (message: string, wsId?: string) => void;
  setVisible: (visible: boolean, wsId?: string) => void;
  select: (
    id: string,
    opts?: {
      additive?: boolean;
      range?: boolean;
      visible?: string[];
      workspaceId?: string;
    },
  ) => void;
  clearSelection: (wsId?: string) => void;
  refresh: (
    opts?: { silent?: boolean; history?: boolean },
    wsId?: string,
  ) => Promise<void>;
  scheduleRefresh: (
    paths?: string[],
    opts?: { history?: boolean },
    wsId?: string,
  ) => void;
  stagePaths: (paths: string[], wsId?: string) => Promise<void>;
  unstagePaths: (paths: string[], wsId?: string) => Promise<void>;
  restorePaths: (paths: string[], wsId?: string) => Promise<void>;
  commit: (wsId?: string) => Promise<void>;
  pull: (wsId?: string) => Promise<void>;
  push: (wsId?: string) => Promise<void>;
  clearWorkspace: (wsId: string) => void;
}

interface GitRuntime {
  timer: ReturnType<typeof setTimeout> | null;
  inFlight: boolean;
  queued: boolean;
  pendingHistory: boolean;
  queuedHistory: boolean;
}

const runtimes = new Map<string, GitRuntime>();

const REFRESH_DEBOUNCE_MS = 400;

function runtimeOf(key: string): GitRuntime {
  let runtime = runtimes.get(key);
  if (!runtime) {
    runtime = {
      timer: null,
      inFlight: false,
      queued: false,
      pendingHistory: false,
      queuedHistory: false,
    };
    runtimes.set(key, runtime);
  }
  return runtime;
}

function toastError(err: unknown) {
  const message = err instanceof Error ? err.message : String(err);
  useToastStore.getState().showToast(message, "error", 8000, "git");
}

export function selectedPaths(
  selected: Set<string>,
  section: GitSection,
): string[] {
  const out: string[] = [];
  for (const id of selected) {
    const parsed = parseGitRowId(id);
    if (parsed?.section === section) out.push(parsed.path);
  }
  return out;
}

export function actionTargetPaths(
  selected: Set<string>,
  section: GitSection,
  clickedPath: string,
): string[] {
  const inSection = selectedPaths(selected, section);
  if (inSection.length > 1 && inSection.includes(clickedPath)) return inSection;
  return [clickedPath];
}

export function resetGitRuntime(): void {
  for (const runtime of runtimes.values()) {
    if (runtime.timer) clearTimeout(runtime.timer);
  }
  runtimes.clear();
}

export function getGitBucket(
  state: Pick<GitStore, "byWorkspace">,
  wsId?: string | null,
): GitBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_GIT_BUCKET);
}

export const useGitStore = create<GitStore>((set, get) => {
  function readScope(key: string): GitBucket {
    return get().byWorkspace[key] ?? emptyBucket();
  }

  function writeScope(key: string, next: Partial<GitBucket>): GitBucket {
    const bucket = { ...readScope(key), ...next };
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [key]: bucket },
    }));
    return bucket;
  }

  async function refreshScope(
    key: string,
    opts?: { silent?: boolean; history?: boolean },
  ): Promise<void> {
    const runtime = runtimeOf(key);
    if (runtime.timer) {
      clearTimeout(runtime.timer);
      runtime.timer = null;
    }
    const history = (opts?.history ?? true) || runtime.pendingHistory;
    runtime.pendingHistory = false;
    if (runtime.inFlight) {
      runtime.queued = true;
      if (history) runtime.queuedHistory = true;
      return;
    }
    runtime.inFlight = true;
    const silent = opts?.silent ?? true;
    if (!silent) writeScope(key, { loading: true, error: null });
    const wireWs = wireWorkspaceId(key);
    try {
      if (history) {
        const [status, log] = await Promise.all([
          gitStatus(wireWs),
          gitLog(50, wireWs),
        ]);
        writeScope(key, {
          status,
          commits: log.commits,
          loading: false,
          error: null,
        });
      } else {
        const status = await gitStatus(wireWs);
        writeScope(key, { status, loading: false, error: null });
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      writeScope(key, {
        loading: false,
        error: silent ? readScope(key).error : message,
      });
    } finally {
      runtime.inFlight = false;
      if (runtime.queued) {
        runtime.queued = false;
        const queued = runtime.queuedHistory;
        runtime.queuedHistory = false;
        void refreshScope(key, { silent: true, history: queued });
      }
    }
  }

  return {
    byWorkspace: {},
    visible: true,

    setMessage: (message, wsId) => {
      writeScope(bucketId(wsId), { message });
    },

    setVisible: (visible, wsId) => {
      const wasHidden = !get().visible && visible;
      set({ visible });
      if (wasHidden) {
        void refreshScope(bucketId(wsId), { silent: true, history: true });
      }
    },

    select: (id, opts) => {
      const key = bucketId(opts?.workspaceId);
      const scope = readScope(key);
      const { selected, anchor } = applyListSelection(
        scope.selected,
        id,
        scope.anchorId,
        opts,
      );
      writeScope(key, { selected, anchorId: anchor });
    },

    clearSelection: (wsId) => {
      writeScope(bucketId(wsId), { selected: new Set<string>(), anchorId: null });
    },

    refresh: (opts, wsId) => refreshScope(bucketId(wsId), opts),

    scheduleRefresh: (paths, opts, wsId) => {
      const key = bucketId(wsId);
      const runtime = runtimeOf(key);
      if (opts?.history) runtime.pendingHistory = true;
      if (!runtime.pendingHistory && !watchPathsAffectGitWorktree(paths)) {
        return;
      }
      if (runtime.timer) clearTimeout(runtime.timer);
      runtime.timer = setTimeout(() => {
        runtime.timer = null;
        const history = runtime.pendingHistory;
        runtime.pendingHistory = false;
        void refreshScope(key, { silent: true, history });
      }, REFRESH_DEBOUNCE_MS);
    },

    stagePaths: async (paths, wsId) => {
      if (paths.length === 0) return;
      const key = bucketId(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitStage(paths, wireWorkspaceId(key));
        get().clearSelection(key);
        await refreshScope(key, { history: false });
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    unstagePaths: async (paths, wsId) => {
      if (paths.length === 0) return;
      const key = bucketId(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitUnstage(paths, wireWorkspaceId(key));
        get().clearSelection(key);
        await refreshScope(key, { history: false });
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    restorePaths: async (paths, wsId) => {
      if (paths.length === 0) return;
      const key = bucketId(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitRestore(paths, wireWorkspaceId(key));
        get().clearSelection(key);
        await refreshScope(key, { history: false });
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    commit: async (wsId) => {
      const key = bucketId(wsId);
      const scope = readScope(key);
      if (scope.mutating) return;
      const message = scope.message.trim();
      if (!message) {
        useToastStore
          .getState()
          .showToast("Commit message is required", "error", 4000, "git");
        return;
      }
      const { staged, changes } = scope.status;
      if (staged.length === 0 && changes.length === 0) {
        useToastStore
          .getState()
          .showToast("Nothing to commit", "info", 4000, "git");
        return;
      }
      const wireWs = wireWorkspaceId(key);
      writeScope(key, { mutating: true });
      try {
        // Nothing staged: commit the whole change set, like a one-click commit.
        if (staged.length === 0) {
          await gitStage(
            changes.map((f) => f.path),
            wireWs,
          );
          get().clearSelection(key);
        }
        await gitCommit(message, wireWs);
        writeScope(key, { message: "" });
        await refreshScope(key);
      } catch (err) {
        toastError(err);
        await refreshScope(key, { history: false });
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    pull: async (wsId) => {
      const key = bucketId(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitPull(wireWorkspaceId(key));
        await refreshScope(key);
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    push: async (wsId) => {
      const key = bucketId(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitPush(wireWorkspaceId(key));
        await refreshScope(key);
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    clearWorkspace: (wsId) => {
      if (!wsId) return;
      const runtime = runtimes.get(wsId);
      if (runtime?.timer) clearTimeout(runtime.timer);
      runtimes.delete(wsId);
      set((state) => {
        if (!(wsId in state.byWorkspace)) return state;
        const next = { ...state.byWorkspace };
        delete next[wsId];
        return { byWorkspace: next };
      });
    },
  };
});

export type { GitFile };
