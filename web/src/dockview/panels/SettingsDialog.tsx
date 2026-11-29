import { useMemo } from "react";
import {
  Link,
  CircleNotch,
  Code,
  Cube,
  Cpu,
  FolderSimple,
  GearSix,
  PlugsConnected,
  Robot,
} from "@phosphor-icons/react";

import {
  useSettingsStore,
  sectionNeedsSkeleton,
} from "../../stores/settingsStore";
import type { GlobalSettingsSection } from "../../stores/settingsDocuments";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { SettingsSkeleton } from "../../components/ui/Skeleton";
import { FloatingDialog } from "../components/FloatingDialog";
import { ProvidersSection } from "./settings/ProvidersSection";
import { ModelsSection } from "./settings/ModelsSection";
import { CustomToolsSection } from "./settings/CustomToolsSection";
import { McpServersSection } from "./settings/McpServersSection";
import { AgentsSection } from "./settings/AgentsSection";
import { AdvancedSection } from "./settings/AdvancedSection";
import { GlobalEnginesSection } from "./settings/engines/GlobalEnginesSection";
import { WorkspaceSettingsPage } from "./settings/WorkspaceSettingsPage";
import { pathBasename } from "./settings/scope";
import { useSettingsBlockedReason } from "./settings/shared";import i18n from "../../i18n";

/** Sections that write daemon-wide documents (Block 1 of the nav). */
type GlobalSection = GlobalSettingsSection;

const GLOBAL_NAV: {
  id: GlobalSection;
  labelKey: string;
  Icon: React.FC<{ size?: number }>;
}[] = [
  { id: "connection", labelKey: "settings.nav.provider", Icon: Link },
  { id: "models", labelKey: "settings.nav.models", Icon: Cube },
  { id: "agents", labelKey: "settings.agents.title", Icon: Robot },
  { id: "custom-tools", labelKey: "settings.nav.customTools", Icon: Code },
  { id: "mcp", labelKey: "settings.nav.mcp", Icon: PlugsConnected },
  { id: "engines", labelKey: "settings.nav.engines", Icon: Cpu },
  { id: "advanced", labelKey: "settings.nav.advanced", Icon: GearSix },
];

/**
 * Global-block banner. Workspace pages never see it: they carry their own
 * per-workspace lock note (a busy Workspace A must not block Workspace B).
 */
function TurnBlockedBanner() {
  const reason = useSettingsBlockedReason();
  if (!reason) return null;
  return (
    <div
      className="border-b border-(--_dk-tag-warn-border) bg-(--_dk-tag-warn-bg) px-4 py-2 text-sm text-(--_dk-amber-500)"
      role="note"
    >
      {i18n.t(reason)}
    </div>
  );
}

function GlobalSectionContent({ section }: { section: GlobalSection }) {
  switch (section) {
    case "connection":
      return <ProvidersSection />;
    case "models":
      return <ModelsSection />;
    case "agents":
      return <AgentsSection />;
    case "custom-tools":
      return <CustomToolsSection scope="global" />;
    case "mcp":
      return <McpServersSection scope="global" />;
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
  const open = useSettingsStore((s) => s.open);
  const section = useSettingsStore((s) => s.section);
  const selectedWorkspaceId = useSettingsStore((s) => s.selectedWorkspaceId);
  const mountingWorkspaceId = useSettingsStore((s) => s.mountingWorkspaceId);
  const revision = useSettingsStore((s) => s.revision);
  const loadError = useSettingsStore((s) => s.loadError);
  // Readiness spans several documents; the store object is a stable reference
  // per state version, so this stays one subscription.
  const state = useSettingsStore((s) => s);
  const showSkeleton = sectionNeedsSkeleton(section, state);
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
      title={i18n.t("settings.dialog.revision", { revision })}
      onClose={() => void closeSettings()}
      defaultWidth={860}
      defaultHeight={640}
    >
      <div className="flex h-full flex-col">
        {/* Only the Global block: a busy workspace is reported by its own page. */}
        {!isWorkspacePage ? <TurnBlockedBanner /> : null}

        <div className="flex min-h-0 flex-1">
          <nav className="settings-nav shrink-0 bg-(--_dk-side)">
            <div className="settings-nav-group">
              <div className="settings-nav-group-title">
                {i18n.t("settings.nav.global")}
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
                      <span>{i18n.t(item.labelKey)}</span>
                    </span>
                  </button>
                );
              })}
            </div>

            <div className="settings-nav-group">
              <div className="settings-nav-group-title">
                {i18n.t("settings.nav.workspaces")}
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
            </div>
          </div>
        </div>
      </div>
    </FloatingDialog>
  );
}
