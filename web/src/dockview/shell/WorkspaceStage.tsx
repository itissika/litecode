import { useEffect, useMemo } from "react";
import { DockviewReact } from "dockview-react";
import { FolderSimple, Plus } from "@phosphor-icons/react";
import type { DockviewTheme } from "dockview";

import { addWorkspaceViaPicker } from "../../components/WorkspaceList";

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

/** Zero mounted workspaces: one CTA, never a fake workspace dock. */
function EmptyWorkspaceStage() {
  const loading = useWorkspaceStore((s) => s.loading);
  const error = useWorkspaceStore((s) => s.error);
  return (
    <div
      className="flex h-full w-full items-center justify-center p-6"
      data-testid="workspace-empty-state"
    >
      <div className="w-[min(420px,100%)] rounded-xl border border-(--_dk-line) bg-(--_dk-overlay) px-6 py-8 text-center">
        <FolderSimple
          size={28}
          weight="duotone"
          className="mx-auto text-(--_dk-text-muted)"
        />
        <h2 className="mt-3 text-[13px] font-semibold text-(--_dk-text-primary)">
          尚未添加工作区 / No Workspace Open
        </h2>
        <p className="mt-1 text-[11px] text-(--_dk-text-secondary)">
          添加一个本地目录即可开始 / Add a folder to start a session.
        </p>
        <button
          type="button"
          disabled={loading}
          onClick={() => void addWorkspaceViaPicker()}
          className="mt-4 inline-flex items-center gap-1.5 rounded-md border border-(--_dk-accent-hover) px-3 py-1.5 text-[12px] font-medium text-(--_dk-text-primary) transition-colors hover:bg-(--_dk-ix-bg-hover) disabled:opacity-60"
        >
          <Plus size={13} weight="bold" />
          添加工作区 / Add Workspace
        </button>
        {error && (
          <p className="mt-2 text-[10px] text-(--_dk-ix-danger-fg)">{error}</p>
        )}
      </div>
    </div>
  );
}

/**
 * The stage owns one keep-alive dock per live workspace: tier 0 paints, tier 1
 * stays mounted but hidden, tier 2 is not rendered at all.
 */
export function WorkspaceStage({ theme }: { theme: DockviewTheme }) {
  const activeWorkspaceId = useWorkspaceStore((s) => s.activeWorkspaceId);
  const booted = useWorkspaceStore((s) => s.booted);
  const liveIds = useWorkbenchTierStore((s) => s.liveIds);
  const tiers = useWorkbenchTierStore((s) => s.tiers);
  // No active mount (0-mount or cold rows only): never a ghost "default" dock.
  const emptyRoster = booted && activeWorkspaceId === null;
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
    if (emptyRoster) return;
    setActiveDockviewWorkspace(effectiveActiveId);
    useWorkbenchTierStore.getState().touch(effectiveActiveId);
  }, [effectiveActiveId, emptyRoster]);

  const mountedIds = useMemo(() => {
    if (emptyRoster) return [];
    const live = realActiveId
      ? liveIds.filter((id) => id !== FALLBACK_WORKSPACE_ID)
      : liveIds;
    if (live.includes(effectiveActiveId)) return live;
    return [effectiveActiveId, ...live];
  }, [liveIds, effectiveActiveId, realActiveId, emptyRoster]);

  if (emptyRoster) return <EmptyWorkspaceStage />;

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
