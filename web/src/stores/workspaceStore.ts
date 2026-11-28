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
  bootstrap: () => Promise<string>;
  /** Pull sibling mounted workspaces' session rosters into their buckets (P1-3). */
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
  /** Mount a cold workspace without making it the active one (Settings P5-3). */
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
    is_default: entry.is_default ?? false,
    active_turns: entry.active_turns ?? 0,
  };
}

function firstMounted(list: WorkspaceListEntry[]): string | null {
  return list.find((entry) => entry.mounted)?.workspace_id ?? null;
}

/** The permanent default workspace is the daemon's own fallback. */
function defaultMounted(list: WorkspaceListEntry[]): string | null {
  return (
    list.find((entry) => entry.is_default === true && entry.mounted)
      ?.workspace_id ?? null
  );
}

/** A registered but unmounted row must never become active. */
function mountedOrNull(
  list: WorkspaceListEntry[],
  id: string | null | undefined,
): string | null {
  if (!id) return null;
  return list.some((entry) => entry.workspace_id === id && entry.mounted)
    ? id
    : null;
}

/** Persisted → default → first mounted: always a live workspace. */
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
 * Hand a workspace switch to the bucketed stores: each one exposes its own
 * bucket through the top-level fields, so nothing from the previous workspace
 * survives on screen. Loaded once at boot (dynamic: they import this graph
 * back), then every switch is synchronous — an await here would let one frame
 * render the previous workspace's rows.
 */
interface ScopedStores {
  session: typeof import("./sessionStore").useSessionStore;
  tree: typeof import("./treeStore").useTreeStore;
  git: typeof import("./gitStore").useGitStore;
  engine: typeof import("./engineStore").useEngineStore;
  knowledge: typeof import("./knowledgeStore").useKnowledgeStore;
  bot: typeof import("./botStore").useBotStore;
}

let scopedStores: ScopedStores | null = null;
let scopedStoresLoading: Promise<ScopedStores> | null = null;

function loadScopedStores(): Promise<ScopedStores> {
  if (scopedStores) return Promise.resolve(scopedStores);
  if (!scopedStoresLoading) {
    scopedStoresLoading = Promise.all([
      import("./sessionStore"),
      import("./treeStore"),
      import("./gitStore"),
      import("./engineStore"),
      import("./knowledgeStore"),
      import("./botStore"),
    ]).then(([session, tree, git, engine, knowledge, bot]) => {
      scopedStores = {
        session: session.useSessionStore,
        tree: tree.useTreeStore,
        git: git.useGitStore,
        engine: engine.useEngineStore,
        knowledge: knowledge.useKnowledgeStore,
        bot: bot.useBotStore,
      };
      scopedStoresLoading = null;
      return scopedStores;
    });
  }
  return scopedStoresLoading;
}

function syncActiveWorkspaceStores(wsId: string): void {
  if (!scopedStores) {
    void loadScopedStores().then((stores) => applyActiveWorkspace(stores, wsId));
    return;
  }
  applyActiveWorkspace(scopedStores, wsId);
}

function applyActiveWorkspace(stores: ScopedStores, wsId: string): void {
  stores.session.getState().syncActiveWorkspace(wsId);
  stores.tree.getState().syncActiveWorkspace(wsId);
  stores.git.getState().syncActiveWorkspace(wsId);
  stores.engine.getState().syncActiveWorkspace(wsId);
  stores.knowledge.getState().syncActiveWorkspace(wsId);
  stores.bot.getState().syncActiveWorkspace(wsId);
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
      // The daemon always mounts a default workspace: an empty roster is a
      // broken payload, so keep the last known one instead of going blank.
      console.error("[workspace] server/hello carried an empty roster");
      return;
    }
    const previous = get().activeWorkspaceId;
    // The socket is already routed at hello.workspace_id: trust it first.
    const next =
      mountedOrNull(list, activeId) ??
      mountedOrNull(list, previous) ??
      defaultMounted(list) ??
      firstMounted(list);
    if (!next) {
      // Every registered row is cold: the daemon's default workspace is not
      // mounted yet, so keep the roster and wait for `workspace/mounted`.
      set({ workspaces: list, loading: false });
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
    useWorkbenchTierStore.getState().touch(next);
    if (previous !== next) syncActiveWorkspaceStores(next);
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
      // The daemon keeps its default workspace mounted, so a live replacement
      // always exists; `refreshWorkspaces` falls back to it when this is stale.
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
      // No mounted workspace at all: the backend guarantee is broken.
      throw new Error("daemon reported no mounted workspace");
    }
    persist(next);
    // Ambient HTTP routing first: the bucketed stores' own loads (knowledge)
    // must already point at the new workspace when they start.
    setActiveWorkspaceId(next);
    // Then hand the switch to the bucketed stores, before `booted` lets any
    // panel mount: a tree/roster load must never land in the unrouted scope.
    await loadScopedStores();
    syncActiveWorkspaceStores(next);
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
    const stores = await loadScopedStores();
    const session = stores.session.getState();
    await Promise.all(
      siblings.map(async (entry) => {
        try {
          // HTTP roster → its own bucket, never the active roster.
          await session.listSessionsFor(entry.workspace_id);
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
      set({
        workspaces: list,
        activeWorkspaceId: keep,
        loading: false,
        error: null,
        booted: true,
      });
      useWorkbenchTierStore.getState().touch(keep);
      if (keep !== previous) {
        // The socket follows the active workspace; the bucketed stores follow
        // with it or keep their own rows untouched.
        useConnectionStore.getState().switchWorkspace(keep);
        syncActiveWorkspaceStores(keep);
      }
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
    // Expose the target's bucket first, then re-route the socket: a consumer
    // must never read the previous workspace's rows for one frame.
    syncActiveWorkspaceStores(id);
    useConnectionStore.getState().switchWorkspace(id);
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
      // Refresh the roster (so the row turns `mounted`) without switching the
      // active workspace or touching any Dockview instance.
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
