/**
 * Sanitize persisted Dockview layouts before `fromJSON`, stripping retired
 * panel components (such as the old `sessions` edge panel now owned by ShellRail).
 */

const RETIRED_COMPONENTS = new Set(["sessions"]);
const RETIRED_TAB_COMPONENTS = new Set(["browser", "knowledgeGraph"]);

interface SerializedPanel {
  id?: string;
  contentComponent?: string;
  component?: string;
  tabComponent?: string;
  view?: { tab?: { id?: string } };
}

interface SerializedGroup {
  id?: string;
  views?: string[];
  activeView?: string;
}

interface SerializedLayout {
  panels?: Record<string, SerializedPanel>;
  grid?: {
    root?: unknown;
    width?: number;
    height?: number;
    orientation?: string;
  };
  floatingGroups?: Array<{ data?: SerializedGroup }>;
  popoutGroups?: Array<{ data?: SerializedGroup }>;
  edgeGroups?: Record<string, SerializedGroup | undefined>;
  activeGroup?: string;
}

function isRetired(panel: SerializedPanel | undefined): boolean {
  if (!panel) return false;
  const comp = panel.contentComponent ?? panel.component;
  return typeof comp === "string" && RETIRED_COMPONENTS.has(comp);
}

function scrubGroup(group: SerializedGroup | undefined, dropped: Set<string>): boolean {
  if (!group || !Array.isArray(group.views)) return false;
  const kept = group.views.filter((id) => !dropped.has(id));
  if (kept.length !== group.views.length) {
    group.views = kept;
    if (group.activeView && dropped.has(group.activeView)) {
      group.activeView = kept[0];
    }
  }
  return kept.length === 0;
}

function scrubGridNode(node: unknown, dropped: Set<string>): void {
  if (!node || typeof node !== "object") return;
  const rec = node as { type?: string; data?: unknown };
  if (rec.type === "leaf" && rec.data && typeof rec.data === "object") {
    scrubGroup(rec.data as SerializedGroup, dropped);
    return;
  }
  if (rec.type === "branch" && Array.isArray(rec.data)) {
    for (const child of rec.data) scrubGridNode(child, dropped);
  }
}

/** Return a deep-cloned layout with all retired panels removed from every zone. */
export function dropRetiredPanels<T>(layout: T): T {
  if (!layout || typeof layout !== "object") return layout;
  const clone = JSON.parse(JSON.stringify(layout)) as SerializedLayout;
  const panels = clone.panels;
  if (!panels || typeof panels !== "object") return clone as unknown as T;

  const dropped = new Set<string>();
  for (const [id, spec] of Object.entries(panels)) {
    if (isRetired(spec)) {
      dropped.add(id);
      delete panels[id];
      continue;
    }
    if (spec?.tabComponent && RETIRED_TAB_COMPONENTS.has(spec.tabComponent)) {
      spec.tabComponent = "default";
    }
    if (spec?.view?.tab?.id && RETIRED_TAB_COMPONENTS.has(spec.view.tab.id)) {
      spec.view.tab.id = "default";
    }
  }
  if (dropped.size === 0) return clone as unknown as T;

  if (clone.grid?.root) scrubGridNode(clone.grid.root, dropped);
  if (Array.isArray(clone.floatingGroups)) {
    clone.floatingGroups = clone.floatingGroups.filter(
      (entry) => !scrubGroup(entry?.data, dropped),
    );
  }
  if (Array.isArray(clone.popoutGroups)) {
    clone.popoutGroups = clone.popoutGroups.filter(
      (entry) => !scrubGroup(entry?.data, dropped),
    );
  }
  if (clone.edgeGroups && typeof clone.edgeGroups === "object") {
    for (const [rail, group] of Object.entries(clone.edgeGroups)) {
      if (scrubGroup(group, dropped)) delete clone.edgeGroups[rail];
    }
  }
  return clone as unknown as T;
}
