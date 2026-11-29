import { activeDockviewWorkspace } from "./host";

/**
 * Narrow gate so commands can refuse addPanel during fromJSON without importing
 * lifecycle. One entry per workspace: a restoring workspace never gates a
 * sibling, and a background workspace always releases its own gate.
 */

const pendingByWorkspace = new Map<string, boolean>();

/** Pre-workspace callers (unit harnesses) share the empty key. */
const NO_WORKSPACE = "";

function gateKey(workspaceId?: string | null): string {
  return workspaceId ?? activeDockviewWorkspace() ?? NO_WORKSPACE;
}

/** A settled gate is the moment a deferred open may try again. */
type SettleListener = (workspaceId: string) => void;
const settleListeners = new Set<SettleListener>();

export function onLayoutRestoreSettled(
  listener: SettleListener,
): () => void {
  settleListeners.add(listener);
  return () => {
    settleListeners.delete(listener);
  };
}

function notifySettled(key: string): void {
  for (const listener of settleListeners) listener(key);
}

export function setLayoutFromJsonPending(
  pending: boolean,
  workspaceId?: string | null,
): void {
  const key = gateKey(workspaceId);
  if (pending) pendingByWorkspace.set(key, true);
  else pendingByWorkspace.delete(key);
  if (!pending) notifySettled(key);
}

export function isLayoutRestoring(workspaceId?: string | null): boolean {
  return pendingByWorkspace.get(gateKey(workspaceId)) === true;
}

/** Drop one workspace's gate so a stopped workspace never lingers closed. */
export function clearLayoutRestoreGate(workspaceId?: string | null): void {
  const key = gateKey(workspaceId);
  pendingByWorkspace.delete(key);
  notifySettled(key);
}
