import { useTerminalTabs } from "../lib/litecodeTerminal";
import { create } from "zustand";

import { setActiveWorkspaceId } from "../api/auth";
import type { WorkspaceListEntry } from "../api/workspaces";
import { setActiveDockviewWorkspace } from "../dockview/workbench/host";
import {
  listAllWorkspaceSessions,
  listWorkspaces,
  mountWorkspace,
  reorderWorkspaces,
  unmountWorkspace,
} from "../api/workspaces";
import { discardTerminal, terminalClose } from "../lib/litecodeTerminal";
import { useAppsStore } from "./appsStore";
import { useBotStore } from "./botStore";
import { useEditorStore } from "./editorStore";
import { useEngineStore } from "./engineStore";
import { useExplorerStore } from "./explorerStore";
import { useGitStore } from "./gitStore";
import { useKnowledgeStore } from "./knowledgeStore";
import { useSessionStore } from "./sessionStore";
import { useUnreadStore } from "./unreadStore";
import { useWorkspaceBadgesStore } from "./workspaceBadges";
import { useTerminalSessionStore } from "./terminalSessionStore";
import { useTreeStore } from "./treeStore";
import { useWorkbenchTierStore } from "./workbenchTierStore";
import { useWorkspaceChangeStore } from "./workspaceChangeStore";

const ACTIVE_KEY = "litecode-active-workspace-v1";

export type WorkspacePartial = Partial<WorkspaceListEntry> & {
  workspace_id: string;
};

interface WorkspaceStore {
  workspaces: WorkspaceListEntry[];
  activeWorkspaceId: string | null;
  loading: boolean;
  error: string | null;
  booted: boolean;
  bootstrap: () => Promise<string>;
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
  mountOnly: (root: string) => Promise<string | null>;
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
    // private mode / quota
  }
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function publishActiveWorkspace(wsId: string | null): void {
  setActiveDockviewWorkspace(wsId);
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
    is_default: entry.is_default ?? false,
    active_turns: entry.active_turns ?? 0,
  };
}

function firstMounted(list: WorkspaceListEntry[]): string | null {
  return list.find((entry) => entry.mounted)?.workspace_id ?? null;
}

function defaultMounted(list: WorkspaceListEntry[]): string | null {
  return (
    list.find((entry) => entry.is_default === true && entry.mounted)
      ?.workspace_id ?? null
  );
}

function mountedOrNull(
  list: WorkspaceListEntry[],
  id: string | null | undefined,
): string | null {
  if (!id) return null;
  return list.some((entry) => entry.workspace_id === id && entry.mounted)
    ? id
    : null;
}

function pickActive(
  list: WorkspaceListEntry[],
  preferred: string | null | undefined,
): string | null {
  return (
    mountedOrNull(list, preferred) ??
    defaultMounted(list) ??
    firstMounted(list)
  );
}

function closeWorkspacePtys(wsId: string): void {
  const ids = useTerminalSessionStore.getState().listPtyIdsForWorkspace(wsId);
  for (const ptyId of ids) {
    try {
      discardTerminal(ptyId, wsId);
      void terminalClose(ptyId, wsId).catch(() => {});
    } catch {
      // Already closed.
    }
  }
}

/** Tear down all per-workspace buckets when a workspace is unmounted/removed. */
export function disposeWorkspaceState(wsId: string, dropSessions = false): void {
  if (!wsId) return;
  closeWorkspacePtys(wsId);
  useTerminalSessionStore.getState().clearWorkspace(wsId);
  useTerminalTabs.getState().clearWorkspace(wsId);
  useWorkbenchTierStore.getState().forget(wsId);
  useTreeStore.getState().clearWorkspace(wsId);
  useGitStore.getState().clearWorkspace(wsId);
  useEngineStore.getState().clearWorkspace(wsId);
  useBotStore.getState().clearWorkspace(wsId);
  useEditorStore.getState().clearWorkspace(wsId);
  useExplorerStore.getState().clearWorkspace(wsId);
  useAppsStore.getState().clearWorkspace(wsId);
  useWorkspaceChangeStore.getState().clearWorkspace(wsId);
  useKnowledgeStore.getState().clearWorkspace(wsId);
  useUnreadStore.getState().forgetWorkspace(wsId);
  useWorkspaceBadgesStore.getState().forget(wsId);
  if (dropSessions) {
    useSessionStore.getState().clearWorkspace(wsId);
  }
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
      console.error("[workspace] server/hello carried an empty roster");
      return;
    }
    const previous = get().activeWorkspaceId;
    const next =
      mountedOrNull(list, previous) ??
      mountedOrNull(list, activeId) ??
      defaultMounted(list) ??
      firstMounted(list);
    if (!next) {
      set({ workspaces: list, loading: false });
      return;
    }

    persist(next);
    setActiveWorkspaceId(next);
    publishActiveWorkspace(next);
    set({
      workspaces: list,
      activeWorkspaceId: next,
      loading: false,
      error: null,
      booted: true,
    });
    useWorkbenchTierStore.getState().touch(next);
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
    disposeWorkspaceState(workspaceId, false);
    if (wasActive) {
      const next = defaultMounted(get().workspaces) ?? firstMounted(get().workspaces);
      if (next) get().switchTo(next);
    }
    void get().refreshWorkspaces();
  },

  bootstrap: async () => {
    const list = await listWorkspaces();
    const persisted = get().activeWorkspaceId ?? readPersisted();
    const next = pickActive(list, persisted);
    if (!next) {
      throw new Error("daemon reported no mounted workspace");
    }
    persist(next);
    setActiveWorkspaceId(next);
    publishActiveWorkspace(next);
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
    const { workspaces } = get();
    if (workspaces.length === 0) return;
    const session = useSessionStore.getState();
    try {
      const bulk = await listAllWorkspaceSessions();
      if (bulk.per_workspace.length > 0) {
        for (const row of bulk.per_workspace) {
          session.onWorkspaceSessionList(
            row.workspace_id,
            row.sessions,
            row.folders ?? [],
          );
        }
        return;
      }
    } catch {
      // Fallback to per-workspace reads when bulk endpoint is unmocked.
    }
    await Promise.all(
      workspaces.map(async (entry) => {
        try {
          await session.listSessionsFor(entry.workspace_id);
        } catch {
          // Best-effort roster read.
        }
      }),
    );
  },

  refreshWorkspaces: async () => {
    set({ loading: true });
    try {
      const list = await listWorkspaces();
      if (list.length === 0) {
        console.error("[workspace] registry returned an empty roster");
        set({ loading: false });
        return;
      }
      const previous = get().activeWorkspaceId;
      const keep = pickActive(list, previous);
      if (!keep) {
        set({ workspaces: list, loading: false });
        return;
      }
      persist(keep);
      setActiveWorkspaceId(keep);
      publishActiveWorkspace(keep);
      set({
        workspaces: list,
        activeWorkspaceId: keep,
        loading: false,
        error: null,
        booted: true,
      });
      useWorkbenchTierStore.getState().touch(keep);
    } catch (error) {
      set({ loading: false, error: messageOf(error) });
    }
  },

  switchTo: (id) => {
    if (!id || get().activeWorkspaceId === id) return;
    const target = get().workspaces.find((row) => row.workspace_id === id);
    if (!target?.mounted) return;
    persist(id);
    setActiveWorkspaceId(id);
    publishActiveWorkspace(id);
    useWorkbenchTierStore.getState().touch(id);
    set({ activeWorkspaceId: id });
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

  mountOnly: async (root) => {
    const target = root.trim();
    if (!target) return null;
    set({ loading: true });
    try {
      const mounted = await mountWorkspace(target);
      await get().refreshWorkspaces();
      set({ loading: false, error: null });
      return mounted.workspace_id ?? null;
    } catch (error) {
      set({ loading: false, error: messageOf(error) });
      return null;
    }
  },

  removeWorkspace: async (id, remove) => {
    if (!id) return;
    set({ loading: true });
    try {
      await unmountWorkspace(id, remove);
      disposeWorkspaceState(id, Boolean(remove));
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
    } catch (error) {
      set({ error: messageOf(error) });
      void get().refreshWorkspaces();
    }
  },
}));
