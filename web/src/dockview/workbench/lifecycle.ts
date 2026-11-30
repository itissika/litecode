import type { DockviewApi } from "dockview-react";

import { noteLayoutSettled } from "../../lib/centreChat";
import { dropRetiredPanels } from "../config/layoutMigration";
import {
  applyStagedPopoutBounds,
  preparePopoutRestore,
  stagePopoutBounds,
} from "../config/popoutRestore";
import { bindTabDrag } from "../drag/bindTabDrag";
import { releaseOrphanRenderOverlays } from "../popout/orphanOverlay";
import { bindPopoutWindows } from "../popout/popoutChrome";
import { bindWindowActivity } from "./activity";
import { clearPendingOpens } from "./commands";
import { recoverDefaultLayout } from "./edges";
import { emitPanelRemoved, onPanelRemoved } from "./events";
import { bindDockview, activeDockviewWorkspace } from "./host";
import { clearLayoutRestoreGate, setLayoutFromJsonPending } from "./restoreGate";
import { bindWorkbenchKeys } from "./keys";
import { noteActiveGroup } from "./placement";
import { bindWindowRegistry, onDidRegisterWindow, registeredDocuments } from "./windows";

/**
 * Layout snapshots. The desktop host keeps one file per local workspace,
 * because a local workbench is served from an ephemeral port and browser
 * storage would miss it next launch. Everywhere else browser storage is stable.
 */
export interface LayoutStore {
  load: () => string | null;
  save: (payload: string) => void;
}

const LAYOUT_STORAGE_KEY = "litecode-dockview-layout-v2";

/** Bump when a persisted snapshot can no longer be trusted. Old files are rebuilt. */
export const LAYOUT_SCHEMA_VERSION = 5;

const POPOUT_RESTORE_MS = 5000;

/** Everything one workspace owns. Stopping it never touches a sibling. */
interface WorkspaceLifecycleController {
  workspaceId: string;
  api: DockviewApi;
  /** Suppress layout saves through popout restore as well. */
  suppressSave: boolean;
  stopShell?: () => void;
  flushSave?: () => void;
  stopListeners?: () => void;
  stopLayoutRepair?: () => void;
  /** rAF id for deferred noteLayoutSettled after restore/edges. */
  settleRaf?: number;
  popoutTimer?: ReturnType<typeof setTimeout>;
  restoreTimer?: ReturnType<typeof setTimeout>;
  /** Releases a pending popout restore for this workspace. */
  releaseRestore?: () => void;
}

const controllers = new Map<string, WorkspaceLifecycleController>();
/**
 * A host unmounts and remounts inside one commit under StrictMode, so the
 * queue is only dropped once that tick has passed without a remount.
 */
const evictions = new Map<string, ReturnType<typeof setTimeout>>();

function cancelEviction(workspaceId: string): void {
  const timer = evictions.get(workspaceId);
  if (timer === undefined) return;
  clearTimeout(timer);
  evictions.delete(workspaceId);
}

function scheduleEviction(workspaceId: string): void {
  cancelEviction(workspaceId);
  evictions.set(
    workspaceId,
    setTimeout(() => {
      evictions.delete(workspaceId);
      clearPendingOpens(workspaceId);
    }, 0),
  );
}

let sharedWindowShellRefs = 0;
let stopSharedWindowShell: (() => void) | null = null;

function acquireSharedWindowShell(): () => void {
  if (sharedWindowShellRefs === 0) {
    const stopChrome = bindPopoutWindows();
    const stopActivity = bindWindowActivity();
    const stopKeys = bindWorkbenchKeys();
    stopSharedWindowShell = () => {
      stopChrome();
      stopActivity();
      stopKeys();
    };
  }
  sharedWindowShellRefs += 1;
  let released = false;
  return () => {
    if (released) return;
    released = true;
    sharedWindowShellRefs = Math.max(0, sharedWindowShellRefs - 1);
    if (sharedWindowShellRefs === 0 && stopSharedWindowShell) {
      const stop = stopSharedWindowShell;
      stopSharedWindowShell = null;
      stop();
    }
  };
}

function startWindowShell(api: DockviewApi, workspaceId: string): () => void {
  const stopRegistry = bindWindowRegistry(api, workspaceId);
  const releaseShared = acquireSharedWindowShell();
  const stopDrag = bindTabDrag(api, workspaceId);
  const moveSub = api.onDidMovePanel(() => {
    releaseOrphanRenderOverlays(registeredDocuments());
  });
  return () => {
    stopRegistry();
    releaseShared();
    stopDrag();
    moveSub.dispose();
  };
}

/** Desktop host keeps one layout per workspace; the browser keys storage. */
export function layoutStore(workspaceId: string): LayoutStore {
  const host = window.litecode;
  if (
    typeof host?.loadLayout === "function" &&
    typeof host?.saveLayout === "function" &&
    host.getSessionMode?.() === "local"
  ) {
    const load = host.loadLayout as unknown as (id?: string) => string | null;
    const save = host.saveLayout as unknown as (payload: string, id?: string) => void;
    return {
      load: () => load.call(host, workspaceId) ?? null,
      save: (payload) => save.call(host, payload, workspaceId),
    };
  }
  const key = `${LAYOUT_STORAGE_KEY}:${workspaceId}`;
  return {
    load: () => localStorage.getItem(key),
    save: (payload) => {
      localStorage.setItem(key, payload);
    },
  };
}

function cancelScheduledSettle(controller: WorkspaceLifecycleController): void {
  if (controller.settleRaf === undefined) return;
  cancelAnimationFrame(controller.settleRaf);
  controller.settleRaf = undefined;
}

/**
 * Edges/fromJSON can leave center groups at 0x0 until the next paint.
 * Defer centreChat until after that frame, and keep the restore gate closed
 * so openPanel cannot addGroup beside a zero-size host.
 */
function scheduleLayoutSettled(controller: WorkspaceLifecycleController): void {
  cancelScheduledSettle(controller);
  controller.settleRaf = requestAnimationFrame(() => {
    controller.settleRaf = undefined;
    // A background workspace still releases its own gate; only the active one
    // drives the (page-global) centre chat decision.
    setLayoutFromJsonPending(false, controller.workspaceId);
    if (activeDockviewWorkspace() !== controller.workspaceId) return;
    noteLayoutSettled(controller.workspaceId);
  });
}

function finishChromeAndSettle(controller: WorkspaceLifecycleController): void {
  setLayoutFromJsonPending(true, controller.workspaceId);
  recoverDefaultLayout(controller.api);
  scheduleLayoutSettled(controller);
}

/**
 * Stop one controller: listeners, timers and popouts. Queued opens survive,
 * because startWorkbench replaces a controller on every (re)mount.
 */
function teardownController(workspaceId: string): void {
  const controller = controllers.get(workspaceId);
  if (!controller) return;
  controllers.delete(workspaceId);
  cancelScheduledSettle(controller);
  controller.releaseRestore?.();
  controller.releaseRestore = undefined;
  if (controller.popoutTimer !== undefined) clearTimeout(controller.popoutTimer);
  controller.popoutTimer = undefined;
  if (controller.restoreTimer !== undefined) clearTimeout(controller.restoreTimer);
  controller.restoreTimer = undefined;
  controller.stopShell?.();
  controller.stopShell = undefined;
  controller.flushSave?.();
  controller.flushSave = undefined;
  controller.stopListeners?.();
  controller.stopListeners = undefined;
  controller.stopLayoutRepair?.();
  controller.stopLayoutRepair = undefined;
  controller.suppressSave = false;
}

/** Stop one workspace for good. Other workspaces keep their slots and popouts. */
export function stopWorkbench(workspaceId: string): void {
  scheduleEviction(workspaceId);
  teardownController(workspaceId);
  // Unbind before the gate release: a flush with no dock keeps the queue.
  bindDockview(null, workspaceId);
  clearLayoutRestoreGate(workspaceId);
}

/**
 * Own layout restore, popout reopening, and layout saves for one workspace.
 * Safe to call once per Dockview instance.
 */
export function startWorkbench(api: DockviewApi, workspaceId: string): void {
  cancelEviction(workspaceId);
  const existing = controllers.get(workspaceId);
  if (existing?.api === api) {
    bindDockview(api, workspaceId);
    return;
  }
  teardownController(workspaceId);
  bindDockview(api, workspaceId);
  const controller: WorkspaceLifecycleController = {
    workspaceId,
    api,
    suppressSave: false,
  };
  controllers.set(workspaceId, controller);
  controller.stopShell = startWindowShell(api, workspaceId);
  controller.stopLayoutRepair = onPanelRemoved((event) => {
    if (event.workspaceId && event.workspaceId !== workspaceId) return;
    if (event.component !== "agent") return;
    queueMicrotask(() => recoverDefaultLayout(controller.api));
  });

  const removeSub = api.onDidRemovePanel((panel) => {
    emitPanelRemoved({
      id: panel.id,
      component: panel.api.component,
      workspaceId,
    });
  });
  const activeSubs: { dispose(): void }[] = [];
  if (typeof api.onDidActiveGroupChange === "function") {
    activeSubs.push(
      api.onDidActiveGroupChange((group) => {
        noteActiveGroup(
          group as unknown as Parameters<typeof noteActiveGroup>[0],
          workspaceId,
        );
      }),
    );
  }
  noteActiveGroup(
    api.activeGroup as unknown as Parameters<typeof noteActiveGroup>[0],
    workspaceId,
  );

  const store = layoutStore(workspaceId);
  const saved = store.load();
  if (saved) {
    try {
      const parsed = JSON.parse(saved) as { schemaVersion?: number; layout?: unknown };
      if (!parsed || parsed.schemaVersion !== LAYOUT_SCHEMA_VERSION) {
        finishChromeAndSettle(controller);
      } else {
        const sanitized = dropRetiredPanels(parsed.layout);
        const prepared = preparePopoutRestore(sanitized, {
          x: window.screenX,
          y: window.screenY,
        });
        const data = prepared.layout;
        stagePopoutBounds(prepared.bounds);
        const restoredGroups = (data as { popoutGroups?: unknown }).popoutGroups;
        let waiting = Array.isArray(restoredGroups) ? restoredGroups.length : 0;
        setLayoutFromJsonPending(true, workspaceId);
        controller.suppressSave = true;
        const popoutWatch: { dispose(): void }[] = [];
        const releasePopouts = () => {
          if (controller.popoutTimer !== undefined) clearTimeout(controller.popoutTimer);
          controller.popoutTimer = undefined;
          controller.releaseRestore = undefined;
          for (const sub of popoutWatch.splice(0)) sub.dispose();
          stagePopoutBounds(new Map());
          controller.suppressSave = false;
          setLayoutFromJsonPending(false, workspaceId);
        };
        controller.releaseRestore = releasePopouts;
        const markSettled = () => {
          waiting -= 1;
          if (waiting <= 0) releasePopouts();
        };
        if (waiting > 0) {
          popoutWatch.push(
            {
              dispose: onDidRegisterWindow((entry) => {
                if (!entry.dockId) return;
                if (applyStagedPopoutBounds(entry.window, entry.dockId)) markSettled();
              }),
            },
            api.onDidOpenPopoutWindowFail(() => {
              markSettled();
            }),
          );
          controller.popoutTimer = setTimeout(releasePopouts, POPOUT_RESTORE_MS);
        }
        const disposable = api.onDidLayoutFromJSON(() => {
          if (controller.restoreTimer !== undefined) clearTimeout(controller.restoreTimer);
          controller.restoreTimer = undefined;
          disposable.dispose();
          // Keep restoreGate closed until scheduleLayoutSettled's rAF so
          // centreChat/openPanel cannot race zero-size groups. Save stays
          // suppressed until popouts settle.
          finishChromeAndSettle(controller);
          if (waiting <= 0) controller.suppressSave = false;
        });
        api.fromJSON(data as never);
        controller.restoreTimer = setTimeout(() => {
          if (!controller.suppressSave) return;
          disposable.dispose();
          finishChromeAndSettle(controller);
          if (waiting <= 0) controller.suppressSave = false;
        }, 2000);
      }
    } catch {
      controller.suppressSave = false;
      finishChromeAndSettle(controller);
    }
  } else {
    finishChromeAndSettle(controller);
    // A fresh workspace opens on Apps; a restored layout keeps its own active
    // tab and only gets the rail added inert by recoverDefaultLayout.
    api.getPanel("apps")?.api.setActive();
  }

  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  const writeSnapshot = () => {
    if (controller.suppressSave) return;
    try {
      store.save(
        JSON.stringify({
          schemaVersion: LAYOUT_SCHEMA_VERSION,
          layout: api.toJSON(),
        }),
      );
    } catch {
      // Ignore storage quota or detached api errors during teardown.
    }
  };
  controller.flushSave = () => {
    if (saveTimer === undefined) return;
    clearTimeout(saveTimer);
    saveTimer = undefined;
    writeSnapshot();
  };
  const layoutSub = api.onDidLayoutChange(() => {
    if (controller.suppressSave) return;
    if (saveTimer !== undefined) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      saveTimer = undefined;
      writeSnapshot();
    }, 500);
  });
  controller.stopListeners = () => {
    removeSub.dispose();
    for (const sub of activeSubs) sub.dispose();
    layoutSub.dispose();
    if (saveTimer !== undefined) {
      clearTimeout(saveTimer);
      saveTimer = undefined;
    }
  };
}
