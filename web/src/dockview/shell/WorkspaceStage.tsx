import { useEffect, useMemo, useRef } from "react";
import { DockviewReact } from "dockview-react";
import type { DockviewTheme } from "dockview";

import { panelComponents, tabComponents } from "../config/registry";
import { keyboardKeymap } from "../config/keymap";
import { useDockviewConfig } from "../hooks/useDockviewConfig";
import { BrowserHeaderAction } from "./BrowserHeaderAction";
import { WelcomeWatermark } from "../watermark/WelcomeWatermark";
import { recoverDefaultLayout } from "../workbench/edges";
import { stopWorkbench } from "../workbench/lifecycle";
import { onPopoutCountChange } from "../workbench/windows";
import type { WorkbenchTier } from "../../stores/workbenchTierStore";
import { useWorkbenchTierStore } from "../../stores/workbenchTierStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { WorkspaceVisibilityProvider } from "../../lib/panelVisibility";
import { DOCKVIEW_CLASS } from "../../theme/dockview/adapter";

interface HostProps {
  workspaceId: string;
  visible: boolean;
  tier: WorkbenchTier;
  theme: DockviewTheme;
}

/** One workspace's dock. Mounting starts its lifecycle, unmounting stops it. */
function WorkspaceDockviewHost({ workspaceId, visible, tier, theme }: HostProps) {
  const { apiRef, onReady, onWillDrop, getTabContextMenuItems } = useDockviewConfig(workspaceId);
  const hostRef = useRef<HTMLDivElement>(null);
  const wasVisibleRef = useRef(visible);

  // Tier 2 eviction is the only unmount path: the layout stays on disk.
  useEffect(() => () => stopWorkbench(workspaceId), [workspaceId]);

  useEffect(() => {
    const becameVisible = visible && !wasVisibleRef.current;
    wasVisibleRef.current = visible;
    if (!becameVisible) return;
    const raf = requestAnimationFrame(() => {
      const api = apiRef.current;
      const el = hostRef.current;
      if (!api || !el) return;
      if (el.clientWidth > 0 && el.clientHeight > 0) {
        api.layout(el.clientWidth, el.clientHeight);
      }
      recoverDefaultLayout(api);
    });
    return () => cancelAnimationFrame(raf);
  }, [apiRef, visible]);

  return (
    <WorkspaceVisibilityProvider visible={visible} workspaceId={workspaceId}>
      {/* Layout-preserving hide: `display: none` measures 0x0 and leaves the
          grid collapsed when the workspace comes back. */}
      <div
        ref={hostRef}
        className="absolute inset-0"
        data-workspace={workspaceId}
        data-tier={tier}
        data-workspace-hidden={visible ? undefined : "true"}
        style={visible ? undefined : { visibility: "hidden", opacity: 0, pointerEvents: "none" }}
        inert={!visible || undefined}
        aria-hidden={!visible || undefined}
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
 * stays mounted but hidden, tier 2 is not rendered at all. Before bootstrap
 * settles there is no workspace at all, so no dock is mounted either.
 */
export function WorkspaceStage({ theme }: { theme: DockviewTheme }) {
  const activeWorkspaceId = useWorkspaceStore((s) => s.activeWorkspaceId);
  const booted = useWorkspaceStore((s) => s.booted);
  const liveIds = useWorkbenchTierStore((s) => s.liveIds);
  const tiers = useWorkbenchTierStore((s) => s.tiers);
  const activeId = booted ? activeWorkspaceId : null;

  useEffect(
    () =>
      onPopoutCountChange((wsId, count) => {
        useWorkbenchTierStore.getState().setPopoutCount(wsId, count);
      }),
    [],
  );

  useEffect(() => {
    if (!activeId) return;
    // Routing follows the workspace store (it publishes on every switch).
    useWorkbenchTierStore.getState().touch(activeId);
  }, [activeId]);

  const mountedIds = useMemo(() => {
    if (!activeId) return [];
    if (liveIds.includes(activeId)) return liveIds;
    return [...liveIds, activeId];
  }, [liveIds, activeId]);

  if (!activeId) return <div className="relative h-full w-full overflow-hidden" />;

  return (
    <div className="relative h-full w-full overflow-hidden">
      {mountedIds.map((wsId) => (
        <WorkspaceDockviewHost
          key={wsId}
          workspaceId={wsId}
          visible={wsId === activeId}
          tier={tiers[wsId] ?? 0}
          theme={theme}
        />
      ))}
    </div>
  );
}
