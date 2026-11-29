import { create } from "zustand";

/** Saved SSH/origin target as exposed by the Desktop bridge. */
export type RemoteRailTarget = {
  id: string;
  label: string;
  host?: string;
  workspace?: string;
};

/** One row of the still-running local daemon roster. */
export type LocalWorkspaceSummary = {
  workspaceId: string;
  root: string;
  displayName: string;
  mounted: boolean;
  activeTurns: boolean;
};

export type SessionMode = "local" | "remote";

/** Desktop-only slice; absent in the plain browser build. */
type RemoteRailBridge = {
  getSessionMode?: () => SessionMode;
  listRemoteHistory?: () => Promise<RemoteRailTarget[] | null | undefined>;
  listLocalWorkspaces?: () => Promise<LocalWorkspaceSummary[] | null | undefined>;
  reconnectRemote?: (id: string) => Promise<unknown>;
  returnToLocal?: (root?: string) => Promise<unknown>;
};

interface RemoteRailStore {
  sessionMode: SessionMode;
  remoteTargets: RemoteRailTarget[];
  localWorkspaces: LocalWorkspaceSummary[];
  connectingId: string | null;
  error: string | null;
  refresh: () => Promise<void>;
  connectRemote: (id: string) => Promise<void>;
  switchBackToLocal: (root?: string) => Promise<void>;
}

function bridge(): RemoteRailBridge | undefined {
  const host = window.litecode as RemoteRailBridge | undefined;
  return host ?? undefined;
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Desktop rows carry `lastWorkspace`; the rail only needs one label. */
function normalizeTarget(row: RemoteRailTarget & { lastWorkspace?: string }) {
  return {
    id: row.id,
    label: row.label || row.host || row.id,
    host: row.host,
    workspace: row.workspace ?? row.lastWorkspace,
  };
}

/** A desktop bridge call that may be missing or may reject. */
async function readList<T>(
  read: (() => Promise<T[] | null | undefined>) | undefined,
): Promise<{ rows: T[]; error: string | null }> {
  if (typeof read !== "function") return { rows: [], error: null };
  try {
    const value = await read();
    return { rows: Array.isArray(value) ? value : [], error: null };
  } catch (error) {
    return { rows: [], error: messageOf(error) };
  }
}

/** `reconnectRemote` reports failure as `{ ok: false }`, not by throwing. */
function failureOf(result: unknown): string | null {
  if (!result || typeof result !== "object") return null;
  const ok = (result as { ok?: unknown }).ok;
  return ok === false ? "Remote connect failed" : null;
}

export const useRemoteRailStore = create<RemoteRailStore>((set) => ({
  sessionMode: "local",
  remoteTargets: [],
  localWorkspaces: [],
  connectingId: null,
  error: null,

  /** Read the desktop rail state; a no-op where `window.litecode` is absent. */
  refresh: async () => {
    const host = bridge();
    if (!host) {
      set({
        sessionMode: "local",
        remoteTargets: [],
        localWorkspaces: [],
        connectingId: null,
        error: null,
      });
      return;
    }

    let sessionMode: SessionMode = "local";
    try {
      sessionMode = (await host.getSessionMode?.()) === "remote" ? "remote" : "local";
    } catch {
      sessionMode = "local";
    }

    const targets = await readList(host.listRemoteHistory);
    const locals =
      sessionMode === "remote"
        ? await readList(host.listLocalWorkspaces)
        : { rows: [] as LocalWorkspaceSummary[], error: null };

    set({
      sessionMode,
      remoteTargets: targets.rows.map(normalizeTarget),
      localWorkspaces: locals.rows.map((row) => ({
        workspaceId: row.workspaceId,
        root: row.root ?? "",
        displayName: row.displayName || row.root || row.workspaceId,
        mounted: Boolean(row.mounted),
        activeTurns: row.activeTurns === true,
      })),
      error: targets.error ?? locals.error,
    });
  },

  connectRemote: async (id) => {
    const host = bridge();
    const connect = host?.reconnectRemote;
    if (!host || typeof connect !== "function") return;
    set({ connectingId: id, error: null });
    try {
      const result = await connect.call(host, id);
      set({ connectingId: null, error: failureOf(result) });
    } catch (error) {
      set({ connectingId: null, error: messageOf(error) });
    }
  },

  switchBackToLocal: async (root) => {
    const host = bridge();
    const back = host?.returnToLocal;
    if (!host || typeof back !== "function") return;
    set({ error: null });
    try {
      await back.call(host, root);
    } catch (error) {
      set({ error: messageOf(error) });
    }
  },
}));
