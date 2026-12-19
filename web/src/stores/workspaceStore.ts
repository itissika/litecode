import { useTerminalTabs } from "../lib/litecodeTerminal";
import { create } from "zustand";

import { setActiveWorkspaceId } from "../api/auth";
import type { WorkspaceListEntry } from "../api/workspaces";
import {
  mountWorkspace,
  reorderWorkspaces,
  unmountWorkspace,
} from "../api/workspaces";
import { setActiveDockviewWorkspace } from "../dockview/workbench/host";
import { discardTerminal, terminalClose } from "../lib/litecodeTerminal";
import { useAppsStore } from "./appsStore";
import { useBotStore } from "./botStore";
import { useEditorStore } from "./editorStore";
import { useEngineStore } from "./engineStore";
import { useExplorerStore } from "./explorerStore";
import { useGitStore } from "./gitStore";
import { useKnowledgeStore } from "./knowledgeStore";
import { useSessionStore } from "./sessionStore";
import { useTerminalSessionStore } from "./terminalSessionStore";
import { useTreeStore } from "./treeStore";
import { useUnreadStore } from "./unreadStore";
import { useWorkbenchTierStore } from "./workbenchTierStore";
import { useWorkspaceBadgesStore } from "./workspaceBadges";
import { useWorkspaceChangeStore } from "./workspaceChangeStore";

const ACTIVE_KEY = "litecode-active-workspace-v1";
export const WORKSPACE_FOLDERS_OPEN_KEY = "litecode.workspaceFolders.open:v1";

interface WorkspaceStore {
  workspaces: WorkspaceListEntry[];
  activeWorkspaceId: string | null;
  openByWorkspace: Record<string, boolean>;
  loading: boolean;
  error: string | null;
  booted: boolean;
  applyHello: (
    workspaces?: WorkspaceListEntry[],
    activeId?: string | null,
  ) => void;
  applyWorkspaces: (workspaces: WorkspaceListEntry[]) => void;
  applyUnmounted: (workspaceId: string, removed?: boolean) => void;
  switchTo: (id: string) => void;
  toggleWorkspaceOpen: (wsId: string, defaultOpen?: boolean) => void;
  setWorkspaceOpen: (wsId: string, open: boolean) => void;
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

function readOpenMap(): Record<string, boolean> {
  try {
    const raw = window.localStorage.getItem(WORKSPACE_FOLDERS_OPEN_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {};
    }
    const clean: Record<string, boolean> = {};
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (typeof value === "boolean") clean[key] = value;
    }
    return clean;
  } catch {
    return {};
  }
}

function persistOpenMap(map: Record<string, boolean>): void {
  try {
    window.localStorage.setItem(WORKSPACE_FOLDERS_OPEN_KEY, JSON.stringify(map));
  } catch {
    // private mode / quota
  }
}

export function isWorkspaceFolderOpen(
  ws: Pick<WorkspaceListEntry, "workspace_id" | "is_default">,
  openByWorkspace: Record<string, boolean>,
): boolean {
  const stored = openByWorkspace[ws.workspace_id];
  if (stored !== undefined) return stored;
  return ws.is_default === true;
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function pruneRemovedWorkspaces(
  prev: readonly WorkspaceListEntry[],
  next: readonly WorkspaceListEntry[],
  openByWorkspace: Record<string, boolean>,
): Record<string, boolean> {
  const nextIds = new Set(next.map((w) => w.workspace_id));
  let nextOpen = openByWorkspace;
  let openChanged = false;
  for (const id of Object.keys(openByWorkspace)) {
    if (!nextIds.has(id)) {
      if (!openChanged) {
        nextOpen = { ...openByWorkspace };
        openChanged = true;
      }
      delete nextOpen[id];
    }
  }
  if (openChanged) persistOpenMap(nextOpen);
  for (const old of prev) {
    if (!nextIds.has(old.workspace_id)) {
      disposeWorkspaceState(old.workspace_id, true);
    }
  }
  return nextOpen;
}

function publishActiveWorkspace(wsId: string | null): void {
  setActiveDockviewWorkspace(wsId);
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
export function disposeWorkspaceState(wsId: string, dropRoster = false): void {
  if (!wsId) return;
  closeWorkspacePtys(wsId);
  useTerminalSessionStore.getState().clearWorkspace(wsId);
  useTerminalTabs.getState().clearWorkspace(wsId);
  useWorkbenchTierStore.getState().forget(wsId);
  useTreeStore.getState().clearWorkspace(wsId);
  useGitStore.getState().clearWorkspace(wsId);
  useEngineStore.getState().clearWorkspace(wsId);
  useEditorStore.getState().clearWorkspace(wsId);
  useExplorerStore.getState().clearWorkspace(wsId);
  useAppsStore.getState().clearWorkspace(wsId);
  useWorkspaceChangeStore.getState().clearWorkspace(wsId);
  useKnowledgeStore.getState().clearWorkspace(wsId);
  useUnreadStore.getState().forgetWorkspace(wsId);
  useWorkspaceBadgesStore.getState().forget(wsId);
  if (dropRoster) {
    useBotStore.getState().clearWorkspace(wsId);
    useSessionStore.getState().clearWorkspace(wsId);
  }
}

export const useWorkspaceStore = create<WorkspaceStore>((set, get) => ({
  workspaces: [],
  activeWorkspaceId: readPersisted(),
  openByWorkspace: readOpenMap(),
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
  },

  applyWorkspaces: (workspaces) => {
    if (!Array.isArray(workspaces) || workspaces.length === 0) return;
    const previous = get().activeWorkspaceId;
    const keep = pickActive(workspaces, previous);
    if (!keep) {
      set({ workspaces, loading: false });
      return;
    }
    persist(keep);
    setActiveWorkspaceId(keep);
    publishActiveWorkspace(keep);
    const nextOpen = pruneRemovedWorkspaces(get().workspaces, workspaces, get().openByWorkspace);
    set({
      workspaces,
      openByWorkspace: nextOpen,
      activeWorkspaceId: keep,
      loading: false,
      error: null,
      booted: true,
    });
    useWorkbenchTierStore.getState().touch(keep);
  },

  applyUnmounted: (workspaceId, removed = false) => {
    if (!workspaceId) return;
    const wasActive = get().activeWorkspaceId === workspaceId;
    const nextWorkspaces = removed
      ? get().workspaces.filter((item) => item.workspace_id !== workspaceId)
      : get().workspaces.map((item) =>
          item.workspace_id === workspaceId
            ? { ...item, mounted: false, active_turns: false }
            : item,
        );
    let nextOpen = get().openByWorkspace;
    if (removed && workspaceId in nextOpen) {
      nextOpen = { ...nextOpen };
      delete nextOpen[workspaceId];
      persistOpenMap(nextOpen);
    }
    set({ workspaces: nextWorkspaces, openByWorkspace: nextOpen });
    disposeWorkspaceState(workspaceId, removed);
    if (wasActive) {
      const next = defaultMounted(nextWorkspaces) ?? firstMounted(nextWorkspaces);
      if (next) {
        get().switchTo(next);
      } else {
        persist(null);
        setActiveWorkspaceId(undefined);
        publishActiveWorkspace(null);
        set({ activeWorkspaceId: null });
      }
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

  toggleWorkspaceOpen: (wsId, defaultOpen = false) => {
    if (!wsId) return;
    const current = get().openByWorkspace;
    const wasOpen = current[wsId] ?? defaultOpen;
    const next = { ...current, [wsId]: !wasOpen };
    persistOpenMap(next);
    set({ openByWorkspace: next });
  },

  setWorkspaceOpen: (wsId, open) => {
    if (!wsId) return;
    const current = get().openByWorkspace;
    if (current[wsId] === open) return;
    const next = { ...current, [wsId]: open };
    persistOpenMap(next);
    set({ openByWorkspace: next });
  },

  addWorkspace: async (root) => {
    const target = root.trim();
    if (!target) return;
    const hadRootBefore = get().workspaces.some((w) => w.root === target);
    set({ loading: true });
    try {
      const mounted = await mountWorkspace(target);
      const wsId = mounted.workspace_id;
      if (wsId) {
        const existing = get().workspaces.find((w) => w.workspace_id === wsId);
        if (!existing) {
          const added: WorkspaceListEntry = {
            workspace_id: wsId,
            root: mounted.root ?? target,
            display_name: mounted.display_name ?? mounted.root ?? target,
            last_opened_at: Date.now(),
            pinned: false,
            sort_index: get().workspaces.length,
            mounted: true,
            is_default: false,
            active_turns: false,
          };
          set({ workspaces: [...get().workspaces, added] });
        } else if (!existing.mounted) {
          set({
            workspaces: get().workspaces.map((w) =>
              w.workspace_id === wsId ? { ...w, mounted: true } : w,
            ),
          });
        }
        if (!hadRootBefore || !(wsId in get().openByWorkspace)) {
          get().setWorkspaceOpen(wsId, true);
        }
        get().switchTo(wsId);
      }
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
      get().applyUnmounted(id, Boolean(remove));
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
    }
  },
}));
