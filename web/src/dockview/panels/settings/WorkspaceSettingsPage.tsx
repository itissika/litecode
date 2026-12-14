import { useTranslation } from "react-i18next";
import {
  ArrowsClockwise,
  CircleNotch,
  WarningCircle,
} from "@phosphor-icons/react";

import { useSettingsStore } from "../../../stores/settingsStore";
import { useWorkspaceStore } from "../../../stores/workspaceStore";
import { ErrorBoundary } from "../../../components/ErrorBoundary";
import { SettingsSkeleton } from "../../../components/ui/Skeleton";
import { FilesSection } from "./FilesSection";
import { McpServersSection } from "./McpServersSection";
import { RoleModelsCard } from "./RoleModelsCard";
import { ExtensionsSection } from "./ExtensionsSection";
import { EnginesSection } from "./engines/EnginesSection";
import { useSettingsSaveBlocked } from "./shared";
import { pathBasename } from "./scope";

/**
 * One consolidated page per workspace: everything that lives in that
 * workspace's `.litecode` layer on a single screen. No cross-workspace reads —
 * every card takes the id it writes.
 */
export function WorkspaceSettingsPage({
  workspaceId,
}: {
  workspaceId: string;
}) {
  const { t } = useTranslation();
  const row = useWorkspaceStore(
    (s) => s.workspaces.find((w) => w.workspace_id === workspaceId) ?? null,
  );
  const mounting = useSettingsStore((s) => s.mountingWorkspaceId === workspaceId);
  // A failed mount / failed load lands here, not in the global `loadError`:
  // without it the page would sit on a skeleton forever.
  const bucketError = useSettingsStore(
    (s) => s.byWorkspace[workspaceId]?.error ?? null,
  );
  const openWorkspaceSettings = useSettingsStore(
    (s) => s.openWorkspaceSettings,
  );
  // Same per-workspace gate the store applies to saves.
  const saveBlocked = useSettingsSaveBlocked(workspaceId);
  const label = row ? row.display_name?.trim() || pathBasename(row.root) : workspaceId;

  const header = (
    <div className="settings-workspace-head">
      <div className="min-w-0">
        <h2 className="settings-workspace-title">{label}</h2>
        {row?.root ? (
          <p className="settings-workspace-path font-mono" title={row.root}>
            {row.root}
          </p>
        ) : null}
      </div>
    </div>
  );

  if (mounting) {
    return (
      <div className="flex h-full flex-col">
        {header}
        <div className="settings-workspace-body">
          <div
            className="settings-workspace-mounting"
            role="status"
            aria-live="polite"
          >
            <CircleNotch size={16} className="animate-spin" aria-hidden />
            <span>{t("settings.workspace.mounting")}</span>
          </div>
        </div>
      </div>
    );
  }

  if (!row) {
    return (
      <div className="flex h-full flex-col">
        {header}
        <div className="settings-workspace-body">
          <p className="text-sm text-(--_dk-text-muted)">
            {t("settings.workspace.missing")}
          </p>
        </div>
      </div>
    );
  }

  // Mount or load failed: show it with a retry, never a silent skeleton.
  if (bucketError) {
    return (
      <div className="flex h-full flex-col">
        {header}
        <div className="settings-workspace-body">
          <div
            className="settings-card space-y-3 p-4"
            role="alert"
            data-testid="workspace-error"
          >
            <p className="flex items-start gap-1.5 text-sm text-(--_dk-red-500)">
              <WarningCircle size={14} weight="fill" aria-hidden />
              <span className="min-w-0 break-words">{bucketError}</span>
            </p>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void openWorkspaceSettings(workspaceId)}
            >
              <ArrowsClockwise size={14} />
              {t("common.retry")}
            </button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col">
      {header}
      {/* The dialog's banner covers only the Global block; this page owns its
          own lock note so a busy Workspace A never blocks Workspace B. */}
      {saveBlocked ? (
        <div className="settings-workspace-lock" role="note">
          <WarningCircle size={14} weight="fill" aria-hidden />
          <span>{t("settings.workspace.turnLock")}</span>
        </div>
      ) : null}
      <div className="settings-workspace-body">
        {row.mounted ? (
          <div className="space-y-5">
            <ErrorBoundary label="Engines" resetKey={workspaceId} compact>
              <EnginesSection workspaceId={workspaceId} embedded />
            </ErrorBoundary>
            <ErrorBoundary label="Files" resetKey={workspaceId} compact>
              <FilesSection workspaceId={workspaceId} embedded />
            </ErrorBoundary>
            <ErrorBoundary label="Models" resetKey={workspaceId} compact>
              <RoleModelsCard scope="workspace" workspaceId={workspaceId} />
            </ErrorBoundary>
            <ErrorBoundary label="MCP Servers" resetKey={workspaceId} compact>
              <McpServersSection
                scope="workspace"
                workspaceId={workspaceId}
                embedded
              />
            </ErrorBoundary>
            <ErrorBoundary label="Extensions" resetKey={workspaceId} compact>
              <ExtensionsSection
                scope="workspace"
                workspaceId={workspaceId}
                embedded
              />
            </ErrorBoundary>
          </div>
        ) : (
          <SettingsSkeleton />
        )}
      </div>
    </div>
  );
}
