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
import { attachSiblingStores } from "./connectionStore";
import { useToastStore } from "./toastStore";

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

/** `.git` internals git status/log may touch; they must not retrigger SCM refresh. */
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

/** A workspace whose git state has not loaded yet: badges render bare. */
export const EMPTY_GIT_STATUS: GitStatus = Object.freeze(emptyStatus()) as GitStatus;

/** One workspace's source-control state. */
export interface GitBucket {
  status: GitStatus;
  commits: GitCommitInfo[];
  /** Commit draft: typing in A must not prefill B's message box. */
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

/** Read-only default for a dock whose bucket was never written. */
export const EMPTY_GIT_BUCKET: GitBucket = Object.freeze(emptyBucket()) as GitBucket;

interface GitStore extends GitBucket {
  /** Per-workspace state: A's status never renders over B's worktree. */
  byWorkspace: Record<string, GitBucket>;
  /** Active workspace moved: expose its bucket through the top-level fields. */
  syncActiveWorkspace: (wsId: string | null) => void;

  /** Whether the Source Control panel is currently visible. Becoming visible
   *  triggers a catch-up refresh so the commit log stays fresh. Panel chrome,
   *  not workspace data. */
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
  /** `history` pulls the commit log. File edits leave it false; a branch-tip
   *  move sets it, and a later file event in the same quiet period keeps it. */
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
}

/** Workspace whose state the top-level fields hold (module scope: no cycle). */
let activeWorkspaceId: string | null = null;

interface GitRuntime {
  timer: ReturnType<typeof setTimeout> | null;
  inFlight: boolean;
  queued: boolean;
  /** OR of history requests waiting on the debounce timer or the in-flight call. */
  pendingHistory: boolean;
  queuedHistory: boolean;
}

const runtimes = new Map<string, GitRuntime>();

const REFRESH_DEBOUNCE_MS = 400;

function bucketKey(wsId?: string | null): string | null {
  return wsId && wsId.length > 0 ? wsId : null;
}

function scopeKey(wsId?: string | null): string | null {
  return bucketKey(wsId) ?? activeWorkspaceId;
}

function runtimeOf(key: string | null): GitRuntime {
  const id = key ?? "";
  let runtime = runtimes.get(id);
  if (!runtime) {
    runtime = {
      timer: null,
      inFlight: false,
      queued: false,
      pendingHistory: false,
      queuedHistory: false,
    };
    runtimes.set(id, runtime);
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

/** VS Code: if the clicked file is in a multi-selection, the action applies to the selection. */
export function actionTargetPaths(
  selected: Set<string>,
  section: GitSection,
  clickedPath: string,
): string[] {
  const inSection = selectedPaths(selected, section);
  if (inSection.length > 1 && inSection.includes(clickedPath)) return inSection;
  return [clickedPath];
}

/** Test hook: module debounce state is not in the zustand store. */
export function resetGitRuntime(): void {
  for (const runtime of runtimes.values()) {
    if (runtime.timer) clearTimeout(runtime.timer);
  }
  runtimes.clear();
}

export const useGitStore = create<GitStore>((set, get) => {
  /** Read the scope's state (top-level when no workspace is known yet). */
  function readScope(key: string | null): GitBucket {
    if (!key) {
      const {
        status,
        commits,
        message,
        selected,
        anchorId,
        loading,
        mutating,
        error,
      } = get();
      return {
        status,
        commits,
        message,
        selected,
        anchorId,
        loading,
        mutating,
        error,
      };
    }
    return get().byWorkspace[key] ?? emptyBucket();
  }

  /** Write one scope and mirror it when that scope is the active one. */
  function writeScope(
    key: string | null,
    next: Partial<GitBucket>,
  ): GitBucket {
    const bucket = { ...readScope(key), ...next };
    if (!key) {
      set(next);
      return bucket;
    }
    const mirror = key === activeWorkspaceId;
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [key]: bucket },
      ...(mirror ? next : {}),
    }));
    return bucket;
  }

  async function refreshScope(
    key: string | null,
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
    try {
      if (history) {
        const [status, log] = await Promise.all([
          gitStatus(key ?? undefined),
          gitLog(50, key ?? undefined),
        ]);
        writeScope(key, { status, commits: log.commits, loading: false, error: null });
      } else {
        const status = await gitStatus(key ?? undefined);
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
    status: emptyStatus(),
    commits: [],
    message: "",
    selected: new Set<string>(),
    anchorId: null,
    loading: false,
    mutating: false,
    error: null,
    byWorkspace: {},
    visible: true,

    syncActiveWorkspace: (wsId) => {
      activeWorkspaceId = bucketKey(wsId);
      const bucket = activeWorkspaceId
        ? (get().byWorkspace[activeWorkspaceId] ?? emptyBucket())
        : emptyBucket();
      set({
        status: bucket.status,
        commits: bucket.commits,
        message: bucket.message,
        selected: bucket.selected,
        anchorId: bucket.anchorId,
        loading: bucket.loading,
        mutating: bucket.mutating,
        error: bucket.error,
      });
    },

    setMessage: (message, wsId) => {
      writeScope(scopeKey(wsId), { message });
    },

    setVisible: (visible, wsId) => {
      const wasHidden = !get().visible && visible;
      set({ visible });
      // Status stays current while hidden (file badges). The commit log catches
      // up when the panel is shown again.
      if (wasHidden) {
        void refreshScope(scopeKey(wsId), { silent: true, history: true });
      }
    },

    select: (id, opts) => {
      const key = scopeKey(opts?.workspaceId);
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
      writeScope(scopeKey(wsId), { selected: new Set<string>(), anchorId: null });
    },

    refresh: (opts, wsId) => refreshScope(scopeKey(wsId), opts),

    scheduleRefresh: (paths, opts, wsId) => {
      const key = scopeKey(wsId);
      const runtime = runtimeOf(key);
      if (opts?.history) runtime.pendingHistory = true;
      // `.git` internals must not schedule a refresh by themselves. A history
      // request from `git/head` has no paths and still starts the timer.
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
      const key = scopeKey(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitStage(paths, key ?? undefined);
        get().clearSelection(wsId);
        await refreshScope(key, { history: false });
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    unstagePaths: async (paths, wsId) => {
      if (paths.length === 0) return;
      const key = scopeKey(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitUnstage(paths, key ?? undefined);
        get().clearSelection(wsId);
        await refreshScope(key, { history: false });
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    restorePaths: async (paths, wsId) => {
      if (paths.length === 0) return;
      const key = scopeKey(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitRestore(paths, key ?? undefined);
        get().clearSelection(wsId);
        await refreshScope(key, { history: false });
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    commit: async (wsId) => {
      const key = scopeKey(wsId);
      const message = readScope(key).message.trim();
      if (!message) {
        useToastStore
          .getState()
          .showToast("Commit message is required", "error", 4000, "git");
        return;
      }
      writeScope(key, { mutating: true });
      try {
        await gitCommit(message, key ?? undefined);
        writeScope(key, { message: "" });
        await refreshScope(key);
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    pull: async (wsId) => {
      const key = scopeKey(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitPull(key ?? undefined);
        await refreshScope(key);
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },

    push: async (wsId) => {
      const key = scopeKey(wsId);
      writeScope(key, { mutating: true });
      try {
        await gitPush(key ?? undefined);
        await refreshScope(key);
      } catch (err) {
        toastError(err);
      } finally {
        writeScope(key, { mutating: false });
      }
    },
  };
});

attachSiblingStores({ git: useGitStore });

export type { GitFile };
