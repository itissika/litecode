import { useMemo } from "react";

import type {
  CustomSuiteDefinition,
  CustomToolDefinition,
  CustomToolsDoc,
  McpServerItem,
  WorkspaceExcludes,
  WorkspaceEnginesDoc,
} from "../../../api/settings";
import type {
  McpDefItem,
  McpRuntimeMap,
} from "../../../stores/settingsDocuments";
import { useSettingsStore } from "../../../stores/settingsStore";

/**
 * A settings page has exactly one write domain. Global pages write the daemon
 * documents; a workspace page writes that workspace's `.litecode` files. There
 * is no in-page scope switch — the nav pick decides.
 */
export type ScopeProps =
  | { scope: "global" }
  | { scope: "workspace"; workspaceId: string };

/** The documents one page renders, already resolved for its scope. */
export interface ScopeData {
  customTools: CustomToolsDoc | null;
  /** Suites of this scope; the doc's own map merged with the split doc. */
  suites: Record<string, CustomSuiteDefinition>;
  mcpDefs: McpDefItem[] | null;
  mcpRuntime: McpRuntimeMap | null;
  excludes: WorkspaceExcludes | null;
  engines: WorkspaceEnginesDoc | null;
}

/** `root` may be a Windows or POSIX path; the label falls back to its basename. */
export function pathBasename(root: string): string {
  const trimmed = root.replace(/[\\/]+$/, "");
  const cut = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return cut >= 0 ? trimmed.slice(cut + 1) : trimmed;
}

function mergeSuites(
  doc: CustomToolsDoc | null,
  split: Record<string, CustomSuiteDefinition> | null,
): Record<string, CustomSuiteDefinition> {
  return { ...(doc?.suites ?? {}), ...(split ?? {}) };
}

/**
 * Read the documents of one scope. The store keeps the install-wide slice flat
 * and buckets workspace slices by id, so this is the only place that knows
 * which half to read.
 */
export function useScopeData(props: ScopeProps): ScopeData {
  const isGlobal = props.scope === "global";
  const wsId = props.scope === "workspace" ? props.workspaceId : null;

  const customTools = useSettingsStore((s) =>
    isGlobal
      ? s.globalCustomTools
      : ((wsId ? s.byWorkspace[wsId]?.customTools : null) ?? null),
  );
  const customSuites = useSettingsStore((s) =>
    isGlobal
      ? s.globalCustomSuites
      : ((wsId ? s.byWorkspace[wsId]?.customSuites : null) ?? null),
  );
  const mcpDefs = useSettingsStore((s) =>
    isGlobal
      ? s.globalMcpDefs
      : ((wsId ? s.byWorkspace[wsId]?.mcpDefs : null) ?? null),
  );
  const mcpRuntime = useSettingsStore((s) =>
    isGlobal
      ? s.globalMcpRuntime
      : ((wsId ? s.byWorkspace[wsId]?.mcpRuntime : null) ?? null),
  );
  const excludes = useSettingsStore((s) =>
    (wsId ? s.byWorkspace[wsId]?.excludes : null) ?? null,
  );
  const engines = useSettingsStore((s) =>
    (wsId ? s.byWorkspace[wsId]?.engines : null) ?? null,
  );

  return useMemo(
    () => ({
      customTools,
      suites: mergeSuites(customTools, customSuites),
      mcpDefs,
      mcpRuntime,
      excludes,
      engines,
    }),
    [customTools, customSuites, mcpDefs, mcpRuntime, excludes, engines],
  );
}

/** Save actions take the workspace id; `undefined` writes the install-wide docs. */
export function scopeId(props: ScopeProps): string | undefined {
  return props.scope === "workspace" ? props.workspaceId : undefined;
}

/** Fresh read of the scope's custom tools (outside React, for draft reverts). */
export function readScopeCustomTools(workspaceId?: string): {
  tools: CustomToolDefinition[];
  suites: Record<string, CustomSuiteDefinition>;
} {
  const state = useSettingsStore.getState();
  if (!workspaceId) {
    return {
      tools: state.globalCustomTools?.tools ?? [],
      suites: mergeSuites(state.globalCustomTools, state.globalCustomSuites),
    };
  }
  const bucket = state.byWorkspace[workspaceId];
  if (!bucket) return { tools: [], suites: {} };
  return {
    tools: bucket.customTools?.tools ?? [],
    suites: mergeSuites(bucket.customTools, bucket.customSuites),
  };
}

/** Fresh read of the scope's MCP definitions. */
export function readScopeMcpDefs(workspaceId?: string): McpDefItem[] | null {
  const state = useSettingsStore.getState();
  if (!workspaceId) return state.globalMcpDefs;
  return state.byWorkspace[workspaceId]?.mcpDefs ?? null;
}

/** Persisted `engines.json` of one workspace (fallback for a cold bucket). */
export function readScopeEngines(workspaceId: string): WorkspaceEnginesDoc | null {
  return useSettingsStore.getState().byWorkspace[workspaceId]?.engines ?? null;
}

/** Definitions + their runtime projection, as the MCP card list wants them. */
export function mergeMcpServers(
  defs: readonly McpDefItem[] | null,
  runtime: McpRuntimeMap | null,
): McpServerItem[] {
  if (!defs) return [];
  return defs.map((def) => ({ ...def, ...(runtime?.[def.id] ?? {}) }));
}
