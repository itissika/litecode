import type {
  AgentProfile,
  AvailableTool,
  LlmSettings,
  LogSettings,
  McpRunState,
  McpServerDefinition,
  McpServerItem,
  McpToolInfo,
  SettingsSummary,
  ToolOrigin,
  WorkspaceExcludes,
  WorkspaceEnginesDoc,
} from "../api/settings";

/** Pages of the install-wide block. Every one of them writes daemon state. */
export type GlobalSettingsSection =
  | "connection"
  | "models"
  | "agents"
  | "mcp"
  | "engines"
  | "advanced";

/** The workspace block is one page per workspace, selected by id. */
export type SettingsSection = GlobalSettingsSection | "workspace";

export const GLOBAL_SECTIONS: readonly GlobalSettingsSection[] = [
  "connection",
  "models",
  "agents",
  "mcp",
  "engines",
  "advanced",
];

export function isGlobalSection(
  section: SettingsSection,
): section is GlobalSettingsSection {
  return section !== "workspace";
}

/** Install-wide documents. `mcp` is one GET split into defs + runtime. */
export type SettingsDocument =
  | "summary"
  /** The single LLM document: catalog providers + credentials + active models. */
  | "llm"
  | "agents"
  | "availableTools"
  | "mcp"
  | "log";

/** One workspace's `.litecode` documents. Never read from the global scope. */
export type WorkspaceSettingsDocument =
  | "engines"
  | "excludes"
  | "mcp";

export const SECTION_DOCUMENTS: Record<
  GlobalSettingsSection,
  readonly SettingsDocument[]
> = {
  // Both LLM pages read the same document: Provider edits credentials, Models
  // reads the projection those credentials unlock.
  connection: ["summary", "llm"],
  models: ["summary", "llm"],
  agents: ["llm", "availableTools", "agents", "mcp"],
  mcp: ["mcp"],
  // Global Engines is the shared substrate (`GET /api/daemon/engines`), not a
  // settings document.
  engines: [],
  advanced: ["log"],
};

export const WORKSPACE_DOCUMENTS: readonly WorkspaceSettingsDocument[] = [
  "engines",
  "excludes",
  "mcp",
];

export type McpDefItem = McpServerDefinition & {
  id: string;
  origin?: ToolOrigin;
  workspace_id?: string;
  workspace_name?: string;
};

export type McpRuntimeItem = {
  status?: McpRunState;
  tools?: McpToolInfo[];
  error?: string | null;
};

export type McpRuntimeMap = Record<string, McpRuntimeItem>;

export type PersistDocKey =
  | "llm"
  | "agents"
  | "mcp"
  | "log"
  | "excludes"
  | "engines";

export type SettingsDocClock = Partial<
  Record<SettingsDocument | WorkspaceSettingsDocument, number>
>;

const EVENT_DOC_TO_SETTINGS: Record<string, SettingsDocument[]> = {
  // One LLM document id: catalog + providers + credentials + models.
  llm: ["llm"],
  agents: ["agents"],
  log: ["log"],
  "mcp.global": ["mcp"],
  "mcp.workspace": ["mcp"],
  engines: ["availableTools"],
  excludes: [],
};

export function settingsDocsForEvent(
  docs: string[] | undefined,
): SettingsDocument[] {
  if (!docs?.length) return [];
  const out: SettingsDocument[] = [];
  for (const id of docs) {
    for (const mapped of EVENT_DOC_TO_SETTINGS[id] ?? []) {
      if (!out.includes(mapped)) out.push(mapped);
    }
  }
  if (docs.some((d) => d.startsWith("mcp."))) {
    if (!out.includes("availableTools")) out.push("availableTools");
  }
  return out;
}

/** Workspace documents an install-wide commit invalidates for every workspace. */
export function workspaceDocsForEvent(
  docs: string[] | undefined,
): WorkspaceSettingsDocument[] {
  if (!docs?.length) return [];
  const out: WorkspaceSettingsDocument[] = [];
  if (docs.includes("engines")) out.push("engines");
  if (docs.includes("excludes")) out.push("excludes");
  if (docs.some((d) => d.startsWith("mcp."))) out.push("mcp");
  return out;
}

/** `.litecode/excludes.json` is watcher-owned, so its clock is a constant. */
export const EXCLUDES_CLOCK = 1;

export interface SettingsDataProbe {
  summary: SettingsSummary | null;
  llm: LlmSettings | null;
  availableTools: AvailableTool[] | null;
  globalMcpDefs: McpDefItem[];
  globalMcpRuntime: McpRuntimeMap;
  agents: Record<string, AgentProfile>;
  log: LogSettings | null;
  docClock: SettingsDocClock;
}

/** One workspace's slice. Buckets are never shared between workspaces. */
export interface WorkspaceSettingsBucket {
  engines: WorkspaceEnginesDoc | null;
  excludes: WorkspaceExcludes | null;
  mcpDefs: McpDefItem[];
  mcpRuntime: McpRuntimeMap;
  docClock: SettingsDocClock;
  loading: boolean;
  error: string | null;
}

export interface SettingsSkeletonProbe extends SettingsDataProbe {
  selectedWorkspaceId: string | null;
  byWorkspace: Record<string, WorkspaceSettingsBucket>;
}

export function emptyWorkspaceBucket(): WorkspaceSettingsBucket {
  return {
    engines: null,
    excludes: null,
    mcpDefs: [],
    mcpRuntime: {},
    docClock: {},
    loading: false,
    error: null,
  };
}

function globalDocumentHasData(
  doc: SettingsDocument,
  state: SettingsDataProbe,
): boolean {
  switch (doc) {
    case "summary":
      return state.summary !== null;
    case "llm":
      return state.llm !== null;
    case "agents":
      return state.docClock.agents != null;
    case "availableTools":
      return state.availableTools !== null;
    case "mcp":
      return state.docClock.mcp != null;
    case "log":
      return state.log !== null;
  }
}

/** The workspace page is one body: every document it renders must be present. */
export function workspaceBucketReady(
  bucket: WorkspaceSettingsBucket | undefined,
): boolean {
  if (!bucket) return false;
  return bucket.engines !== null && bucket.excludes !== null;
}

/** Page body is ready when every render-blocking doc for that page has data. */
export function sectionNeedsSkeleton(
  section: SettingsSection,
  state: SettingsSkeletonProbe,
): boolean {
  if (!isGlobalSection(section)) {
    const workspaceId = state.selectedWorkspaceId;
    if (!workspaceId) return true;
    return !workspaceBucketReady(state.byWorkspace[workspaceId]);
  }
  return SECTION_DOCUMENTS[section].some((doc) => {
    if (doc === "summary") return false;
    return !globalDocumentHasData(doc, state);
  });
}

export function documentIsFresh(
  doc: SettingsDocument | WorkspaceSettingsDocument,
  state: { revision: number; docClock: SettingsDocClock },
): boolean {
  const clock = state.docClock[doc];
  if (clock == null) return false;
  if (doc === "excludes") return true;
  return clock === state.revision;
}

export function isWorkspaceExcludesPath(path: string): boolean {
  return isWorkspaceLitecodeJson(path, "excludes.json");
}

export function isWorkspaceMcpPath(path: string): boolean {
  return isWorkspaceLitecodeJson(path, "mcp.json");
}

function isWorkspaceLitecodeJson(path: string, file: string): boolean {
  const n = path.replace(/\\/g, "/");
  const suffix = `.litecode/${file}`;
  return n === suffix || n.endsWith(`/${suffix}`);
}

/** Split one scope's listing into definitions (persisted) and runtime (probed). */
export function splitMcpListing(items: McpServerItem[]): {
  mcpDefs: McpDefItem[];
  mcpRuntime: McpRuntimeMap;
} {
  const mcpDefs: McpDefItem[] = [];
  const mcpRuntime: McpRuntimeMap = {};
  for (const item of items) {
    const { status, tools, error, ...def } = item;
    mcpDefs.push(def);
    mcpRuntime[item.id] = { status, tools, error };
  }
  return { mcpDefs, mcpRuntime };
}

export function mergeMcpItems(
  defs: readonly McpDefItem[],
  runtime: McpRuntimeMap | null,
): McpServerItem[] {
  const rt = runtime ?? {};
  return defs.map((def) => ({ ...def, ...(rt[def.id] ?? {}) }));
}
