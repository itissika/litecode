import { create } from "zustand";

import { setActiveWorkspaceId } from "../api/auth";
import type { WorkspaceListEntry } from "../api/workspaces";
import {
  listWorkspaces,
  mountWorkspace,
  reorderWorkspaces,
  unmountWorkspace,
} from "../api/workspaces";
import { useConnectionStore } from "./connectionStore";
import { useTerminalSessionStore } from "./terminalSessionStore";
import { useWorkbenchTierStore } from "./workbenchTierStore";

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

  applyHello: (workspaces, activeId) => {
    const list = workspaces ?? [];
    if (list.length === 0) {
      // An empty roster means the persisted id is stale (P1-6).
      persist(null);
      setActiveWorkspaceId(undefined);
      set({ workspaces: [], activeWorkspaceId: null, loading: false });
      return;
    }
    const previous = get().activeWorkspaceId;
    const known = (id: string | null | undefined) =>
      !!id &&
      list.some((entry) => entry.workspace_id === id && entry.mounted);
    // The socket is already routed at hello.workspace_id: trust it first.
    const next = [activeId, previous].find(known) ?? firstMounted(list) ?? list[0].workspace_id;

    persist(next);
    setActiveWorkspaceId(next);
    set({
      workspaces: list,
      activeWorkspaceId: next,
      loading: false,
      error: null,
    });
    releaseFallbackWorkspace(next);
    useWorkbenchTierStore.getState().touch(next);
    if (previous && previous !== next) void resetActiveStores();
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
    }
    void get().refreshWorkspaces();
  },

  refreshWorkspaces: async () => {
    set({ loading: true });
    try {
      const list = await listWorkspaces();
      const active = get().activeWorkspaceId;
      const keep =
        active &&
        list.some(
          (entry) => entry.workspace_id === active && entry.mounted,
        )
          ? active
          : (firstMounted(list) ?? null);
      persist(keep);
      setActiveWorkspaceId(keep ?? undefined);
      set({ workspaces: list, activeWorkspaceId: keep, loading: false, error: null });
      if (keep) useWorkbenchTierStore.getState().touch(keep);
    } catch (error) {
      set({ loading: false, error: messageOf(error) });
    }
  },

  switchTo: (id) => {
    if (!id || get().activeWorkspaceId === id) return;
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
