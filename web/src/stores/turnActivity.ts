import type { SessionInfo } from "../api/types";
import type { WorkspaceListEntry } from "../api/workspaces";
import { useSessionStore, type WorkspaceSessionBucket } from "./sessionStore";
import { type TurnSlice, useTurnStore } from "./turnStore";
import { useWorkspaceStore } from "./workspaceStore";
import { FALLBACK_WORKSPACE_BUCKET, wireWorkspaceId } from "./workspaceScope";

export function sessionRowIsRunning(
  session: Pick<SessionInfo, "running" | "status">,
): boolean {
  if (session.running === true) return true;
  return (
    session.status === "running" ||
    session.status === "running_with_subagent" ||
    session.status === "stopping"
  );
}

function turnSliceIsBusy(slice: TurnSlice): boolean {
  return slice.runState === "running" || slice.runState === "cancelling";
}

function workspaceIsMounted(
  workspaces: readonly WorkspaceListEntry[],
  wsId: string,
): boolean {
  const row = workspaces.find((w) => w.workspace_id === wsId);
  return row ? row.mounted : true;
}

function ownerWorkspaceForSession(
  byWorkspace: Record<string, WorkspaceSessionBucket>,
  sessionId: string,
): string | undefined {
  for (const [key, bucket] of Object.entries(byWorkspace)) {
    if (bucket.sessions.some((s) => s.id === sessionId)) {
      return wireWorkspaceId(key);
    }
  }
  return undefined;
}

/**
 * Single authoritative turn-busy predicate across the daemon (when
 * `workspaceId` is omitted) or scoped to one workspace (when provided).
 *
 * Primary truth: `sessionStore.byWorkspace` (kept live for every workspace via
 * `daemon/roster`, `daemon/workspace_roster`, `session/lifecycle`, and
 * `session/attached`).
 *
 * Narrow optimistic overlay: `turnStore.byId` covers the single-RTT window
 * between local `startTurn` and `session/lifecycle: turn_started`, attributed
 * strictly to its owning workspace. Static workspace list snapshots are never consulted.
 */
export function isTurnBusySnapshot(
  byWorkspace: Record<string, WorkspaceSessionBucket>,
  turnById: Map<string, TurnSlice>,
  workspaces: readonly WorkspaceListEntry[],
  activeWorkspaceId: string | null,
  workspaceId?: string,
): boolean {
  if (workspaceId != null) {
    if (!workspaceIsMounted(workspaces, workspaceId)) return false;
    const bucket = byWorkspace[workspaceId];
    if (bucket?.sessions.some(sessionRowIsRunning)) return true;
    for (const [sid, slice] of turnById) {
      if (!turnSliceIsBusy(slice)) continue;
      const owner = ownerWorkspaceForSession(byWorkspace, sid);
      if (owner === workspaceId) return true;
      if (owner === undefined && activeWorkspaceId === workspaceId) return true;
    }
    return false;
  }

  for (const [key, bucket] of Object.entries(byWorkspace)) {
    const wsId = key === FALLBACK_WORKSPACE_BUCKET ? activeWorkspaceId : key;
    if (wsId && !workspaceIsMounted(workspaces, wsId)) continue;
    if (bucket.sessions.some(sessionRowIsRunning)) return true;
  }
  for (const [sid, slice] of turnById) {
    if (!turnSliceIsBusy(slice)) continue;
    const owner = ownerWorkspaceForSession(byWorkspace, sid);
    if (owner && !workspaceIsMounted(workspaces, owner)) continue;
    return true;
  }
  return false;
}

/** Non-hook authoritative turn-busy check (store guards & bridges). */
export function isTurnBusy(workspaceId?: string): boolean {
  const s = useSessionStore.getState();
  const t = useTurnStore.getState();
  const w = useWorkspaceStore.getState();
  return isTurnBusySnapshot(
    s.byWorkspace,
    t.byId,
    w.workspaces,
    w.activeWorkspaceId,
    workspaceId,
  );
}

/** React hook subscribing to the exact same single source of truth. */
export function useTurnBusy(workspaceId?: string): boolean {
  const byWorkspace = useSessionStore((s) => s.byWorkspace);
  const turnById = useTurnStore((s) => s.byId);
  const workspaces = useWorkspaceStore((s) => s.workspaces);
  const activeWorkspaceId = useWorkspaceStore((s) => s.activeWorkspaceId);
  return isTurnBusySnapshot(
    byWorkspace,
    turnById,
    workspaces,
    activeWorkspaceId,
    workspaceId,
  );
}
