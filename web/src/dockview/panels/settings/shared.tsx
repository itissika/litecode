import type { ReactNode } from "react";

import i18n from "../../../i18n";

import {
  useSettingsStore,
  workspaceTurnRunning,
  type PersistStatus,
} from "../../../stores/settingsStore";
import type {
  PersistDocKey,
  SettingsSection,
} from "../../../stores/settingsDocuments";
import { turnMapIsBusy, useTurnStore } from "../../../stores/turnStore";
import { useWorkspaceStore } from "../../../stores/workspaceStore";

export { FieldLabel, TextArea, TextInput } from "../../../components/ui/FormField";

/**
 * Is saving blocked?
 *
 * Global pages write daemon documents, which any running turn rejects. A
 * workspace page writes only its own `.litecode` layer, so it must stay
 * editable while a *different* workspace is busy — that is the same per-
 * workspace gate the store applies (`workspaceTurnRunning`).
 */
export function useSettingsSaveBlocked(workspaceId?: string): boolean {
  const anyBusy = useTurnStore((s) => turnMapIsBusy(s.byId));
  const roster = useWorkspaceStore((s) => s.workspaces);
  const activeWorkspaceId = useWorkspaceStore((s) => s.activeWorkspaceId);
  if (workspaceId == null) return anyBusy;
  const row = roster.find((entry) => entry.workspace_id === workspaceId);
  if (row && Boolean(row.active_turns)) return true;
  return activeWorkspaceId === workspaceId && anyBusy;
}

/** Banner copy for the block a page belongs to (per-workspace when scoped). */
export function useSettingsBlockedReason(workspaceId?: string): string | null {
  const blocked = useSettingsSaveBlocked(workspaceId);
  if (!blocked) return null;
  return workspaceId ? "settings.workspace.turnLock" : "settings.dialog.busy";
}

/** Non-hook form of the same gate, for `disabled` math outside a render. */
export { workspaceTurnRunning };

function persistLabel(status: PersistStatus): string | null {
  switch (status) {
    case "pending":
    case "saving":
      return i18n.t("settings.persist.saving");
    case "saved":
      return i18n.t("settings.persist.saved");
    case "invalid":
      return i18n.t("settings.persist.invalid");
    case "error":
      return i18n.t("settings.persist.error");
    default:
      return null;
  }
}

/** Documents the global pages write. Workspace pages pass their own set. */
const SECTION_PERSIST_DOCS: Partial<Record<SettingsSection, PersistDocKey[]>> = {
  connection: ["llm"],
  models: ["llm"],
  agents: ["agents"],
  "custom-tools": ["customTools"],
  mcp: ["mcp"],
  advanced: ["log", "websearch"],
  engines: ["engines"],
};

const RANK: PersistStatus[] = [
  "error",
  "invalid",
  "saving",
  "pending",
  "saved",
];

/** Highest-priority status across the documents one page writes. */
export function PersistDocsLabel({ docs }: { docs: readonly PersistDocKey[] }) {
  const persistByDoc = useSettingsStore((s) => s.persistByDoc);
  const statuses = docs.map((d) => persistByDoc[d] ?? "idle");
  const status = RANK.find((s) => statuses.includes(s)) ?? "idle";
  const text = persistLabel(status);
  if (!text) return null;
  return (
    <span
      className={`text-dk-xs ${
        status === "error" || status === "invalid"
          ? "text-(--_dk-red-500)"
          : "text-(--_dk-text-muted)"
      }`}
      aria-live="polite"
    >
      {text}
    </span>
  );
}

export function SectionHeader({
  title,
  children,
  divider,
}: {
  title: string;
  children?: ReactNode;
  divider?: boolean;
}) {
  return (
    <div
      className={`flex items-center justify-between gap-2${divider ? " settings-op-divider" : ""}`}
    >
      <h3 className="settings-section-title">{title}</h3>
      {children ? (
        <div className="flex items-center gap-2 pr-2">{children}</div>
      ) : null}
    </div>
  );
}

function PersistStatusLabel() {
  const section = useSettingsStore((s) => s.section);
  return <PersistDocsLabel docs={SECTION_PERSIST_DOCS[section] ?? []} />;
}

/** Full-page chrome: title row, hairline, and the page's own scroller. */
export function SettingsPageShell({
  title,
  actions,
  docs,
  children,
}: {
  title: string;
  actions?: ReactNode;
  /** Documents this page writes; defaults to the nav section's set. */
  docs?: readonly PersistDocKey[];
  children: ReactNode;
}) {
  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 px-6 py-3.5">
        <SectionHeader title={title}>
          {docs ? <PersistDocsLabel docs={docs} /> : <PersistStatusLabel />}
          {actions}
        </SectionHeader>
      </div>
      <div className="mx-4.5 shrink-0 border-t border-(--_dk-line)" />
      <div className="min-h-0 flex-1 overflow-y-auto px-6 py-5">{children}</div>
    </div>
  );
}

/**
 * One card inside a consolidated page (the workspace page stacks four of
 * them). Same title row as a full page, minus the page chrome and scroller.
 */
export function SettingsSectionBlock({
  title,
  actions,
  docs,
  children,
}: {
  title: string;
  actions?: ReactNode;
  docs?: readonly PersistDocKey[];
  children: ReactNode;
}) {
  return (
    <section className="settings-block">
      <SectionHeader title={title}>
        {docs ? <PersistDocsLabel docs={docs} /> : null}
        {actions}
      </SectionHeader>
      <div className="settings-block-body">{children}</div>
    </section>
  );
}
