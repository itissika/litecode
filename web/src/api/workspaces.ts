import { apiFetch } from "./auth";
import type { SessionFolder, SessionInfo } from "./types";

/** One row of the daemon workspace registry (`GET /api/workspaces`). */
export interface WorkspaceListEntry {
  workspace_id: string;
  root: string;
  display_name: string;
  last_opened_at: number;
  pinned: boolean;
  /** Registry order; the first mounted row is the workspace a switch lands on. */
  sort_index: number;
  mounted: boolean;
  /** Permanent default workspace: the daemon keeps it mounted and the UI
   *  refuses to unmount it. */
  is_default?: boolean;
  active_turns: number;
}

/** Usage body shared by `/usage` (and the aggregate `per_workspace` rows). */
export interface WorkspaceUsage {
  days?: unknown[];
  hours?: unknown[];
  today?: string;
  totals?: Record<string, number>;
  requests?: number;
  providers?: unknown[];
  session_count?: number;
}

export interface WorkspaceUsageReport {
  workspace_id: string;
  mounted?: boolean;
  usage: WorkspaceUsage;
}

export interface AllWorkspacesUsageReport {
  per_workspace: Array<{
    workspace_id: string;
    usage?: WorkspaceUsage;
    error?: string;
  }>;
  totals: {
    requests?: number;
    session_count?: number;
    workspaces?: number;
  };
  errors: Array<{ workspace_id: string; error: string }>;
}

/** Per-workspace session roster (mounted live or cold read-only). */
export interface WorkspaceSessionsRoster {
  workspace_id: string;
  mounted: boolean;
  sessions: SessionInfo[];
  folders?: SessionFolder[];
}

export interface AllWorkspacesSessionsRoster {
  per_workspace: WorkspaceSessionsRoster[];
  errors: Array<{ workspace_id: string; error: string }>;
}

export interface MountedWorkspace {
  workspace_id: string;
  root?: string;
  display_name?: string;
  mounted?: boolean;
}

interface ApiOk {
  ok: true;
  error?: undefined;
}

/** Every workspace route is pod-global, never `X-Workspace-Id`-scoped. */
const GLOBAL = { global: true } as const;

async function readJson<T>(res: Response): Promise<T> {
  const text = await res.text();
  let body: unknown = null;
  try {
    body = text ? JSON.parse(text) : null;
  } catch {
    throw new Error(text || `HTTP ${res.status}`);
  }
  const shape = body as (T & ApiOk) | { ok: false; error?: string } | null;
  if (!shape || typeof shape !== "object") {
    throw new Error(`HTTP ${res.status}`);
  }
  if (shape.ok === false) {
    throw new Error(shape.error || `HTTP ${res.status}`);
  }
  return shape as T & ApiOk;
}

export async function listWorkspaces(): Promise<WorkspaceListEntry[]> {
  const res = await apiFetch("/api/workspaces", undefined, GLOBAL);
  const body = await readJson<{ workspaces?: WorkspaceListEntry[] }>(res);
  return body.workspaces ?? [];
}

/** Roster of any registered workspace (mounted live or cold read-only). */
export async function listWorkspaceSessions(
  workspaceId: string,
): Promise<WorkspaceSessionsRoster> {
  const res = await apiFetch(
    `/api/workspaces/${encodeURIComponent(workspaceId)}/sessions`,
    undefined,
    GLOBAL,
  );
  const body = await readJson<Partial<WorkspaceSessionsRoster>>(res);
  return {
    workspace_id: body.workspace_id ?? workspaceId,
    mounted: body.mounted ?? true,
    sessions: body.sessions ?? [],
    folders: body.folders ?? [],
  };
}

/** Bulk session roster across all registered workspaces (mounted + cold). */
export async function listAllWorkspaceSessions(): Promise<AllWorkspacesSessionsRoster> {
  const res = await apiFetch("/api/workspaces/sessions", undefined, GLOBAL);
  const body = await readJson<Partial<AllWorkspacesSessionsRoster>>(res);
  return {
    per_workspace: (body.per_workspace ?? []).map((row) => ({
      workspace_id: row.workspace_id,
      mounted: row.mounted ?? false,
      sessions: row.sessions ?? [],
      folders: row.folders ?? [],
    })),
    errors: body.errors ?? [],
  };
}

export async function mountWorkspace(
  root: string,
  sessionId?: string,
): Promise<MountedWorkspace> {
  const res = await apiFetch(
    "/api/workspaces",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(sessionId ? { root, session_id: sessionId } : { root }),
    },
    GLOBAL,
  );
  return readJson<MountedWorkspace>(res);
}

export async function unmountWorkspace(
  workspaceId: string,
  remove?: boolean,
): Promise<MountedWorkspace> {
  const res = await apiFetch(
    `/api/workspaces/${encodeURIComponent(workspaceId)}?remove=${remove ? "true" : "false"}`,
    { method: "DELETE" },
    GLOBAL,
  );
  return readJson<MountedWorkspace>(res);
}

export async function reorderWorkspaces(
  workspaceIds: string[],
): Promise<void> {
  const res = await apiFetch(
    "/api/workspaces/order",
    {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ workspace_ids: workspaceIds }),
    },
    GLOBAL,
  );
  await readJson<Record<string, unknown>>(res);
}

export async function workspaceUsage(
  workspaceId: string,
): Promise<WorkspaceUsageReport> {
  const res = await apiFetch(
    `/api/workspaces/${encodeURIComponent(workspaceId)}/usage`,
    undefined,
    GLOBAL,
  );
  return readJson<WorkspaceUsageReport>(res);
}

export async function workspacesUsageAll(): Promise<AllWorkspacesUsageReport> {
  const res = await apiFetch("/api/workspaces/usage", undefined, GLOBAL);
  return readJson<AllWorkspacesUsageReport>(res);
}
