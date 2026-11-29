import type { DockviewApi } from "dockview-react";

import { appsAvailable } from "../../lib/appsAvailability";
import { activeDockviewWorkspace, dockview, workspaceIdOfApi } from "./host";
import { edgeKinds, kindForComponent, type EdgeRail } from "./kinds";

const EDGE_OPTS: Record<
  EdgeRail,
  { id: string; initialSize: number; minimumSize: number }
> = {
  left: { id: "sidebar-left", initialSize: 280, minimumSize: 180 },
  right: { id: "sidebar-right", initialSize: 320, minimumSize: 20 },
  bottom: { id: "sidebar-bottom", initialSize: 200, minimumSize: 100 },
};

/** Sidetabs live on the right now; the left rail is a fixed shell rail. */
const REQUIRED_BY_RAIL: readonly (readonly [EdgeRail, string])[] = [
  ["right", "filetree"],
  ["bottom", "workspace-terminal"],
];

function liveApi(api?: DockviewApi | null): DockviewApi | null {
  return api ?? dockview();
}

function ensureEdge(api: DockviewApi, rail: EdgeRail): string {
  const existing = api.getEdgeGroup(rail);
  if (existing) return existing.id;
  return api.addEdgeGroup(rail, EDGE_OPTS[rail]).id;
}

/** Create the singleton edge panel for a kind when it is missing. */
export function ensureEdgePanel(component: string, api?: DockviewApi | null): void {
  const live = liveApi(api);
  const spec = kindForComponent(component);
  if (!live || !spec?.singletonId || spec.zone !== "edge" || !spec.rail) return;
  if (live.getPanel(spec.singletonId)) return;
  const referenceGroup = ensureEdge(live, spec.rail);
  live.addPanel({
    id: spec.singletonId,
    component: spec.component,
    title: spec.title ?? spec.component,
    tabComponent: spec.tabComponent,
    position: { referenceGroup },
  });
}

/** Show an edge panel, creating it when the rail lost it. */
export function revealEdgePanel(component: string): boolean {
  const live = dockview();
  if (!live) return false;
  ensureEdgePanel(component, live);
  const spec = kindForComponent(component);
  const panel = spec?.singletonId ? live.getPanel(spec.singletonId) : undefined;
  if (!panel) return false;
  panel.api.group?.api.expand?.();
  panel.api.setActive();
  return true;
}

export function ensureDefaultEdges(api?: DockviewApi | null): void {
  const live = liveApi(api);
  if (!live) return;
  if (!appsAvailable()) {
    live.getPanel("apps")?.api.close();
  }
  for (const kind of edgeKinds()) {
    if (kind.component === "apps" && !appsAvailable()) continue;
    ensureEdgePanel(kind.component, live);
  }
}

function hasRequiredRails(api: DockviewApi): boolean {
  if (appsAvailable() && !api.getPanel("apps")) return false;
  for (const required of Object.values(REQUIRED_BY_RAIL)) {
    if (!api.getPanel(required[1])) return false;
  }
  return true;
}

/** Only the active workspace may lose its layout; a kept-alive one is repaired in place. */
function mayClear(api: DockviewApi): boolean {
  const owner = workspaceIdOfApi(api);
  if (owner !== null) return owner === activeDockviewWorkspace();
  return activeDockviewWorkspace() === null;
}

/**
 * Repair a broken workspace chrome without throwing. Prefer re-adding missing
 * default panels; if an edge is empty and its required panel is gone, recreate
 * that edge; last resort is `clear()` plus the rails, active workspace only.
 */
export function recoverDefaultLayout(api?: DockviewApi | null): void {
  const live = liveApi(api);
  if (!live) return;
  try {
    ensureDefaultEdges(live);
    if (hasRequiredRails(live)) return;

    for (const [rail, required] of REQUIRED_BY_RAIL) {
      if (live.getPanel(required)) continue;
      try {
        if (live.getEdgeGroup(rail)) live.removeEdgeGroup(rail);
      } catch {
        // Recreate the edge below.
      }
    }
    ensureDefaultEdges(live);
    if (hasRequiredRails(live)) return;
    if (!mayClear(live)) return;

    live.clear();
    ensureDefaultEdges(live);
  } catch {
    if (!mayClear(live)) return;
    try {
      live.clear();
    } catch {
      // Ignore a second failure and still try to rebuild the rails.
    }
    ensureDefaultEdges(live);
  }
}
