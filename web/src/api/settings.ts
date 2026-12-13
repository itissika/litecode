import { apiFetch } from "./auth";

export type AgentRole = "primary" | "subagent";
export type ToolPreset = "ALL" | "SAFE";
export type AvailableKind = "core" | "engine" | "mcp";
export type ToolOrigin = "builtin" | "global" | "workspace";
/** Owning layer of a projected card: install-wide core, global or one workspace. */
export type ToolOriginScope = "core" | "global" | "workspace";

export type EngineWarmupState =
  | "idle"
  | "warming"
  | "warm"
  | "failed"
  | "stopped";

export interface EngineStatus {
  /** Persisted engine intent; runtime availability is `state === "warm"`. */
  desired?: boolean;
  state?: EngineWarmupState | null;
  error?: string | null;
}

export interface SettingsSummary {
  revision: number;
  /** Catalog providers that hold a credential. */
  configured_provider_count: number;
  /** Models selectable right now (their provider has a credential). */
  active_model_count: number;
  agent_count: number;
  log_level: string | null;
  effective_next_turn: boolean;
  restart_required: boolean;
  /** Present when provider → model → required agents are incomplete. */
  setup_guidance?: string | null;
}

/** One catalog model: built-in seed or a user's custom provider. */
export interface CatalogModelDto {
  /** Stable composite reference `{provider_id}/{model_id}`; sessions store this. */
  ref: string;
  /** Wire model id — may itself contain `/` (e.g. `deepseek/deepseek-v4-flash`). */
  id: string;
  /** Display label; falls back to `id` in the catalog. */
  label: string;
  provider_id: string;
  provider_name: string;
  context_window: number;
  context_window_max: number;
  max_output?: number;
  modalities: string[];
  tool_call: boolean;
  json_output: boolean;
  /** The Models page switched it on. Off models stay out of every picker. */
  enabled: boolean;
  reasoning?: CustomReasoningInput;
}

export type EndpointType = "responses" | "chat_completions" | "messages";

/** `seed` ships with the build; `custom` was added in Settings. */
export type ProviderSource = "seed" | "custom";

export interface CatalogProviderDto {
  id: string;
  name: string;
  source: ProviderSource;
  /** Catalog providers the user may add a credential for. */
  visible: boolean;
  /** A credential exists. */
  configured: boolean;
  masked_api_key: string | null;
  endpoint: string | null;
  endpoint_type: EndpointType;
  models: CatalogModelDto[];
}

/** `GET /api/settings/llm` — the single read model for every LLM surface. */
export interface LlmSettings {
  /** Name of the built-in catalog, for diagnostics. */
  catalog_path: string;
  revision: number;
  providers: CatalogProviderDto[];
  /** Only models whose provider holds a credential. */
  active_models: CatalogModelDto[];
  custom_catalog: CustomCatalogStatus;
}

/** Custom provider file; `error` says why it was not loaded at startup. */
export interface CustomCatalogStatus {
  path: string;
  error: string | null;
}

/** Every custom provider id is this prefix plus the user's suffix. */
export const CUSTOM_PROVIDER_PREFIX = "custom-";

export interface CustomReasoningInput {
  low: string;
  medium: string;
  high: string;
}

export interface CustomModelInput {
  id: string;
  context_window: number;
  max_output: number;
  /** Vendor literals for the low / medium / high thinking tiers. */
  reasoning?: CustomReasoningInput;
}

export interface CustomProviderInput {
  id_suffix: string;
  name: string;
  endpoint: string;
  endpoint_type: EndpointType;
  api_key: string;
  models: CustomModelInput[];
}

export interface CustomProviderUpdate {
  name: string;
  endpoint: string;
  endpoint_type: EndpointType;
  /** Omit or leave empty to preserve the stored API key. */
  api_key?: string;
  models: CustomModelInput[];
}

/**
 * Split a composite `{provider_id}/{model_id}` ref on the **first** `/` only:
 * model ids may legitimately contain `/`, so a naive `split("/")` would
 * mis-attribute `commandcode/deepseek/deepseek-v4-flash`.
 */
export function splitModelRef(ref: string): {
  providerId: string;
  modelId: string;
} {
  const at = ref.indexOf("/");
  if (at <= 0) return { providerId: "", modelId: ref };
  return { providerId: ref.slice(0, at), modelId: ref.slice(at + 1) };
}

export function modelRefLabel(model: CatalogModelDto): string {
  return model.label.trim() || model.id;
}

export interface AgentToolBinding {
  enabled: boolean;
  /** Permission intent; policy/path are derived by the backend at call time. */
  preset?: ToolPreset | null;
  /** Static MCP tool allowlist; null/undefined exposes the server's full catalog. */
  allowed_tools?: string[] | null;
}

export type BindingPathMode = "workspace_only" | "unrestricted";

export type PermissionAction = "allow" | "ask" | "deny";

export interface ToolPolicy {
  default: PermissionAction;
  default_id?: string;
  rules: PolicyRule[];
}

export interface PolicyRule {
  id: string;
  when: ArgMatcher;
  action: PermissionAction;
}

export type ArgMatcher =
  | { kind: "any" }
  | { kind: "arg_equals"; name: string; value: string }
  | { kind: "arg_glob"; name: string; pattern: string }
  | { kind: "path_outside_workspace"; name: string }
  | { kind: "bash_readonly_command" }
  | { kind: "all_of"; matchers: ArgMatcher[] }
  | { kind: "any_of"; matchers: ArgMatcher[] };

export interface AgentProfile {
  role: AgentRole;
  model_ref: string;
  system_prompt: string;
  description: string;
  tools: Record<string, AgentToolBinding>;
  allowed_subagents: string[];
  /** Backend provenance: every agent the settings surface shows is a spec. */
  builtin?: boolean;
}

export type PermissionSurface = "preset" | "fixed";

/** Role/depth scope supplied by the backend. */
export type BindingScope = "all" | "primary_root_only";

/** Code transport. It is not a settings tool switch. */
export const CODE_TRANSPORT_TOOL_ID = "run_code";

export interface AvailableTool {
  id: string;
  kind: AvailableKind;
  origin: ToolOrigin;
  overridden?: boolean;
  /** Backend declaration: `preset` shows ALL/SAFE; `fixed` is bind only. */
  permission_surface?: PermissionSurface;
  /** Concrete model functions behind this card. MCP members load after handshake. */
  members?: string[];
  /** Runtime projection; definitions without an engine omit it. */
  status?: AvailableStatus;
  /** Human label for a grouped custom suite. Other cards use their id. */
  label?: string;
  /** Role/depth scope. `primary_root_only` is hidden from subagent cards. */
  scope?: BindingScope;
  /**
   * Backend says this card is system-tuned: it always stays bound as the spec
   * dictates. The UI must render it read-only (no toggle, no preset click).
   */
  locked?: boolean;
  /** Owning layer of the card: `core`, `global` or one workspace. */
  origin_scope?: ToolOriginScope;
  /** Set only for `origin_scope === "workspace"` rows. */
  workspace_id?: string;
  /** Folder basename of the owning workspace; the origin label. */
  workspace_name?: string;
}

export type AvailableStatus = "ready" | "warming" | "disabled" | "failed" | "down";

/** Bind cards. The code transport is omitted even if a payload still lists it. */
export function settingsToolSwitches(
  tools: readonly AvailableTool[],
): AvailableTool[] {
  return tools.filter((tool) => tool.id !== CODE_TRANSPORT_TOOL_ID);
}

export type McpTransport =
  | { type: "stdio" }
  | { type: "remote"; url: string; headers?: Record<string, string> }
  | { type: "app"; app_id: string; path: string; headers?: Record<string, string> };

export interface McpServerDefinition {
  enabled?: boolean;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  transport?: McpTransport;
  timeout?: number;
}

export type McpRunState = "stopped" | "starting" | "running" | "error";

export interface McpToolInfo {
  name: string;
  description: string;
}

export interface McpServerItem extends McpServerDefinition {
  id: string;
  origin?: ToolOrigin;
  status?: McpRunState;
  tools?: McpToolInfo[];
  error?: string | null;
}

export interface McpProbeResult {
  ready: boolean;
  status?: McpRunState;
  tools: McpToolInfo[];
  error?: string | null;
}

export interface LogSettings {
  level: string | null;
}

export interface WorkspaceExcludesLists {
  files_exclude: string[];
  search_exclude: string[];
  watcher_exclude: string[];
  code_index_extensions: string[];
  git_ignore: boolean;
  explorer_git_ignore: boolean;
}

export interface WorkspaceExcludes extends WorkspaceExcludesLists {
  defaults: WorkspaceExcludesLists;
}

export interface RevisionResponse {
  revision: number;
  docs: string[];
}

export interface WorkspaceEnginesDoc {
  version: number;
  lsp: { desired: boolean; servers: string[] };
  retrieval: { desired: boolean };
}

interface ApiOk<T> {
  ok: true;
  data?: T;
}

interface ApiOkFlat {
  ok: true;
  [key: string]: unknown;
}

interface ApiErr {
  ok: false;
  error: string;
}

type ApiResult<T> = ApiOk<T> | ApiOkFlat | ApiErr;

export class SettingsApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, message?: string) {
    super(message ?? code);
    this.name = "SettingsApiError";
    this.status = status;
    this.code = code;
  }

  get isTurnBlocked(): boolean {
    return this.status === 409 && this.code === "turn_in_progress";
  }
}

async function parseJson<T>(res: Response): Promise<T> {
  let body: ApiResult<T>;
  try {
    body = (await res.json()) as ApiResult<T>;
  } catch {
    throw new SettingsApiError(
      res.status,
      "invalid_response",
      `HTTP ${res.status}`,
    );
  }

  if (!body.ok) {
    throw new SettingsApiError(res.status, body.error, body.error);
  }

  // RS settings API flattens payload at top level (`#[serde(flatten)]`), not under `data`.
  if ("data" in body && body.data !== undefined) {
    return body.data as unknown as T;
  }
  const { ok: _ok, ...rest } = body as ApiOkFlat;
  return rest as unknown as T;
}

/**
 * Settings are two URL dimensions and nothing else: install-wide lives at
 * `/api/settings/*`, one workspace at `/api/workspaces/{id}/settings/*`.
 * No request here carries a scope query flag or an ambient `X-Workspace-Id`.
 */
async function requestJson<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await apiFetch(url, init, { global: true });
  if (!res.ok) {
    try {
      await parseJson<T>(res);
    } catch (err) {
      if (err instanceof SettingsApiError) throw err;
      throw new SettingsApiError(
        res.status,
        "request_failed",
        `HTTP ${res.status}`,
      );
    }
  }
  return parseJson<T>(res);
}

function jsonInit(method: string, body: unknown): RequestInit {
  return {
    method,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  };
}

/** `undefined` = install-wide; any id = that workspace's `.litecode` layer. */
function settingsBase(workspaceId?: string): string {
  return workspaceId
    ? `/api/workspaces/${encodeURIComponent(workspaceId)}/settings`
    : "/api/settings";
}

// ---------------------------------------------------------------------------
// Install-wide reads and writes
// ---------------------------------------------------------------------------

export async function getSettingsSummary(): Promise<SettingsSummary> {
  return requestJson<SettingsSummary>("/api/settings");
}

/** Catalog + credential state; the only LLM read model in the UI. */
export async function getLlmSettings(): Promise<LlmSettings> {
  return requestJson<LlmSettings>("/api/settings/llm");
}

/** Add a custom provider with its models and key; 409 when the id is taken. */
export async function postCustomProvider(
  input: CustomProviderInput,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    "/api/settings/custom-providers",
    jsonInit("POST", input),
  );
}

/** Update a custom provider's facts, models and optionally its API key. */
export async function putCustomProvider(
  providerId: string,
  input: CustomProviderUpdate,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `/api/settings/custom-providers/${encodeURIComponent(providerId)}`,
    jsonInit("PUT", input),
  );
}

/** Remove a custom provider with its models and key. */
export async function deleteCustomProvider(
  providerId: string,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `/api/settings/custom-providers/${encodeURIComponent(providerId)}`,
    { method: "DELETE" },
  );
}

/** Store (or replace) one provider credential. Never writes the catalog file. */
export async function putProviderKey(
  providerId: string,
  apiKey: string,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `/api/settings/providers/${encodeURIComponent(providerId)}/key`,
    jsonInit("PUT", { api_key: apiKey }),
  );
}

/** Drop one provider credential; the provider itself stays. */
export async function deleteProviderKey(
  providerId: string,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `/api/settings/providers/${encodeURIComponent(providerId)}/key`,
    { method: "DELETE" },
  );
}

/**
 * Switch one catalog model on or off for every picker.
 *
 * The catalog file is untouched: enablement is user state, and the model ref
 * travels in the body because a ref contains `/` twice over
 * (`commandcode/deepseek/deepseek-v4-flash`).
 */
export async function putModelEnabled(
  modelRef: string,
  enabled: boolean,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    "/api/settings/models/enabled",
    jsonInit("PUT", { ref: modelRef, enabled }),
  );
}

export async function getLogSettings(): Promise<LogSettings> {
  return requestJson<LogSettings>("/api/settings/log");
}

export async function putLogSettings(
  level: string | null,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>("/api/settings/log", jsonInit("PUT", { level }));
}

export async function getAgents(): Promise<AgentListItem[]> {
  const data = await requestJson<{ agents: AgentListItem[] }>(
    "/api/settings/agents",
  );
  return data.agents ?? [];
}

export async function getAgent(id: string): Promise<AgentProfile> {
  return requestJson<AgentProfile>(
    `/api/settings/agents/${encodeURIComponent(id)}`,
  );
}

export async function putAgent(
  id: string,
  profile: AgentProfile,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `/api/settings/agents/${encodeURIComponent(id)}`,
    jsonInit("PUT", profile),
  );
}

/**
 * The aggregated capability catalog: `core` + `global` once, plus one
 * `workspace` block per mounted workspace. Each card carries `origin_scope`
 * (and `workspace_id` / `workspace_name` for workspace rows) so the Agents grid
 * can label origins without guessing.
 */
export async function getAvailableTools(): Promise<AvailableTool[]> {
  const data = await requestJson<{ tools: AvailableTool[] }>(
    "/api/settings/available-tools",
  );
  return data.tools ?? [];
}

/** Install-wide MCP definitions; the process lives in the default mount's pool. */
export async function getGlobalMcpServers(): Promise<McpServerItem[]> {
  const data = await requestJson<{ servers?: McpServerItem[] }>(
    "/api/settings/mcp-servers",
  );
  return data.servers ?? [];
}

export async function putGlobalMcpServer(
  id: string,
  def: McpServerDefinition,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `/api/settings/mcp-servers/${encodeURIComponent(id)}`,
    jsonInit("PUT", def),
  );
}

export async function deleteGlobalMcpServer(
  id: string,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `/api/settings/mcp-servers/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
}

export async function startGlobalMcpServer(
  id: string,
): Promise<McpProbeResult> {
  return requestJson<McpProbeResult>(
    `/api/settings/mcp-servers/${encodeURIComponent(id)}/start`,
    { method: "POST" },
  );
}

export async function restartGlobalMcpServer(
  id: string,
): Promise<McpProbeResult> {
  return requestJson<McpProbeResult>(
    `/api/settings/mcp-servers/${encodeURIComponent(id)}/restart`,
    { method: "POST" },
  );
}

export async function stopGlobalMcpServer(id: string): Promise<McpProbeResult> {
  return requestJson<McpProbeResult>(
    `/api/settings/mcp-servers/${encodeURIComponent(id)}/stop`,
    { method: "POST" },
  );
}

// ---------------------------------------------------------------------------
// Workspace-scoped reads and writes (`.litecode/*` of one workspace)
// ---------------------------------------------------------------------------

export async function getWorkspaceEngines(
  workspaceId: string,
): Promise<WorkspaceEnginesDoc> {
  return requestJson<WorkspaceEnginesDoc>(
    `${settingsBase(workspaceId)}/engines`,
  );
}

export async function putWorkspaceEngines(
  workspaceId: string,
  body: WorkspaceEnginesDoc,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `${settingsBase(workspaceId)}/engines`,
    jsonInit("PUT", body),
  );
}

export async function getWorkspaceExcludes(
  workspaceId: string,
): Promise<WorkspaceExcludes> {
  return requestJson<WorkspaceExcludes>(
    `${settingsBase(workspaceId)}/excludes`,
  );
}

export async function putWorkspaceExcludes(
  workspaceId: string,
  body: WorkspaceExcludesLists,
): Promise<WorkspaceExcludes> {
  return requestJson<WorkspaceExcludes>(
    `${settingsBase(workspaceId)}/excludes`,
    jsonInit("PUT", body),
  );
}

export async function getWorkspaceMcpServers(
  workspaceId: string,
): Promise<McpServerItem[]> {
  const data = await requestJson<{ servers?: McpServerItem[] }>(
    `${settingsBase(workspaceId)}/mcp-servers`,
  );
  return data.servers ?? [];
}

export async function putWorkspaceMcpServer(
  workspaceId: string,
  id: string,
  def: McpServerDefinition,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `${settingsBase(workspaceId)}/mcp-servers/${encodeURIComponent(id)}`,
    jsonInit("PUT", def),
  );
}

export async function deleteWorkspaceMcpServer(
  workspaceId: string,
  id: string,
): Promise<RevisionResponse> {
  return requestJson<RevisionResponse>(
    `${settingsBase(workspaceId)}/mcp-servers/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
}

export async function startWorkspaceMcpServer(
  workspaceId: string,
  id: string,
): Promise<McpProbeResult> {
  return requestJson<McpProbeResult>(
    `${settingsBase(workspaceId)}/mcp-servers/${encodeURIComponent(id)}/start`,
    { method: "POST" },
  );
}

export async function restartWorkspaceMcpServer(
  workspaceId: string,
  id: string,
): Promise<McpProbeResult> {
  return requestJson<McpProbeResult>(
    `${settingsBase(workspaceId)}/mcp-servers/${encodeURIComponent(id)}/restart`,
    { method: "POST" },
  );
}

export async function stopWorkspaceMcpServer(
  workspaceId: string,
  id: string,
): Promise<McpProbeResult> {
  return requestJson<McpProbeResult>(
    `${settingsBase(workspaceId)}/mcp-servers/${encodeURIComponent(id)}/stop`,
    { method: "POST" },
  );
}

// ---------------------------------------------------------------------------
// Shared projections
// ---------------------------------------------------------------------------

/** True when the backend card declares an ALL/SAFE dial. */
export function isConfigurableTool(tool: {
  permission_surface?: PermissionSurface;
}): boolean {
  return tool.permission_surface === "preset";
}

export function presetToolIds(
  tools: readonly { id: string; permission_surface?: PermissionSurface }[],
): Set<string> {
  return new Set(
    tools.filter((tool) => tool.permission_surface === "preset").map((tool) => tool.id),
  );
}

export interface AgentListItem {
  id: string;
  role: AgentRole;
  description: string;
  allowed_subagents: string[];
  /** Spec-backed agent: identity, prompt, and core tools are system-tuned. */
  builtin?: boolean;
}

/** One card writes one binding row. */
export function applyToolEnabled(
  tools: Record<string, AgentToolBinding>,
  toolId: string,
  enabled: boolean,
  presetIds: ReadonlySet<string> = new Set(),
): Record<string, AgentToolBinding> {
  const current = tools[toolId] ?? {
    enabled: false,
    preset: presetIds.has(toolId) ? "ALL" : null,
  };
  return { ...tools, [toolId]: { ...current, enabled } };
}

const AGENT_IDS_STORAGE_KEY = "litecode:settingsAgentIds";

export function storeAgentIds(ids: string[]): void {
  sessionStorage.setItem(
    AGENT_IDS_STORAGE_KEY,
    JSON.stringify([...new Set(ids)]),
  );
}

/** Load configurable agent ids from the settings API. */
export async function loadSettingsAgentIds(): Promise<string[]> {
  const agents = await getAgents();
  const ids = agents
    .filter((a) => a.role === "primary" || a.role === "subagent")
    .map((a) => a.id);
  const unique = [...new Set(ids)].sort((a, b) => {
    if (a === "default") return -1;
    if (b === "default") return 1;
    return a.localeCompare(b);
  });
  storeAgentIds(unique.length > 0 ? unique : ["default"]);
  return unique.length > 0 ? unique : ["default"];
}


// ---- Isomorphic Declarative Layer API (settings.json models, rules, skills, plugins) ----

export type LayerSource = "builtin" | "global" | "workspace";

export interface LayerRuleItem {
  id: string;
  path: string;
  paths: string[];
  always: boolean;
  source: LayerSource;
  overridden: boolean;
}

export interface LayerSkillItem {
  id: string;
  name: string;
  description: string;
  path: string;
  source: LayerSource;
  overridden: boolean;
}

export interface LayerPluginItem {
  id: string;
  name: string;
  enabled: boolean;
  path: string;
  source: LayerSource;
  mcp_count: number;
  apps_count: number;
  rules_count: number;
  skills_count: number;
}

export interface LayerErrorItem {
  source: string;
  path: string;
  message: string;
}

export interface LayerAgentInfo {
  id: string;
  role: "primary" | "subagent";
  description: string;
  model_ref: string;
  effective_model_ref: string;
  inherited: boolean;
}

export interface LayerExtensionItem {
  kind: "mcp" | "app" | "rule" | "skill";
  id: string;
  summary: string;
  config: string;
  path: string;
}

export interface LayerExtensionGroup {
  id: string;
  name: string;
  description: string;
  source: LayerSource;
  enabled: boolean;
  toggleable: boolean;
  path: string;
  items: LayerExtensionItem[];
}

export interface LayerResponse {
  scope: "global" | "workspace";
  dir: string;
  global_dir?: string;
  agents: LayerAgentInfo[];
  models: Record<string, string>;
  effective_models: Record<string, string>;
  extensions: LayerExtensionGroup[];
  rules: LayerRuleItem[];
  skills: LayerSkillItem[];
  plugins: LayerPluginItem[];
  errors: LayerErrorItem[];
}

function layerBaseUrl(workspaceId?: string | null): string {
  return workspaceId
    ? `/api/workspaces/${encodeURIComponent(workspaceId)}/settings/layer`
    : "/api/settings/layer";
}

export async function fetchLayer(
  workspaceId?: string | null,
): Promise<LayerResponse> {
  const res = await apiFetch(layerBaseUrl(workspaceId));
  if (!res.ok) {
    throw new Error(`Failed to load config layer (${res.status})`);
  }
  return (await res.json()) as LayerResponse;
}

export async function putLayerModels(
  models: Record<string, string>,
  workspaceId?: string | null,
): Promise<void> {
  const res = await apiFetch(`${layerBaseUrl(workspaceId)}/models`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ models }),
  });
  if (!res.ok) {
    const text = await res.text().catch(() => "");
    throw new Error(text || `Failed to save models (${res.status})`);
  }
}

export async function setLayerPluginEnabled(
  id: string,
  enabled: boolean,
  workspaceId?: string | null,
): Promise<void> {
  const res = await apiFetch(
    `${layerBaseUrl(workspaceId)}/plugins/${encodeURIComponent(id)}/enabled`,
    {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ enabled }),
    },
  );
  if (!res.ok) {
    const text = await res.text().catch(() => "");
    throw new Error(text || `Failed to update plugin (${res.status})`);
  }
}
