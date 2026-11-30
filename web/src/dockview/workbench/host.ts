import type { DockviewApi } from "dockview-react";

/**
 * Live Dockview instances, one per workspace. `dockview()` follows the active
 * workspace only; callers that own a specific instance pass it explicitly.
 */

const instances = new Map<string, DockviewApi>();
/**
 * An instance bound with no workspace at all (unit harnesses before any
 * workspace is active). Never a workspace id: the active id stays null.
 */
let unscopedApi: DockviewApi | null = null;
let activeWorkspaceId: string | null = null;
const attached = new Set<() => void>();

/** The workspace that owns `api`, or null when it is unbound/unscoped. */
export function workspaceIdOfApi(
  api: DockviewApi | null | undefined,
): string | null {
  if (!api) return null;
  for (const [workspaceId, bound] of instances) {
    if (bound === api) return workspaceId;
  }
  return null;
}

/**
 * Bind or unbind one workspace slot; other workspaces are never touched.
 * A call without a workspace id only owns an api that is already bound, so a
 * background dock can never overwrite the active workspace's slot.
 */
export function bindDockview(
  api: DockviewApi | null,
  workspaceId?: string | null,
): void {
  if (!api) {
    unscopedApi = null;
    const target = workspaceId ?? activeWorkspaceId;
    if (target) instances.delete(target);
    for (const listener of attached) listener();
    return;
  }
  const target = workspaceId ?? workspaceIdOfApi(api);
  if (!target) {
    unscopedApi = api;
    return;
  }
  instances.set(target, api);
  if (unscopedApi === api) unscopedApi = null;
  for (const listener of attached) listener();
}

/**
 * Review calls on `dockview()` follow the switched workspace. The workspace
 * store is the only production caller, so this never lags a store commit.
 */
export function setActiveDockviewWorkspace(workspaceId: string | null): void {
  if (activeWorkspaceId === workspaceId) return;
  activeWorkspaceId = workspaceId;
  for (const listener of attached) listener();
}

/** No workspace is active until the stage switches one; never a ghost id. */
export function activeDockviewWorkspace(): string | null {
  return activeWorkspaceId;
}

export function dockview(): DockviewApi | null {
  const active = activeWorkspaceId;
  if (active !== null) return instances.get(active) ?? null;
  return unscopedApi;
}

export function dockviewOf(workspaceId: string): DockviewApi | null {
  return instances.get(workspaceId) ?? null;
}

export function boundDockviewWorkspaces(): string[] {
  return [...instances.keys()];
}

export function onDockviewAttached(listener: () => void): () => void {
  attached.add(listener);
  if (dockview()) listener();
  return () => {
    attached.delete(listener);
  };
}
