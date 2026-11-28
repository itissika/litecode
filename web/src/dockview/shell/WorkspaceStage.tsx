import { useEffect, useMemo } from "react";
import { DockviewReact } from "dockview-react";
import type { DockviewTheme } from "dockview";

import { panelComponents, tabComponents } from "../config/registry";
import { keyboardKeymap } from "../config/keymap";
import { useDockviewConfig } from "../hooks/useDockviewConfig";
import { BrowserHeaderAction } from "./BrowserHeaderAction";
import { WelcomeWatermark } from "../watermark/WelcomeWatermark";
import { setActiveDockviewWorkspace } from "../workbench/host";
import { stopWorkbench } from "../workbench/lifecycle";
import { onPopoutCountChange } from "../workbench/windows";
import type { WorkbenchTier } from "../../stores/workbenchTierStore";
import { useWorkbenchTierStore } from "../../stores/workbenchTierStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { WorkspaceVisibilityProvider } from "../../lib/panelVisibility";
import { DOCKVIEW_CLASS } from "../../theme/dockview/adapter";

/** Single-workspace / pre-hello fallback: the legacy unscoped dock. */
export const FALLBACK_WORKSPACE_ID = "default";

interface HostProps {
  workspaceId: string;
  visible: boolean;
  tier: WorkbenchTier;
  theme: DockviewTheme;
}

/** One workspace's dock. Mounting starts its lifecycle, unmounting stops it. */
function WorkspaceDockviewHost({ workspaceId, visible, tier, theme }: HostProps) {
  const { onReady, onWillDrop, getTabContextMenuItems } = useDockviewConfig(workspaceId);

  // Tier 2 eviction is the only unmount path: the layout stays on disk.
  useEffect(() => () => stopWorkbench(workspaceId), [workspaceId]);

  return (
    <WorkspaceVisibilityProvider visible={visible} workspaceId={workspaceId}>
      <div
        className="absolute inset-0"
        data-workspace={workspaceId}
        data-tier={tier}
        style={{ display: visible ? "block" : "none" }}
      >
        <DockviewReact
          components={panelComponents}
          tabComponents={tabComponents}
          watermarkComponent={WelcomeWatermark}
          onReady={onReady}
          className={DOCKVIEW_CLASS}
          theme={theme}
          keyboardNavigation={{ keymap: keyboardKeymap }}
          onWillDrop={onWillDrop}
          getTabContextMenuItems={getTabContextMenuItems}
          rightHeaderActionsComponent={BrowserHeaderAction}
          getTabGroupChipContextMenuItems={() => ["rename", "colorPicker"]}
          defaultRenderer="always"
        />
      </div>
    </WorkspaceVisibilityProvider>
  );
}

/**
 * The stage owns one keep-alive dock per live workspace: tier 0 paints, tier 1
 * stays mounted but hidden, tier 2 is not rendered at all.
 */
export function WorkspaceStage({ theme }: { theme: DockviewTheme }) {
  const activeWorkspaceId = useWorkspaceStore((s) => s.activeWorkspaceId);
  const liveIds = useWorkbenchTierStore((s) => s.liveIds);
  const tiers = useWorkbenchTierStore((s) => s.tiers);
  const effectiveActiveId = activeWorkspaceId || FALLBACK_WORKSPACE_ID;
  const realActiveId =
    activeWorkspaceId && activeWorkspaceId !== FALLBACK_WORKSPACE_ID
      ? activeWorkspaceId
      : null;

  useEffect(
    () =>
      onPopoutCountChange((wsId, count) => {
        useWorkbenchTierStore.getState().setPopoutCount(wsId, count);
      }),
    [],
  );

  useEffect(() => {
    setActiveDockviewWorkspace(effectiveActiveId);
    useWorkbenchTierStore.getState().touch(effectiveActiveId);
  }, [effectiveActiveId]);

  const mountedIds = useMemo(() => {
    const live = realActiveId
      ? liveIds.filter((id) => id !== FALLBACK_WORKSPACE_ID)
      : liveIds;
    if (live.includes(effectiveActiveId)) return live;
    return [effectiveActiveId, ...live];
  }, [liveIds, effectiveActiveId, realActiveId]);

  return (
    <div className="relative h-full w-full overflow-hidden">
      {mountedIds.map((wsId) => (
        <WorkspaceDockviewHost
          key={wsId}
          workspaceId={wsId}
          visible={wsId === effectiveActiveId}
          tier={tiers[wsId] ?? 0}
          theme={theme}
        />
      ))}
    </div>
  );
}
