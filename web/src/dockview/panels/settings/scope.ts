import { useMemo } from "react";

import type {
  McpServerItem,
  WorkspaceExcludes,
  WorkspaceEnginesDoc,
} from "../../../api/settings";
import type {
  McpDefItem,
  McpRuntimeMap,
} from "../../../stores/settingsDocuments";
import { useSettingsStore } from "../../../stores/settingsStore";

/** Global pages write daemon docs; workspace pages write `.litecode` files. */
export type ScopeProps =
  | { scope: "global" }
  | { scope: "workspace"; workspaceId: string };

/** The documents one page renders, already resolved for its scope. */
export interface ScopeData {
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

/** Read the documents of one scope (global slice or workspace bucket). */
export function useScopeData(props: ScopeProps): ScopeData {
  const isGlobal = props.scope === "global";
  const wsId = props.scope === "workspace" ? props.workspaceId : null;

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
      mcpDefs,
      mcpRuntime,
      excludes,
      engines,
    }),
    [mcpDefs, mcpRuntime, excludes, engines],
  );
}

/** Save actions take the workspace id; `undefined` writes the install-wide docs. */
export function scopeId(props: ScopeProps): string | undefined {
  return props.scope === "workspace" ? props.workspaceId : undefined;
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
