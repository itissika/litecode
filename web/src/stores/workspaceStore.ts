import { create } from "zustand";

import { setActiveWorkspaceId } from "../api/auth";
import type { WorkspaceListEntry } from "../api/workspaces";
import {
  listWorkspaceSessions,
  listWorkspaces,
  mountWorkspace,
  reorderWorkspaces,
  unmountWorkspace,
} from "../api/workspaces";
import { useConnectionStore } from "./connectionStore";
import { useTerminalSessionStore } from "./terminalSessionStore";
import { useWorkbenchTierStore } from "./workbenchTierStore";
import { useWorkspaceBadgesStore } from "./workspaceBadges";

const ACTIVE_KEY = "litecode-active-workspace-v1";
/** Pre-hello placeholder dock; never a real workspace id. */
const FALLBACK_WS = "default";

/** Registry push payloads may be partial; fill the rest from defaults. */
export type WorkspacePartial = Partial<WorkspaceListEntry> & {
  workspace_id: string;
};

interface WorkspaceStore {
  workspaces: WorkspaceListEntry[];
  activeWorkspaceId: string | null;
  loading: boolean;
  error: string | null;
  /** HTTP roster settled at least once (not the pre-hello loading state). */
  booted: boolean;
  /** HTTP-first boot: roster before the first socket connect (P0-4/5). */
  bootstrap: () => Promise<string | null>;
  /** Pull sibling mounted workspaces' session rosters (P1-3). */
  hydrateBackgroundSessions: () => Promise<void>;
  applyHello: (
    workspaces?: WorkspaceListEntry[],
    activeId?: string | null,
  ) => void;
  applyMounted: (entry: WorkspacePartial) => void;
  applyUnmounted: (workspaceId: string) => void;
  refreshWorkspaces: () => Promise<void>;
  switchTo: (id: string) => void;
  addWorkspace: (root: string) => Promise<void>;
  removeWorkspace: (id: string, remove?: boolean) => Promise<void>;
  reorder: (ids: string[]) => Promise<void>;
}

function readPersisted(): string | null {
  try {
    const value = window.localStorage.getItem(ACTIVE_KEY);
    return value && value.length > 0 ? value : null;
  } catch {
    return null;
  }
}

function persist(wsId: string | null): void {
  try {
    if (wsId) window.localStorage.setItem(ACTIVE_KEY, wsId);
    else window.localStorage.removeItem(ACTIVE_KEY);
  } catch {
    // private mode / quota: the in-memory selection still works
  }
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function normalize(entry: WorkspacePartial): WorkspaceListEntry {
  return {
    workspace_id: entry.workspace_id,
    root: entry.root ?? "",
    display_name: entry.display_name ?? entry.root ?? entry.workspace_id,
    last_opened_at: entry.last_opened_at ?? Date.now(),
    pinned: entry.pinned ?? false,
    sort_index: entry.sort_index ?? 0,
    mounted: entry.mounted ?? true,
    active_turns: entry.active_turns ?? 0,
  };
}

function firstMounted(list: WorkspaceListEntry[]): string | null {
  return list.find((entry) => entry.mounted)?.workspace_id ?? null;
}

/** P1-10: a registered but unmounted row must never become active. */
function mountedOrNull(
  list: WorkspaceListEntry[],
  id: string | null | undefined,
): string | null {
  if (!id) return null;
  return list.some((entry) => entry.workspace_id === id && entry.mounted)
    ? id
    : null;
}

/** P0-1: a real workspace makes the pre-hello placeholder dock garbage. */
function releaseFallbackWorkspace(activeId: string | null): void {
  if (!activeId || activeId === FALLBACK_WS) return;
  useWorkbenchTierStore.getState().forget(FALLBACK_WS);
}

/** P1-1: never orphan a backend PTY when its workspace goes away. */
function closeWorkspacePtys(wsId: string): void {
  const ids = useTerminalSessionStore.getState().listPtyIdsForWorkspace(wsId);
  if (ids.length === 0) return;
  // Lazy: the terminal module imports this graph back.
  void import("../lib/litecodeTerminal")
    .then((terminal) => {
      for (const ptyId of ids) {
        try {
          terminal.discardTerminal(ptyId);
          void terminal.terminalClose(ptyId).catch(() => {});
        } catch {
          // Already closed: unmount must still proceed.
        }
      }
    })
    .catch(() => {});
}

/**
 * Active-workspace singletons are heavy and workspace-scoped: drop them before
 * the new workspace hydrates. Imported lazily — they import this graph back.
 */
async function resetActiveStores(): Promise<void> {
  const [session, message, turn, tree, git, knowledge, telemetry, engine] =
    await Promise.all([
      import("./sessionStore"),
      import("./messageStore"),
      import("./turnStore"),
      import("./treeStore"),
      import("./gitStore"),
      import("./knowledgeStore"),
      import("./telemetryStore"),
      import("./engineStore"),
    ]);
  const sessionStore = session.useSessionStore.getState();
  for (const row of sessionStore.sessions ?? []) {
    message.useMessageStore.getState().reset(row.id);
    turn.useTurnStore.getState().resetTurn(row.id);
  }
  turn.useTurnStore.getState().resetCompactionRevisions();
  tree.useTreeStore.getState().collapseAll();
  git.useGitStore.getState().clearSelection();
  knowledge.useKnowledgeStore.getState().clearCanvasFocus();
  telemetry.useTelemetryStore.getState().clearLogs();
  // A switch keeps no stale roster; hello on the new socket re-hydrates (P1-3).
  sessionStore.onSessionList([], []);
  void engine.useEngineStore.getState().ensureLoaded();
}

export const useWorkspaceStore = create<WorkspaceStore>((set, get) => ({
  workspaces: [],
  activeWorkspaceId: readPersisted(),
  loading: false,
  error: null,
  booted: false,

  applyHello: (workspaces, activeId) => {
    const list = workspaces ?? [];
    if (list.length === 0) {
      // An empty roster means the persisted id is stale (P1-6).
      persist(null);
      setActiveWorkspaceId(undefined);
      set({ workspaces: [], activeWorkspaceId: null, loading: false, booted: true });
      return;
    }
    const previous = get().activeWorkspaceId;
    // The socket is already routed at hello.workspace_id: trust it first.
    const next =
      mountedOrNull(list, activeId) ??
      mountedOrNull(list, previous) ??
      firstMounted(list);
    if (!next) {
      // P1-10: nothing is mounted, so there is no dock to point at.
      persist(null);
      setActiveWorkspaceId(undefined);
      set({
        workspaces: list,
        activeWorkspaceId: null,
        loading: false,
        error: null,
        booted: true,
      });
      return;
    }

    persist(next);
    setActiveWorkspaceId(next);
    set({
      workspaces: list,
      activeWorkspaceId: next,
      loading: false,
      error: null,
      booted: true,
    });
    releaseFallbackWorkspace(next);
    useWorkbenchTierStore.getState().touch(next);
    if (previous && previous !== next) void resetActiveStores();
    void get().hydrateBackgroundSessions();
  },

  applyMounted: (entry) => {
    if (!entry?.workspace_id) return;
    const normalized = normalize(entry);
    const rest = get().workspaces.filter(
      (item) => item.workspace_id !== normalized.workspace_id,
    );
    set({ workspaces: [...rest, normalized] });
    if (!get().activeWorkspaceId) get().switchTo(normalized.workspace_id);
    void get().refreshWorkspaces();
    void get().hydrateBackgroundSessions();
  },

  applyUnmounted: (workspaceId) => {
    if (!workspaceId) return;
    const wasActive = get().activeWorkspaceId === workspaceId;
    set({
      workspaces: get().workspaces.filter(
        (item) => item.workspace_id !== workspaceId,
      ),
    });
    useTerminalSessionStore.getState().clearWorkspace(workspaceId);
    closeWorkspacePtys(workspaceId);
    useWorkbenchTierStore.getState().forget(workspaceId);
    if (wasActive) {
      const next = firstMounted(get().workspaces);
      set({ activeWorkspaceId: null });
      persist(null);
      setActiveWorkspaceId(undefined);
      if (next) get().switchTo(next);
      // 1 -> 0: no workspace left to route at, so no socket at all.
      else useConnectionStore.getState().pauseWorkspace();
    }
    void get().refreshWorkspaces();
  },

  bootstrap: async () => {
    const list = await listWorkspaces();
    const persisted = get().activeWorkspaceId ?? readPersisted();
    // P1-10: only a mounted row may become the active workspace.
    const next = mountedOrNull(list, persisted) ?? firstMounted(list);
    if (!next) {
      // 0 mounts (empty --daemon): drop the stale id, no ghost workspace.
      persist(null);
      setActiveWorkspaceId(undefined);
      useWorkbenchTierStore.getState().forget(FALLBACK_WS);
      set({
        workspaces: list,
        activeWorkspaceId: null,
        loading: false,
        error: null,
        booted: true,
      });
      return null;
    }
    persist(next);
    setActiveWorkspaceId(next);
    useWorkbenchTierStore.getState().forget(FALLBACK_WS);
    useWorkbenchTierStore.getState().touch(next);
    set({
      workspaces: list,
      activeWorkspaceId: next,
      loading: false,
      error: null,
      booted: true,
    });
    void get().hydrateBackgroundSessions();
    return next;
  },

  hydrateBackgroundSessions: async () => {
    const { workspaces, activeWorkspaceId } = get();
    const siblings = workspaces.filter(
      (entry) => entry.mounted && entry.workspace_id !== activeWorkspaceId,
    );
    if (siblings.length === 0) return;
    await Promise.all(
      siblings.map(async (entry) => {
        try {
          const roster = await listWorkspaceSessions(entry.workspace_id);
          useWorkspaceBadgesStore
            .getState()
            .applySessionList(entry.workspace_id, roster.sessions);
        } catch {
          // Best-effort sibling roster; lifecycle badges still work.
        }
      }),
    );
  },

  refreshWorkspaces: async () => {
    set({ loading: true });
    try {
      const list = await listWorkspaces();
      const previous = get().activeWorkspaceId;
      const keep = mountedOrNull(list, previous) ?? firstMounted(list);
      persist(keep);
      setActiveWorkspaceId(keep ?? undefined);
      set({
        workspaces: list,
        activeWorkspaceId: keep,
        loading: false,
        error: null,
        booted: true,
      });
      if (keep) useWorkbenchTierStore.getState().touch(keep);
      // Any active change must also route the socket: 0 → 1 mount and the
      // A → B fallback after unmounting the active workspace.
      if (keep && keep !== previous) {
        useConnectionStore.getState().switchWorkspace(keep);
        // A different workspace's stores must not leak into the new one.
        void resetActiveStores();
      }
      // 1 → 0: drop the socket instead of retrying a routeless handshake.
      if (!keep && previous) useConnectionStore.getState().pauseWorkspace();
    } catch (error) {
      set({ loading: false, error: messageOf(error) });
    }
  },

  switchTo: (id) => {
    if (!id || get().activeWorkspaceId === id) return;
    // Only a live instance can be routed: a cold row must be mounted first.
    const target = get().workspaces.find((row) => row.workspace_id === id);
    if (!target?.mounted) return;
    persist(id);
    setActiveWorkspaceId(id);
    useWorkbenchTierStore.getState().touch(id);
    set({ activeWorkspaceId: id });
    // Re-route first: the old socket is already gone, so a roster pull here
    // would only reject. hello on the new socket re-hydrates (P1-3).
    useConnectionStore.getState().switchWorkspace(id);
    void resetActiveStores();
  },

  addWorkspace: async (root) => {
    const target = root.trim();
    if (!target) return;
    set({ loading: true });
    try {
      const mounted = await mountWorkspace(target);
      await get().refreshWorkspaces();
      if (mounted.workspace_id) get().switchTo(mounted.workspace_id);
      set({ loading: false, error: null });
    } catch (error) {
      set({ loading: false, error: messageOf(error) });
    }
  },

  removeWorkspace: async (id, remove) => {
    if (!id) return;
    set({ loading: true });
    try {
      await unmountWorkspace(id, remove);
      closeWorkspacePtys(id);
      useTerminalSessionStore.getState().clearWorkspace(id);
      useWorkbenchTierStore.getState().forget(id);
      const wasActive = get().activeWorkspaceId === id;
      await get().refreshWorkspaces();
      if (wasActive && get().activeWorkspaceId === id) get().applyUnmounted(id);
      set({ loading: false, error: null });
    } catch (error) {
      set({ loading: false, error: messageOf(error) });
    }
  },

  reorder: async (ids) => {
    if (!ids.length) return;
    const rank = new Map(ids.map((id, index) => [id, index]));
    const sorted = [...get().workspaces].sort(
      (a, b) =>
        (rank.get(a.workspace_id) ?? Number.MAX_SAFE_INTEGER) -
        (rank.get(b.workspace_id) ?? Number.MAX_SAFE_INTEGER),
    );
    set({ workspaces: sorted });
    try {
      await reorderWorkspaces(ids);
      set({ error: null });
    } catch (error) {
      set({ error: messageOf(error) });
      void get().refreshWorkspaces();
    }
  },
}));
