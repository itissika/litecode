/**
 * Strict workspace-bucket helpers shared by all per-workspace module stores.
 * Every workspace module stores state exclusively under `byWorkspace[wsId]`.
 */

import { useWorkspaceStore } from "./workspaceStore";

export const FALLBACK_WORKSPACE_BUCKET = "__default__";

export function bucketId(workspaceId?: string | null): string {
  if (workspaceId && workspaceId.length > 0) return workspaceId;
  const active = useWorkspaceStore.getState().activeWorkspaceId;
  if (active && active.length > 0) return active;
  return FALLBACK_WORKSPACE_BUCKET;
}

export function explicitBucketId(workspaceId?: string | null): string | null {
  return workspaceId && workspaceId.length > 0 ? workspaceId : null;
}

/** Real workspace_id for HTTP/WS calls (omits local fallback sentinel). */
export function wireWorkspaceId(workspaceId?: string | null): string | undefined {
  if (
    workspaceId &&
    workspaceId.length > 0 &&
    workspaceId !== FALLBACK_WORKSPACE_BUCKET
  ) {
    return workspaceId;
  }
  const active = useWorkspaceStore.getState().activeWorkspaceId;
  return active && active.length > 0 ? active : undefined;
}

export function readBucket<T>(
  byWorkspace: Record<string, T>,
  workspaceId: string | null | undefined,
  empty: T,
): T {
  const key = bucketId(workspaceId);
  return byWorkspace[key] ?? empty;
}
