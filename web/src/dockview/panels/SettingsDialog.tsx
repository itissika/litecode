import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import {
  Link,
  CircleNotch,
  Cube,
  Cpu,
  FolderSimple,
  GearSix,
  PlugsConnected,
  PuzzlePiece,
} from "@phosphor-icons/react";

import {
  useSettingsStore,
  sectionNeedsSkeleton,
} from "../../stores/settingsStore";
import type { GlobalSettingsSection } from "../../stores/settingsDocuments";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { ErrorBoundary } from "../../components/ErrorBoundary";
import { SettingsSkeleton } from "../../components/ui/Skeleton";
import { FloatingDialog } from "../components/FloatingDialog";
import { ProvidersSection } from "./settings/ProvidersSection";
import { ModelsSection } from "./settings/ModelsSection";
import { McpServersSection } from "./settings/McpServersSection";
import { ExtensionsSection } from "./settings/ExtensionsSection";
import { AdvancedSection } from "./settings/AdvancedSection";
import { GlobalEnginesSection } from "./settings/engines/GlobalEnginesSection";
import { WorkspaceSettingsPage } from "./settings/WorkspaceSettingsPage";
import { pathBasename } from "./settings/scope";

/** Sections that write daemon-wide documents (Block 1 of the nav). */
type GlobalSection = GlobalSettingsSection;

const GLOBAL_NAV: {
  id: GlobalSection;
  labelKey: string;
  Icon: React.FC<{ size?: number }>;
}[] = [
  { id: "connection", labelKey: "settings.nav.provider", Icon: Link },
  { id: "models", labelKey: "settings.nav.models", Icon: Cube },
  { id: "mcp", labelKey: "settings.nav.mcp", Icon: PlugsConnected },
  { id: "extensions", labelKey: "settings.nav.extensions", Icon: PuzzlePiece },
  { id: "engines", labelKey: "settings.nav.engines", Icon: Cpu },
  { id: "advanced", labelKey: "settings.nav.advanced", Icon: GearSix },
];

function GlobalSectionContent({ section }: { section: GlobalSection }) {
  switch (section) {
    case "connection":
      return <ProvidersSection />;
    case "models":
      return <ModelsSection />;
    case "mcp":
      return <McpServersSection scope="global" />;
    case "extensions":
      return <ExtensionsSection scope="global" />;
    case "engines":
      return <GlobalEnginesSection />;
    case "advanced":
      return <AdvancedSection />;
  }
}

/**
 * Settings — two nav blocks, one write domain each.
 *
 * Block 1 (Global) owns daemon documents. Block 2 (Workspaces) lists every
 * registered workspace; picking a cold row mounts it in place (no extra
 * button) and renders that workspace's single consolidated page.
 */
export function SettingsDialog() {
  const { t } = useTranslation();
  const open = useSettingsStore((s) => s.open);
  const section = useSettingsStore((s) => s.section);
  const selectedWorkspaceId = useSettingsStore((s) => s.selectedWorkspaceId);
  const mountingWorkspaceId = useSettingsStore((s) => s.mountingWorkspaceId);
  const revision = useSettingsStore((s) => s.revision);
  const loadError = useSettingsStore((s) => s.loadError);
  const showSkeleton = useSettingsStore((s) =>
    sectionNeedsSkeleton(s.section, s),
  );
  const closeSettings = useSettingsStore((s) => s.closeSettings);
  const setSection = useSettingsStore((s) => s.setSection);
  const openWorkspaceSettings = useSettingsStore(
    (s) => s.openWorkspaceSettings,
  );
  const workspaces = useWorkspaceStore((s) => s.workspaces);

  // Permanent default workspace first; the rest keep the registry order.
  const workspaceRows = useMemo(
    () =>
      [...workspaces].sort(
        (a, b) => Number(b.is_default === true) - Number(a.is_default === true),
      ),
    [workspaces],
  );

  const isWorkspacePage = section === "workspace" && selectedWorkspaceId != null;

  return (
    <FloatingDialog
      visible={open}
      title={t("settings.dialog.revision", { revision })}
      onClose={() => void closeSettings()}
      defaultWidth={860}
      defaultHeight={640}
    >
      <div className="flex h-full flex-col">
        <div className="flex min-h-0 flex-1">
          <nav className="settings-nav shrink-0 bg-(--_dk-side)">
            <div className="settings-nav-group">
              <div className="settings-nav-group-title">
                {t("settings.nav.global")}
              </div>
              {GLOBAL_NAV.map((item) => {
                const Icon = item.Icon;
                const active = section === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => void setSection(item.id)}
                    className={
                      active
                        ? "settings-nav-item settings-nav-item-active bg-(--_dk-overlay)"
                        : "settings-nav-item"
                    }
                  >
                    <span className="settings-nav-item-content">
                      <Icon size={14} />
                      <span>{t(item.labelKey)}</span>
                    </span>
                  </button>
                );
              })}
            </div>

            <div className="settings-nav-group">
              <div className="settings-nav-group-title">
                {t("settings.nav.workspaces")}
              </div>
              {workspaceRows.map((row) => {
                const active =
                  isWorkspacePage && selectedWorkspaceId === row.workspace_id;
                const mounting = mountingWorkspaceId === row.workspace_id;
                const label = row.display_name?.trim() || pathBasename(row.root);
                return (
                  <button
                    key={row.workspace_id}
                    type="button"
                    data-workspace-id={row.workspace_id}
                    data-mounted={row.mounted ? "true" : "false"}
                    title={row.root}
                    onClick={() =>
                      void openWorkspaceSettings(row.workspace_id)
                    }
                    className={`settings-nav-item settings-nav-item-workspace${
                      active
                        ? " settings-nav-item-active bg-(--_dk-overlay)"
                        : ""
                    }`}
                  >
                    <span className="settings-nav-item-content">
                      <FolderSimple size={14} />
                      <span className="truncate">{label}</span>
                    </span>
                    {mounting ? (
                      <CircleNotch
                        size={12}
                        className="settings-nav-spinner animate-spin"
                        aria-hidden
                      />
                    ) : null}
                  </button>
                );
              })}
            </div>
          </nav>

          <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-(--_dk-overlay)">
            <div
              key={
                isWorkspacePage
                  ? `ws:${selectedWorkspaceId}`
                  : `global:${section}`
              }
              className="settings-content-enter min-h-0 flex-1"
            >
              <ErrorBoundary
                label="Settings"
                resetKey={isWorkspacePage ? `ws:${selectedWorkspaceId}` : `global:${section}`}
              >
                {isWorkspacePage ? (
                  <WorkspaceSettingsPage workspaceId={selectedWorkspaceId} />
                ) : showSkeleton ? (
                  <div className="h-full overflow-y-auto px-6 py-5">
                    <SettingsSkeleton />
                  </div>
                ) : loadError ? (
                  <p className="px-6 py-5 text-sm text-(--_dk-red-500)">
                    {loadError}
                  </p>
                ) : (
                  <GlobalSectionContent section={section as GlobalSection} />
                )}
              </ErrorBoundary>
            </div>
          </div>
        </div>
      </div>
    </FloatingDialog>
  );
}
