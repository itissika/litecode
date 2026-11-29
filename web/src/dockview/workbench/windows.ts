import { dockIdFromPopoutUrl } from "../config/popoutUrl";
import { dockIdFromLocation } from "../popout/location";
import { activeDockviewWorkspace } from "./host";
import type { GroupLike } from "./readGroup";

/**
 * One workbench window. The main window has a null dock id. A popout's dock id
 * is the id in `/popout.html?dock=`, shared with the main process BrowserWindow
 * map. The two maps are not the same object: this one is the DOM window.
 *
 * A handle may exist on the other side before this record does. Callers that
 * need the OS window fail closed; they do not wait.
 */
export interface WorkbenchWindow {
  dockId: string | null;
  window: Window;
  groupId: string | null;
  group: GroupLike | null;
  /** Owning workspace; null for the shared main window every workspace paints in. */
  workspaceId: string | null;
}

type WindowSeed = Omit<WorkbenchWindow, "workspaceId">;

interface PopoutRef {
  id: string;
  window: Window;
  group: GroupLike;
}

interface PopoutApi {
  onDidAddPopoutGroup: (cb: (popout: PopoutRef) => void) => { dispose(): void };
  onDidRemovePopoutGroup: (cb: (popout: PopoutRef) => void) => { dispose(): void };
  getPopouts?: () => PopoutRef[];
}

/** One workspace's binding. Stopping it never touches a sibling workspace. */
interface WorkspaceRegistry {
  workspaceId: string;
  /** This workspace's main window; a popout never stands in for it. */
  mainWindow: Window;
  readPopouts: (() => PopoutRef[]) | null;
  pending: Map<string, { stop: () => void }>;
  owned: Set<string>;
  stop: () => void;
}

const MAIN_KEY = "";
const MAIN_OWNER = "*";

const registries = new Map<string, WorkspaceRegistry>();
/** Flat across workspaces: dock ids are globally unique. */
const windows = new Map<string, WorkbenchWindow>();
const owners = new Map<string, string>();
const registerListeners = new Set<(entry: WorkbenchWindow) => void>();
const unregisterListeners = new Set<(entry: WorkbenchWindow) => void>();
const countListeners = new Set<(workspaceId: string, count: number) => void>();

function keyOf(dockId: string | null): string {
  return dockId ?? MAIN_KEY;
}

function emitRegister(entry: WorkbenchWindow): void {
  for (const listener of registerListeners) listener(entry);
}

function emitUnregister(entry: WorkbenchWindow): void {
  for (const listener of unregisterListeners) listener(entry);
}

function notifyCount(workspaceId: string): void {
  if (!countListeners.size) return;
  const count = popoutCountFor(workspaceId);
  for (const listener of countListeners) listener(workspaceId, count);
}

/**
 * Drop windows the OS closed without a Dockview event, so a workspace is never
 * left pinned at tier 1. Every drop emits its own count.
 */
let reconciling = false;

export function reconcilePopouts(): void {
  if (reconciling) return;
  reconciling = true;
  try {
    for (const entry of [...windows.values()]) {
      if (entry.dockId === null || scriptable(entry.window)) continue;
      dropEntry(entry);
    }
  } finally {
    reconciling = false;
  }
}

function admit(seed: WindowSeed, owner: string): void {
  const key = keyOf(seed.dockId);
  if (windows.has(key)) return;
  const entry: WorkbenchWindow = {
    ...seed,
    workspaceId: owner === MAIN_OWNER ? null : owner,
  };
  windows.set(key, entry);
  owners.set(key, owner);
  registries.get(owner)?.owned.add(key);
  emitRegister(entry);
  if (owner !== MAIN_OWNER) notifyCount(owner);
}

function dropEntry(entry: WorkbenchWindow): void {
  const key = keyOf(entry.dockId);
  if (windows.get(key) !== entry) return;
  windows.delete(key);
  const owner = owners.get(key);
  owners.delete(key);
  if (owner && owner !== MAIN_OWNER) registries.get(owner)?.owned.delete(key);
  emitUnregister(entry);
  if (owner && owner !== MAIN_OWNER) notifyCount(owner);
}

export function onDidRegisterWindow(
  listener: (entry: WorkbenchWindow) => void,
): () => void {
  registerListeners.add(listener);
  return () => {
    registerListeners.delete(listener);
  };
}

function onDidUnregisterWindow(
  listener: (entry: WorkbenchWindow) => void,
): () => void {
  unregisterListeners.add(listener);
  return () => {
    unregisterListeners.delete(listener);
  };
}

/** Popout count changes, per workspace. Tier 2 eviction reads this. */
export function onPopoutCountChange(
  listener: (workspaceId: string, count: number) => void,
): () => void {
  countListeners.add(listener);
  return () => {
    countListeners.delete(listener);
  };
}

function scriptable(win: Window): boolean {
  try {
    return win.closed !== true && win.document != null;
  } catch {
    return false;
  }
}

/** Live popout windows of one workspace, plus groups still identifying. */
export function popoutCountFor(workspaceId: string): number {
  reconcilePopouts();
  const registry = registries.get(workspaceId);
  if (!registry) return 0;
  let count = registry.pending.size;
  for (const key of registry.owned) {
    const entry = windows.get(key);
    if (!entry || entry.dockId === null) continue;
    if (scriptable(entry.window)) count += 1;
  }
  return count;
}

/** Hard ban for Tier 2: a workspace with open popouts is never evicted. */
export function hasOpenPopouts(workspaceId: string): boolean {
  return popoutCountFor(workspaceId) > 0;
}

/** Attach to every current window, and to each one that registers later. */
export function subscribeWindows(
  attach: (entry: WorkbenchWindow) => () => void,
): () => void {
  const stops = new Map<WorkbenchWindow, () => void>();
  const onAdd = (entry: WorkbenchWindow) => {
    if (stops.has(entry)) return;
    stops.set(entry, attach(entry));
  };
  const onRemove = (entry: WorkbenchWindow) => {
    const stop = stops.get(entry);
    if (!stop) return;
    stops.delete(entry);
    stop();
  };
  const offAdd = onDidRegisterWindow(onAdd);
  const offRemove = onDidUnregisterWindow(onRemove);
  for (const entry of windows.values()) onAdd(entry);
  return () => {
    offAdd();
    offRemove();
    for (const stop of stops.values()) stop();
    stops.clear();
  };
}

export function getWindows(): readonly WorkbenchWindow[] {
  for (const registry of registries.values()) {
    for (const popout of registry.readPopouts?.() ?? []) {
      if (!scriptable(popout.window)) continue;
      const dockId = dockIdOf(popout);
      if (!dockId) continue;
      const entry = windows.get(dockId);
      if (!entry) continue;
      entry.group = popout.group;
      entry.groupId = popout.group.api.id ?? popout.id;
      entry.window = popout.window;
    }
  }
  return [...windows.values()];
}

/** The main window of one workspace; `window` when none is bound. */
function mainWindowOf(workspaceId?: string | null): Window {
  const id = workspaceId ?? activeDockviewWorkspace();
  const registry = id ? registries.get(id) : undefined;
  return registry?.mainWindow ?? window;
}

/** The window that owns `node`, or the owning workspace's main window. */
export function getWindow(
  node: Node | Event | null | undefined,
  workspaceId?: string | null,
): Window {
  if (node && typeof node === "object" && "ownerDocument" in node) {
    const view = (node as Node).ownerDocument?.defaultView;
    if (view) return view;
  }
  if (node && typeof node === "object" && "view" in node) {
    const view = (node as Event & { view?: Window | null }).view;
    if (view) return view;
  }
  return mainWindowOf(workspaceId);
}

/** Workspace that registered `dockId`; null for the shared main window. */
export function ownerOfDockId(
  dockId: string | null | undefined,
): string | null {
  if (!dockId) return null;
  const owner = owners.get(keyOf(dockId));
  return owner && owner !== MAIN_OWNER ? owner : null;
}

export function registeredDocuments(): Document[] {
  const docs: Document[] = [];
  for (const entry of windows.values()) {
    try {
      if (!entry.window.closed) docs.push(entry.window.document);
    } catch {
      // A window that has gone unscriptable is already leaving the table.
    }
  }
  return docs;
}

function pendingKey(popout: PopoutRef): string {
  return popout.group.api.id ?? popout.id;
}

function dockIdOf(popout: PopoutRef): string | null {
  const fromGroup = dockIdFromLocation(
    popout.group.api.location as { type: string; popoutUrl?: string } | undefined,
  );
  if (fromGroup) return fromGroup;
  try {
    return dockIdFromPopoutUrl(popout.window.location?.href);
  } catch {
    return null;
  }
}

function dropPending(popout: PopoutRef, registry: WorkspaceRegistry): void {
  const key = pendingKey(popout);
  const item = registry.pending.get(key);
  if (!item) return;
  registry.pending.delete(key);
  item.stop();
  notifyCount(registry.workspaceId);
}

/**
 * Returns true when the popout is registered, already registered, or cannot
 * be registered. False means the dock id is not on the group yet.
 */
function admitPopout(popout: PopoutRef, registry: WorkspaceRegistry): boolean {
  if (!scriptable(popout.window)) {
    dropPending(popout, registry);
    return true;
  }
  const dockId = dockIdOf(popout);
  if (!dockId) return false;
  dropPending(popout, registry);
  if (windows.has(dockId)) return true;
  admit(
    {
      dockId,
      window: popout.window,
      groupId: popout.group.api.id ?? popout.id,
      group: popout.group,
    },
    registry.workspaceId,
  );
  return true;
}

function watchUntilIdentified(popout: PopoutRef, registry: WorkspaceRegistry): void {
  const key = pendingKey(popout);
  if (registry.pending.has(key)) return;
  let stopLoad = () => {};
  try {
    const onLoad = () => {
      admitPopout(popout, registry);
    };
    popout.window.addEventListener("load", onLoad);
    stopLoad = () => {
      try {
        popout.window.removeEventListener("load", onLoad);
      } catch {
        // The window closed before the dock id arrived.
      }
    };
  } catch {
    // The load event is unreachable. The timer below is the other chance.
  }
  const timer = setTimeout(() => {
    admitPopout(popout, registry);
  }, 0);
  registry.pending.set(key, {
    stop: () => {
      clearTimeout(timer);
      stopLoad();
    },
  });
  notifyCount(registry.workspaceId);
}

function removePopout(popout: PopoutRef, registry: WorkspaceRegistry): void {
  dropPending(popout, registry);
  const dockId = scriptable(popout.window) ? dockIdOf(popout) : null;
  const entry =
    (dockId ? windows.get(dockId) : undefined) ??
    [...windows.values()].find(
      (item) => item.dockId !== null && item.window === popout.window,
    );
  if (entry?.dockId) dropEntry(entry);
}

/**
 * Register one workspace's windows. Sibling workspaces keep their bindings and
 * their open popouts: only this workspace's previous binding is released.
 */
export function bindWindowRegistry(
  api: PopoutApi,
  workspaceId: string,
  main: Window = window,
): () => void {
  registries.get(workspaceId)?.stop();
  admit({ dockId: null, window: main, groupId: null, group: null }, MAIN_OWNER);
  const registry: WorkspaceRegistry = {
    workspaceId,
    mainWindow: main,
    readPopouts:
      typeof api.getPopouts === "function" ? () => api.getPopouts?.() ?? [] : null,
    pending: new Map(),
    owned: new Set(),
    stop: () => {},
  };
  const addSub = api.onDidAddPopoutGroup((popout) => {
    if (!admitPopout(popout, registry)) watchUntilIdentified(popout, registry);
  });
  const removeSub = api.onDidRemovePopoutGroup((popout) => {
    removePopout(popout, registry);
  });
  const stop = () => {
    if (registries.get(workspaceId) !== registry) return;
    registries.delete(workspaceId);
    addSub.dispose();
    removeSub.dispose();
    for (const item of registry.pending.values()) item.stop();
    registry.pending.clear();
    for (const key of [...registry.owned]) {
      const entry = windows.get(key);
      if (entry) dropEntry(entry);
    }
    registry.owned.clear();
    notifyCount(workspaceId);
  };  registry.stop = stop;
  registries.set(workspaceId, registry);
  notifyCount(workspaceId);
  return stop;
}

/** Drop every window and every binding. Subscriptions stay in place. */
export function resetWindowsForTests(): void {
  for (const registry of [...registries.values()]) registry.stop();
  registries.clear();
  windows.clear();
  owners.clear();
}
