import type { DockviewApi, DockviewGroupPanel } from "dockview-react";

import { dockview, activeDockviewWorkspace, workspaceIdOfApi } from "./host";
import { kindForComponent, type CenterPlacement } from "./kinds";
import { groupRole, isUsableCenter } from "./model";
import { groupId, normalizeGroup, readGroup, type GroupLike } from "./readGroup";
import { getWindows, ownerOfDockId } from "./windows";

/** Recent main-center groups per workspace; a sibling's ids never leak in. */
const recentByWorkspace = new Map<string, string[]>();

/** Pre-workspace callers (unit harnesses) share the empty key. */
const NO_WORKSPACE = "";

function recentOf(workspaceId?: string | null): string[] {
  const key = workspaceId ?? activeDockviewWorkspace() ?? NO_WORKSPACE;
  let recent = recentByWorkspace.get(key);
  if (!recent) {
    recent = [];
    recentByWorkspace.set(key, recent);
  }
  return recent;
}

export function noteActiveGroup(
  group: GroupLike | undefined,
  workspaceId?: string,
): void {
  if (!group) return;
  const facts = readGroup(group);
  if (groupRole(facts) !== "main-center" || !facts.id) return;
  const recent = recentOf(workspaceId);
  const next = recent.filter((id) => id !== facts.id);
  next.push(facts.id);
  recent.splice(0, recent.length, ...next.slice(-12));
}

export function resetPlacementForTests(): void {
  recentByWorkspace.clear();
}

function liveApi(api?: DockviewApi | null): DockviewApi | null {
  return api ?? dockview();
}

function groupsOf(api: DockviewApi): GroupLike[] {
  return api.groups as unknown as GroupLike[];
}

function usableMainGroups(api: DockviewApi): GroupLike[] {
  return groupsOf(api).filter((group) => {
    const facts = readGroup(group);
    return groupRole(facts) === "main-center" && isUsableCenter(facts);
  });
}

/** Main-center groups including ones still at 0×0 before the first layout pass. */
function anyMainCenterGroups(api: DockviewApi): GroupLike[] {
  return groupsOf(api).filter((group) => groupRole(readGroup(group)) === "main-center");
}

function anchors(api: DockviewApi): GroupLike[] {
  return groupsOf(api).filter(
    (group) => groupRole(readGroup(group)) === "popout-anchor",
  );
}

function hasAgent(group: GroupLike): boolean {
  return (group.panels ?? []).some((panel) => {
    const spec = kindForComponent(panel.api.component);
    return spec?.placement === "agent";
  });
}

function hasDocument(group: GroupLike): boolean {
  return (group.panels ?? []).some((panel) => {
    const spec = kindForComponent(panel.api.component);
    return spec?.placement === "document";
  });
}

function pickMain(
  candidates: GroupLike[],
  active: GroupLike | undefined,
): DockviewGroupPanel | null {
  if (candidates.length === 0) return null;
  if (active && candidates.some((group) => groupId(group) === groupId(active))) {
    return active as unknown as DockviewGroupPanel;
  }
  return candidates[0] as unknown as DockviewGroupPanel;
}

/** Most recently active candidate, else the first one Dockview reports. */
function pickRecent(
  candidates: GroupLike[],
  workspaceId?: string | null,
): GroupLike | null {
  const recent = recentOf(workspaceId);
  for (let index = recent.length - 1; index >= 0; index -= 1) {
    const id = recent[index];
    if (!id) continue;
    const match = candidates.find((group) => groupId(group) === id);
    if (match) return match;
  }
  return candidates[0] ?? null;
}

/**
 * A main-center group to host a new panel.
 *
 * Prefer an already-measured center, then any main-center (even 0×0 right
 * after fromJSON), then a revealed popout anchor. Never `addGroup` beside a
 * zero-size center/anchor: that races the layout pass and leaves NEW in a
 * side strip instead of the real center. `addGroup()` only when the grid
 * has no center host left (watermark-only).
 */
export function ensureMainCenterGroup(api?: DockviewApi | null): DockviewGroupPanel | null {
  const live = liveApi(api);
  if (!live) return null;
  const active = live.activeGroup as unknown as GroupLike | undefined;

  const usable = pickMain(usableMainGroups(live), active);
  if (usable) return usable;

  const pending = pickMain(anyMainCenterGroups(live), active);
  if (pending) return pending;

  const anchor = anchors(live)[0];
  if (anchor?.api.setVisible) {
    anchor.api.setVisible(true);
    // Dockview restores cached size on show; size may still read 0 until
    // paint. Hosting on the anchor avoids splitting NEW off-center.
    return anchor as unknown as DockviewGroupPanel;
  }
  return normalizeGroup(live.addGroup() as unknown as GroupLike);
}

export interface PanelPlace {
  group: DockviewGroupPanel;
  position: { referenceGroup: string; direction?: "right" };
}

function placeOn(group: GroupLike, direction?: "right"): PanelPlace {
  const id = groupId(group);
  return {
    group: group as unknown as DockviewGroupPanel,
    position: direction ? { referenceGroup: id, direction } : { referenceGroup: id },
  };
}

function besidePlace(
  api: DockviewApi,
  workspaceId?: string | null,
): PanelPlace | null {
  const usable = usableMainGroups(api);
  const active = api.activeGroup as unknown as GroupLike | undefined;
  const source =
    active && usable.some((group) => groupId(group) === groupId(active))
      ? active
      : undefined;
  const others = usable.filter((group) => groupId(group) !== (source ? groupId(source) : ""));
  if (others.length === 0) {
    if (source) return placeOn(source, "right");
    const created = ensureMainCenterGroup(api);
    if (!created) return null;
    return placeOn(created as unknown as GroupLike);
  }
  if (others.length === 1) return placeOn(others[0]!);
  const otherIds = new Set(others.map((group) => groupId(group)));
  let chosen = others[others.length - 1]!;
  const recent = recentOf(workspaceId);
  for (let index = recent.length - 1; index >= 0; index -= 1) {
    const id = recent[index];
    if (id && otherIds.has(id) && id !== (source ? groupId(source) : undefined)) {
      const match = others.find((group) => groupId(group) === id);
      if (match) chosen = match;
      break;
    }
  }
  return placeOn(chosen);
}

function documentPlace(
  api: DockviewApi,
  workspaceId?: string | null,
): PanelPlace | null {
  const usable = usableMainGroups(api);
  const active = api.activeGroup as unknown as GroupLike | undefined;
  if (
    active &&
    usable.some((group) => groupId(group) === groupId(active)) &&
    !hasAgent(active)
  ) {
    return placeOn(active);
  }
  const editorGroup = pickRecent(
    usable.filter((group) => !hasAgent(group) && hasDocument(group)),
    workspaceId,
  );
  if (editorGroup) return placeOn(editorGroup);
  const agentGroup = pickRecent(
    usable.filter((group) => hasAgent(group)),
    workspaceId,
  );
  if (agentGroup) return placeOn(agentGroup, "right");
  const created = ensureMainCenterGroup(api);
  if (!created) return null;
  return placeOn(created as unknown as GroupLike);
}

function agentPlace(
  api: DockviewApi,
  workspaceId?: string | null,
): PanelPlace | null {
  const usable = usableMainGroups(api);
  const active = api.activeGroup as unknown as GroupLike | undefined;
  // A zero-size group is not a host, even if it still carries an agent panel
  // from a restore pass. Prefer the group the user is actually looking at.
  if (
    active &&
    usable.some((group) => groupId(group) === groupId(active)) &&
    hasAgent(active)
  ) {
    return placeOn(active);
  }
  const agentGroups = usable.filter((group) => hasAgent(group));
  const agentGroup = pickRecent(agentGroups, workspaceId);
  if (agentGroup) return placeOn(agentGroup);
  const created = ensureMainCenterGroup(api);
  if (!created) return null;
  return placeOn(created as unknown as GroupLike);
}

/**
 * The popout window the user is working in hosts its own opens: a file link,
 * a symbol, a new session that needs a panel lands in that window as a new
 * tab, not in the main window behind it. An edge is never a popout, so this
 * only ever sees a center group.
 */
function originPlace(
  dockId: string | null | undefined,
  targetWorkspaceId?: string | null,
): PanelPlace | null {
  if (!dockId) return null;
  const owner = ownerOfDockId(dockId);
  // A popout belongs to one workspace: never host another workspace's panel.
  if (owner === null) return null;
  if (targetWorkspaceId != null && owner !== targetWorkspaceId) return null;
  const entry = getWindows().find((item) => item.dockId === dockId);
  const group = entry?.group;
  if (!group) return null;
  const facts = readGroup(group);
  if (groupRole(facts) !== "popout-center" || !isUsableCenter(facts)) return null;
  if (!facts.id) return null;
  return placeOn(group);
}

export function placementFor(
  component: string,
  api?: DockviewApi | null,
  preferredGroupId?: string,
  originDockId?: string | null,
  workspaceId?: string,
): PanelPlace | null {
  const live = liveApi(api);
  if (!live) return null;
  const wsId = workspaceId ?? workspaceIdOfApi(live) ?? activeDockviewWorkspace();
  const origin = originPlace(originDockId, wsId);
  if (origin) return origin;
  const spec = kindForComponent(component);
  const placement: CenterPlacement = spec?.placement ?? "document";
  if (preferredGroupId && placement === "document") {
    const preferred = usableMainGroups(live).find(
      (group) => groupId(group) === preferredGroupId && !hasAgent(group),
    );
    if (preferred) return placeOn(preferred);
  }
  if (placement === "agent") return agentPlace(live, wsId);
  if (placement === "beside") return besidePlace(live, wsId);
  return documentPlace(live, wsId);
}
