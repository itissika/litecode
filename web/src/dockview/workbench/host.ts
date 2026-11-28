import type { DockviewApi } from "dockview-react";

/**
 * Live Dockview instances, one per workspace.
 * `dockview()` always returns the active workspace, so features stay unaware.
 */

const instances = new Map<string, DockviewApi>();
let activeWorkspaceId = "default";
const attached = new Set<() => void>();

/** Bind or unbind one workspace slot; other workspaces are never touched. */
export function bindDockview(
  api: DockviewApi | null,
  workspaceId: string = activeWorkspaceId,
): void {
  if (api) instances.set(workspaceId, api);
  else instances.delete(workspaceId);
  if (!api) return;
  for (const listener of attached) listener();
}

/** Legacy `dockview()` calls then follow the switched workspace. */
export function setActiveDockviewWorkspace(workspaceId: string): void {
  activeWorkspaceId = workspaceId;
}

export function activeDockviewWorkspace(): string {
  return activeWorkspaceId;
}

export function dockview(): DockviewApi | null {
  return instances.get(activeWorkspaceId) ?? null;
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
