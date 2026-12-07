import { create } from "zustand";

import {
  deleteCustomProvider,
  deleteGlobalCustomSuite,
  deleteGlobalCustomTool,
  deleteGlobalMcpServer,
  deleteProviderKey,
  deleteWorkspaceCustomSuite,
  deleteWorkspaceCustomTool,
  deleteWorkspaceMcpServer,
  getAgent,
  getAvailableTools,
  getGlobalCustomTools,
  getGlobalMcpServers,
  getLlmSettings,
  getLogSettings,
  getSettingsSummary,
  getWebSearch,
  getWorkspaceCustomTools,
  getWorkspaceEngines,
  getWorkspaceExcludes,
  getWorkspaceMcpServers,
  loadSettingsAgentIds,
  putAgent,
  putGlobalCustomSuite,
  putGlobalCustomTool,
  putGlobalMcpServer,
  putLogSettings,
  postCustomProvider,
  putCustomProvider,
  putModelEnabled,
  putProviderKey,
  putWebSearch,
  putWorkspaceCustomSuite,
  putWorkspaceCustomTool,
  putWorkspaceEngines,
  putWorkspaceExcludes,
  putWorkspaceMcpServer,
  restartGlobalMcpServer,
  restartWorkspaceMcpServer,
  startGlobalMcpServer,
  startWorkspaceMcpServer,
  stopGlobalMcpServer,
  stopWorkspaceMcpServer,
  SettingsApiError,
  type AgentProfile,
  type AvailableTool,
  type CustomSuiteDefinition,
  type CustomProviderInput,
  type CustomProviderUpdate,
  type CustomToolsDoc,
  type CustomToolDefinition,
  type LlmSettings,
  type LogSettings,
  type McpProbeResult,
  type McpServerDefinition,
  type SettingsSummary,
  type WebSearchView,
  type WorkspaceEnginesDoc,
  type WorkspaceExcludesLists,
} from "../api/settings";
import type { SettingsChanged } from "../api/types";
import type { WorkspaceChangeKind } from "../api/workspace";
import { useWorkspaceStore } from "./workspaceStore";
import { isTurnBusy } from "./turnActivity";
import { useToastStore } from "./toastStore";
import { noteTransportReady } from "../lib/centreChat";
import { whenCentreSettled } from "../lib/centreSettle";
import { whenIdle } from "../lib/idle";
import { noteHello } from "../lib/firstRun";
import {
  flushRegisteredSettings,
  SETTINGS_PERSIST_ERROR_CHANNEL,
  type PersistStatus,
} from "../lib/settingsPersist";
import i18n from "../i18n";
import {
  documentIsFresh,
  emptyWorkspaceBucket,
  EXCLUDES_CLOCK,
  isGlobalSection,
  SECTION_DOCUMENTS,
  sectionNeedsSkeleton,
  settingsDocsForEvent,
  splitMcpListing,
  suitesOf,
  WORKSPACE_DOCUMENTS,
  workspaceDocsForEvent,
  type GlobalSettingsSection,
  type McpDefItem,
  type McpRuntimeMap,
  type PersistDocKey,
  type SettingsDocClock,
  type SettingsDocument,
  type SettingsSection,
  type WorkspaceSettingsBucket,
  type WorkspaceSettingsDocument,
} from "./settingsDocuments";

export type {
  GlobalSettingsSection,
  PersistStatus,
  SettingsSection,
  WorkspaceSettingsBucket,
};
export { sectionNeedsSkeleton };

/** Deep-link extras for `openSettings` / `setSection`. */
export interface SettingsOpenOpts {
  /** Row id a page should centre and highlight once its data is loaded. */
  anchor?: string;
}

interface SettingsStoreState {
  open: boolean;
  section: SettingsSection;
  /** Workspace page selector; the page identity for the whole workspace block. */
  selectedWorkspaceId: string | null;
  /** Workspace currently being auto-mounted from a cold nav row. */
  mountingWorkspaceId: string | null;
  /** Pending row to centre in the page (consumed by that page). */
  focusAnchor: string | null;
  revision: number;
  summary: SettingsSummary | null;
  /** Catalog + credentials + active models, from `GET /api/settings/llm`. */
  llm: LlmSettings | null;
  websearch: WebSearchView | null;
  availableTools: AvailableTool[] | null;
  /** Install-wide custom-tool document. */
  globalCustomTools: CustomToolsDoc | null;
  globalCustomSuites: Record<string, CustomSuiteDefinition> | null;
  globalMcpDefs: McpDefItem[];
  globalMcpRuntime: McpRuntimeMap;
  agentIds: string[];
  selectedAgentId: string;
  agents: Record<string, AgentProfile>;
  log: LogSettings | null;
  loadError: string | null;
  persistByDoc: Partial<Record<PersistDocKey, PersistStatus>>;
  docClock: SettingsDocClock;
  /** One bucket per workspace; nothing here is shared with the global scope. */
  byWorkspace: Record<string, WorkspaceSettingsBucket>;
}

interface SettingsStore extends SettingsStoreState {
  openSettings: (section?: SettingsSection, opts?: SettingsOpenOpts) => void;
  /** Switch to one workspace's page, mounting it first when the row is cold. */
  openWorkspaceSettings: (workspaceId: string) => Promise<void>;
  closeSettings: () => Promise<void>;
  setSection: (section: SettingsSection, opts?: SettingsOpenOpts) => Promise<void>;
  consumeFocusAnchor: () => void;
  setPersistStatus: (doc: PersistDocKey, status: PersistStatus) => void;
  persistStatusFor: (doc: PersistDocKey) => PersistStatus;
  setRevision: (revision: number) => void;
  onRemoteSettingsChanged: (event: SettingsChanged) => void;
  handleWorkspaceChange: (
    paths: string[],
    kind: WorkspaceChangeKind,
    workspaceId?: string,
  ) => void;
  /** Fetch the summary at hello and run first-run. */
  noteWorkspaceReady: () => Promise<void>;
  ensureSectionLoaded: (
    section: SettingsSection,
    force?: boolean,
  ) => Promise<void>;
  /** Load one workspace bucket (`engines`, `excludes`, `mcp`, `customTools`). */
  ensureWorkspaceLoaded: (workspaceId: string, force?: boolean) => Promise<void>;
  refreshAgents: () => Promise<void>;
  setSelectedAgentId: (id: string) => void;
  saveProviderKey: (providerId: string, apiKey: string) => Promise<void>;
  removeProviderKey: (providerId: string) => Promise<void>;
  addCustomProvider: (input: CustomProviderInput) => Promise<void>;
  updateCustomProvider: (
    providerId: string,
    input: CustomProviderUpdate,
  ) => Promise<void>;
  removeCustomProvider: (providerId: string) => Promise<void>;
  /** Switch one catalog model on or off for every picker. */
  setModelEnabled: (modelRef: string, enabled: boolean) => Promise<void>;
  saveWebSearch: (body: { api_key?: string }) => Promise<void>;
  /** Omit `workspaceId` for the install-wide document; pass one for `.litecode`. */
  saveCustomTool: (
    id: string,
    def: CustomToolDefinition,
    workspaceId?: string,
  ) => Promise<void>;
  removeCustomTool: (id: string, workspaceId?: string) => Promise<void>;
  saveCustomSuite: (
    id: string,
    def: CustomSuiteDefinition,
    workspaceId?: string,
  ) => Promise<void>;
  removeCustomSuite: (id: string, workspaceId?: string) => Promise<void>;
  saveMcpServer: (
    id: string,
    def: McpServerDefinition,
    workspaceId?: string,
  ) => Promise<void>;
  removeMcpServer: (id: string, workspaceId?: string) => Promise<void>;
  startMcpServer: (
    id: string,
    workspaceId?: string,
  ) => Promise<McpProbeResult>;
  restartMcpServer: (
    id: string,
    workspaceId?: string,
  ) => Promise<McpProbeResult>;
  stopMcpServer: (id: string, workspaceId?: string) => Promise<McpProbeResult>;
  saveAgent: (id: string, profile: AgentProfile) => Promise<void>;
  saveLog: (level: string | null) => Promise<void>;
  saveExcludes: (
    body: WorkspaceExcludesLists,
    workspaceId: string,
  ) => Promise<void>;
  saveEngines: (
    file: WorkspaceEnginesDoc,
    workspaceId: string,
  ) => Promise<void>;
}

let loadFlight = 0;
const workspaceFlights = new Map<string, number>();

function handleSaveError(err: unknown): void {
  if (err instanceof SettingsApiError && err.isTurnBlocked) {
    useToastStore
      .getState()
      .showToast(
        i18n.t("settings.toasts.cannotSaveWhileTurn"),
        "error",
        5000,
        SETTINGS_PERSIST_ERROR_CHANNEL,
      );
    return;
  }
  const message = err instanceof Error ? err.message : i18n.t("settings.toasts.saveFailed");
  if (message === "turn_in_progress") {
    useToastStore
      .getState()
      .showToast(
        i18n.t("settings.toasts.cannotSaveWhileTurn"),
        "error",
        5000,
        SETTINGS_PERSIST_ERROR_CHANNEL,
      );
    return;
  }
  useToastStore
    .getState()
    .showToast(message, "error", 5000, SETTINGS_PERSIST_ERROR_CHANNEL);
}

async function withTurnGuard<T>(
  fn: () => Promise<T>,
  opts?: { silentError?: boolean },
): Promise<T> {
  if (isTurnBusy()) {
    const err = new SettingsApiError(409, "turn_in_progress");
    if (!opts?.silentError) handleSaveError(err);
    throw err;
  }
  try {
    return await fn();
  } catch (err) {
    if (!opts?.silentError) handleSaveError(err);
    throw err;
  }
}

/** A workspace commit is blocked by its own turns, not by an unrelated one. */
export function workspaceTurnRunning(workspaceId: string): boolean {
  return isTurnBusy(workspaceId);
}

async function withWorkspaceTurnGuard<T>(
  workspaceId: string,
  fn: () => Promise<T>,
): Promise<T> {
  if (workspaceTurnRunning(workspaceId)) {
    const err = new SettingsApiError(409, "turn_in_progress");
    handleSaveError(err);
    throw err;
  }
  try {
    return await fn();
  } catch (err) {
    handleSaveError(err);
    throw err;
  }
}

function stampClock(
  clock: SettingsDocClock,
  docs: readonly (SettingsDocument | WorkspaceSettingsDocument)[],
  revision: number,
): SettingsDocClock {
  const next = { ...clock };
  for (const doc of docs) {
    next[doc] = doc === "excludes" ? EXCLUDES_CLOCK : revision;
  }
  return next;
}

function bucketOf(
  state: SettingsStoreState,
  workspaceId: string,
): WorkspaceSettingsBucket {
  return state.byWorkspace[workspaceId] ?? emptyWorkspaceBucket();
}

function patchMcpRuntime(
  current: McpRuntimeMap | null,
  id: string,
  result: McpProbeResult,
): McpRuntimeMap {
  return {
    ...(current ?? {}),
    [id]: { status: result.status, tools: result.tools, error: result.error },
  };
}

export const useSettingsStore = create<SettingsStore>((set, get) => {
  function setBucket(
    workspaceId: string,
    patch: Partial<WorkspaceSettingsBucket>,
  ): void {
    set((state) => ({
      byWorkspace: {
        ...state.byWorkspace,
        [workspaceId]: { ...bucketOf(state, workspaceId), ...patch },
      },
    }));
  }

  async function loadGlobalDocuments(
    docs: readonly SettingsDocument[],
    opts: { forceRevisioned: boolean },
  ): Promise<void> {
    const state = get();
    const needed = [...new Set(docs)].filter(
      (doc) => opts.forceRevisioned || !documentIsFresh(doc, state),
    );
    if (needed.length === 0) return;

    const patch: Partial<SettingsStoreState> = {};
    const stamped: SettingsDocument[] = [];
    const tasks: Promise<void>[] = [];

    const run = (doc: SettingsDocument, work: () => Promise<void>) => {
      if (!needed.includes(doc)) return;
      stamped.push(doc);
      tasks.push(work());
    };

    run("summary", async () => {
      const summary = await getSettingsSummary();
      patch.summary = summary;
      patch.revision = summary.revision;
    });
    run("llm", async () => {
      patch.llm = await getLlmSettings();
    });
    run("availableTools", async () => {
      patch.availableTools = await getAvailableTools();
    });
    run("customTools", async () => {
      const doc = await getGlobalCustomTools();
      patch.globalCustomTools = doc;
      patch.globalCustomSuites = suitesOf(doc);
    });
    run("mcp", async () => {
      const listing = splitMcpListing(await getGlobalMcpServers());
      patch.globalMcpDefs = listing.mcpDefs;
      patch.globalMcpRuntime = listing.mcpRuntime;
    });
    run("log", async () => {
      patch.log = await getLogSettings();
    });
    run("websearch", async () => {
      patch.websearch = await getWebSearch();
    });
    run("agents", async () => {
      const agentIds = await loadSettingsAgentIds();
      const agents: Record<string, AgentProfile> = {};
      await Promise.all(
        agentIds.map(async (id) => {
          agents[id] = await getAgent(id);
        }),
      );
      patch.agentIds = agentIds;
      patch.agents = agents;
      const selected = get().selectedAgentId;
      patch.selectedAgentId = agentIds.includes(selected)
        ? selected
        : (agentIds[0] ?? "default");
    });

    await Promise.all(tasks);
    const revision = patch.revision ?? get().revision;
    set({
      ...patch,
      revision,
      docClock: stampClock(get().docClock, stamped, revision),
    });
  }

  async function loadWorkspaceDocuments(
    workspaceId: string,
    docs: readonly WorkspaceSettingsDocument[],
    force: boolean,
  ): Promise<void> {
    const bucket = bucketOf(get(), workspaceId);
    const revision = get().revision;
    const needed = [...new Set(docs)].filter(
      (doc) => force || !documentIsFresh(doc, { revision, docClock: bucket.docClock }),
    );
    if (needed.length === 0) return;

    const patch: Partial<WorkspaceSettingsBucket> = {};
    const tasks: Promise<void>[] = [];
    const run = (doc: WorkspaceSettingsDocument, work: () => Promise<void>) => {
      if (!needed.includes(doc)) return;
      tasks.push(work());
    };

    run("engines", async () => {
      patch.engines = await getWorkspaceEngines(workspaceId);
    });
    run("excludes", async () => {
      patch.excludes = await getWorkspaceExcludes(workspaceId);
    });
    run("customTools", async () => {
      const doc = await getWorkspaceCustomTools(workspaceId);
      patch.customTools = doc;
      patch.customSuites = suitesOf(doc);
    });
    run("mcp", async () => {
      const listing = splitMcpListing(await getWorkspaceMcpServers(workspaceId));
      patch.mcpDefs = listing.mcpDefs;
      patch.mcpRuntime = listing.mcpRuntime;
    });

    await Promise.all(tasks);
    const current = bucketOf(get(), workspaceId);
    setBucket(workspaceId, {
      ...patch,
      docClock: stampClock(current.docClock, needed, get().revision),
    });
  }

  /** Refresh one workspace bucket plus the aggregated catalog after a write. */
  async function refreshAfterWorkspaceWrite(
    workspaceId: string,
    revision: number,
  ): Promise<void> {
    const [availableTools, engines, customTools, mcpList, excludes] =
      await Promise.all([
        getAvailableTools(),
        getWorkspaceEngines(workspaceId),
        getWorkspaceCustomTools(workspaceId),
        getWorkspaceMcpServers(workspaceId),
        getWorkspaceExcludes(workspaceId),
      ]);
    const listing = splitMcpListing(mcpList);
    const bucket = bucketOf(get(), workspaceId);
    set((state) => ({
      revision,
      availableTools,
      byWorkspace: {
        ...state.byWorkspace,
        [workspaceId]: {
          ...bucket,
          engines,
          excludes,
          customTools,
          customSuites: suitesOf(customTools),
          mcpDefs: listing.mcpDefs,
          mcpRuntime: listing.mcpRuntime,
          error: null,
          docClock: stampClock(
            bucket.docClock,
            WORKSPACE_DOCUMENTS,
            revision,
          ),
        },
      },
    }));
  }

  async function refreshGlobalCustomTools(revision: number): Promise<void> {
    const [doc, availableTools] = await Promise.all([
      getGlobalCustomTools(),
      getAvailableTools(),
    ]);
    set({
      revision,
      availableTools,
      globalCustomTools: doc,
      globalCustomSuites: suitesOf(doc),
      docClock: stampClock(
        get().docClock,
        ["customTools", "availableTools"],
        revision,
      ),
    });
  }

  async function refreshGlobalMcp(revision: number): Promise<void> {
    const [servers, availableTools] = await Promise.all([
      getGlobalMcpServers(),
      getAvailableTools(),
    ]);
    const listing = splitMcpListing(servers);
    set({
      revision,
      availableTools,
      globalMcpDefs: listing.mcpDefs,
      globalMcpRuntime: listing.mcpRuntime,
      docClock: stampClock(get().docClock, ["mcp", "availableTools"], revision),
    });
  }

  return {
    open: false,
    section: "connection",
    selectedWorkspaceId: null,
    mountingWorkspaceId: null,
    focusAnchor: null,
    revision: 0,
    summary: null,
    llm: null,
    websearch: null,
    availableTools: null,
    globalCustomTools: null,
    globalCustomSuites: null,
    globalMcpDefs: [],
    globalMcpRuntime: {},
    agentIds: ["default"],
    selectedAgentId: "default",
    agents: {},
    log: null,
    loadError: null,
    persistByDoc: {},
    docClock: {},
    byWorkspace: {},

    openSettings: (section = "connection", opts) => {
      if (!isGlobalSection(section)) {
        const workspaceId =
          get().selectedWorkspaceId ??
          useWorkspaceStore.getState().activeWorkspaceId;
        if (workspaceId) {
          void get().openWorkspaceSettings(workspaceId);
          return;
        }
        section = "connection";
      }
      const wasOpen = get().open;
      // Closed → open: drop clocks so the first GET runs even if generation did
      // not move (external `.litecode` edits). Stay-open jumps keep drafts.
      set({
        open: true,
        section,
        focusAnchor: opts?.anchor ?? null,
        loadError: null,
        ...(wasOpen ? {} : { docClock: {} }),
      });
      void get().ensureSectionLoaded(section);
    },

    openWorkspaceSettings: async (workspaceId) => {
      // Navigation, so a half-typed draft must land before the page swaps.
      await flushRegisteredSettings();
      set({
        open: true,
        section: "workspace",
        selectedWorkspaceId: workspaceId,
        mountingWorkspaceId: null,
        focusAnchor: null,
        loadError: null,
      });

      const roster = useWorkspaceStore.getState().workspaces;
      const row = roster.find((entry) => entry.workspace_id === workspaceId);
      // Clicking a cold row mounts it right here: no second button, no
      // Dockview routing (settings is a floating surface).
      if (row && !row.mounted) {
        set({ mountingWorkspaceId: workspaceId });
        setBucket(workspaceId, { loading: true, error: null });
        try {
          const mountedId = await useWorkspaceStore.getState().mountOnly(row.root);
          if (!mountedId) throw new Error(i18n.t("settings.toasts.loadFailed"));
        } catch (err) {
          const message =
            err instanceof Error ? err.message : i18n.t("settings.toasts.loadFailed");
          set({ mountingWorkspaceId: null, loadError: message });
          setBucket(workspaceId, { loading: false, error: message });
          useToastStore.getState().showToast(message, "error");
          return;
        }
        set({ mountingWorkspaceId: null });
      }

      await get().ensureWorkspaceLoaded(workspaceId, true);
    },

    closeSettings: async () => {
      await flushRegisteredSettings();
      set({ open: false, persistByDoc: {} });
    },

    setSection: async (section, opts) => {
      const anchor = opts?.anchor ?? null;
      if (section === "workspace") {
        const workspaceId =
          get().selectedWorkspaceId ??
          useWorkspaceStore.getState().activeWorkspaceId;
        if (!workspaceId) return;
        if (get().section === section && get().selectedWorkspaceId === workspaceId) {
          set({ focusAnchor: anchor });
          return;
        }
        await get().openWorkspaceSettings(workspaceId);
        set({ focusAnchor: anchor });
        return;
      }
      if (get().section === section) {
        // Same page: the anchor still moves the focus (deep-link inside a page).
        set({ focusAnchor: anchor });
        return;
      }
      await flushRegisteredSettings();
      set({ section, focusAnchor: anchor, loadError: null });
      void get().ensureSectionLoaded(section);
    },

    consumeFocusAnchor: () => set({ focusAnchor: null }),

    setPersistStatus: (doc, persistStatus) => {
      const current = get().persistByDoc[doc] ?? "idle";
      if (current === persistStatus) return;
      set({ persistByDoc: { ...get().persistByDoc, [doc]: persistStatus } });
    },

    persistStatusFor: (doc) => get().persistByDoc[doc] ?? "idle",

    setRevision: (revision) => {
      const { revision: current, open } = get();
      set({ revision });
      if (!open) return;
      if (revision <= current) return;
      const section = get().section;
      if (isGlobalSection(section)) {
        void loadGlobalDocuments(SECTION_DOCUMENTS[section], {
          forceRevisioned: true,
        }).catch(() => {
          // The stale clock stays invalid; the next page load retries.
        });
        return;
      }
      const workspaceId = get().selectedWorkspaceId;
      if (workspaceId) void get().ensureWorkspaceLoaded(workspaceId, true);
    },

    onRemoteSettingsChanged: (event) => {
      set({ summary: event.summary, revision: event.revision });
      if (event.summary.restart_required) {
        useToastStore
          .getState()
          .showToast(i18n.t("settings.toasts.restartToApply"), "info");
      } else if (event.summary.effective_next_turn && !get().open) {
        useToastStore
          .getState()
          .showToast(i18n.t("settings.toasts.effectiveNextTurn"), "success");
      }
      if (!get().open) return;

      // A workspace commit only moves the generation, so the owning bucket's
      // clock goes stale on its own; drop the ones this event actually touches.
      const workspaceDocs = workspaceDocsForEvent(event.docs);
      if (workspaceDocs.length > 0) {
        set((state) => {
          const byWorkspace: Record<string, WorkspaceSettingsBucket> = {};
          for (const [id, bucket] of Object.entries(state.byWorkspace)) {
            const docClock = { ...bucket.docClock };
            for (const doc of workspaceDocs) delete docClock[doc];
            byWorkspace[id] = { ...bucket, docClock };
          }
          return { byWorkspace };
        });
        const workspaceId = get().selectedWorkspaceId;
        if (get().section === "workspace" && workspaceId) {
          void get().ensureWorkspaceLoaded(workspaceId, true);
        }
      }

      const mapped = settingsDocsForEvent(event.docs);
      if (mapped.length === 0) return;
      void loadGlobalDocuments(mapped, { forceRevisioned: true }).catch(() => {
        // A stale clock stays invalid; the next page load retries.
      });
    },

    handleWorkspaceChange: (paths, _kind, workspaceId) => {
      // Settings drafts hydrate only from gate commits (`settings/changed`).
      // The capability catalog is different: `.litecode` can change outside
      // the writer, so invalidate/refetch it without touching any draft.
      const catalogChanged = paths.some((path) => {
        const normalized = path.replaceAll("\\", "/");
        return (
          normalized.endsWith(".litecode/custom_tools.json") ||
          normalized.endsWith(".litecode/mcp.json")
        );
      });
      const excludesChanged = paths.some((path) =>
        path.replaceAll("\\", "/").endsWith(".litecode/excludes.json"),
      );
      if (!catalogChanged && !excludesChanged) return;

      set((state) => {
        const docClock = { ...state.docClock };
        if (catalogChanged) delete docClock.availableTools;
        const byWorkspace = { ...state.byWorkspace };
        if (workspaceId) {
          const bucket = bucketOf(state, workspaceId);
          const nextClock = { ...bucket.docClock };
          if (catalogChanged) {
            delete nextClock.customTools;
            delete nextClock.mcp;
          }
          if (excludesChanged) delete nextClock.excludes;
          byWorkspace[workspaceId] = { ...bucket, docClock: nextClock };
        }
        return { docClock, byWorkspace };
      });

      if (catalogChanged && get().open && get().section === "agents") {
        void loadGlobalDocuments(["availableTools"], {
          forceRevisioned: true,
        }).catch(() => {
          // The stale clock stays invalid; the next page load retries.
        });
      }
    },

    noteWorkspaceReady: async () => {
      // Socket is up. An empty centre opens a chat without waiting on the
      // summary — a failed fetch must not leave the grid blank.
      noteTransportReady();
      // The summary (first-run → Provider page) waits until the centre has
      // settled and the browser is idle; it is not first-screen work.
      await whenCentreSettled();
      await whenIdle();
      try {
        const summary = await getSettingsSummary();
        set({
          summary,
          revision: summary.revision,
          docClock: stampClock(get().docClock, ["summary"], summary.revision),
        });
        // First-run combo: no key → Provider page. See lib/firstRun.
        noteHello(summary);
      } catch {
        // Connect path already surfaces transport errors elsewhere.
      }
    },

    ensureSectionLoaded: async (section, force = false) => {
      if (!isGlobalSection(section)) {
        const workspaceId = get().selectedWorkspaceId;
        if (workspaceId) await get().ensureWorkspaceLoaded(workspaceId, force);
        return;
      }
      const docs = SECTION_DOCUMENTS[section];
      if (docs.length === 0) return;
      const flight = ++loadFlight;
      const requested = section;
      try {
        await loadGlobalDocuments(docs, { forceRevisioned: force });
        if (get().section === requested && flight === loadFlight) {
          set({ loadError: null });
        }
      } catch (err) {
        if (get().section !== requested || flight !== loadFlight) return;
        const message =
          err instanceof Error ? err.message : i18n.t("settings.toasts.loadFailed");
        set({ loadError: message });
        useToastStore.getState().showToast(message, "error");
      }
    },

    ensureWorkspaceLoaded: async (workspaceId, force = false) => {
      const flight = (workspaceFlights.get(workspaceId) ?? 0) + 1;
      workspaceFlights.set(workspaceId, flight);
      setBucket(workspaceId, { loading: true });
      try {
        await loadWorkspaceDocuments(workspaceId, WORKSPACE_DOCUMENTS, force);
        if (workspaceFlights.get(workspaceId) !== flight) return;
        setBucket(workspaceId, { loading: false, error: null });
        if (
          get().section === "workspace" &&
          get().selectedWorkspaceId === workspaceId
        ) {
          set({ loadError: null });
        }
      } catch (err) {
        if (workspaceFlights.get(workspaceId) !== flight) return;
        const message =
          err instanceof Error ? err.message : i18n.t("settings.toasts.loadFailed");
        setBucket(workspaceId, { loading: false, error: message });
        if (
          get().section === "workspace" &&
          get().selectedWorkspaceId === workspaceId
        ) {
          set({ loadError: message });
          useToastStore.getState().showToast(message, "error");
        }
      }
    },

    refreshAgents: async () => {
      await loadGlobalDocuments(["agents"], { forceRevisioned: true });
    },

    setSelectedAgentId: (id) => set({ selectedAgentId: id }),

    saveProviderKey: (providerId, apiKey) =>
      withTurnGuard(async () => {
        const key = apiKey.trim();
        // Defense in depth: the page never schedules an empty draft, and the
        // backend answers 400 for one — catch it before the request.
        if (!key) {
          throw new SettingsApiError(
            400,
            "empty_api_key",
            "API key must not be empty",
          );
        }
        const { revision } = await putProviderKey(providerId, key);
        const llm = await getLlmSettings();
        set({
          revision,
          llm,
          docClock: stampClock(get().docClock, ["llm"], revision),
        });
      }),

    removeProviderKey: (providerId) =>
      withTurnGuard(async () => {
        const { revision } = await deleteProviderKey(providerId);
        const llm = await getLlmSettings();
        set({
          revision,
          llm,
          docClock: stampClock(get().docClock, ["llm"], revision),
        });
      }),

    addCustomProvider: (input) =>
      withTurnGuard(
        async () => {
          const { revision } = await postCustomProvider(input);
          const llm = await getLlmSettings();
          set({
            revision,
            llm,
            docClock: stampClock(get().docClock, ["llm"], revision),
          });
        },
        { silentError: true },
      ),

    updateCustomProvider: (providerId, input) =>
      withTurnGuard(
        async () => {
          const { revision } = await putCustomProvider(providerId, input);
          const llm = await getLlmSettings();
          set({
            revision,
            llm,
            docClock: stampClock(get().docClock, ["llm"], revision),
          });
        },
        { silentError: true },
      ),

    removeCustomProvider: (providerId) =>
      withTurnGuard(async () => {
        const { revision } = await deleteCustomProvider(providerId);
        const llm = await getLlmSettings();
        set({
          revision,
          llm,
          docClock: stampClock(get().docClock, ["llm"], revision),
        });
      }),

    setModelEnabled: (modelRef, enabled) =>
      withTurnGuard(async () => {
        const { revision } = await putModelEnabled(modelRef, enabled);
        const llm = await getLlmSettings();
        set({
          revision,
          llm,
          docClock: stampClock(get().docClock, ["llm"], revision),
        });
      }),

    saveWebSearch: (body) =>
      withTurnGuard(async () => {
        const { revision } = await putWebSearch(body);
        const websearch = await getWebSearch();
        set({
          revision,
          websearch,
          docClock: stampClock(get().docClock, ["websearch"], revision),
        });
      }),

    saveCustomTool: (id, def, workspaceId) =>
      (workspaceId
        ? withWorkspaceTurnGuard(workspaceId, async () => {
            const { revision } = await putWorkspaceCustomTool(
              workspaceId,
              id,
              def,
            );
            await refreshAfterWorkspaceWrite(workspaceId, revision);
          })
        : withTurnGuard(async () => {
            const { revision } = await putGlobalCustomTool(id, def);
            await refreshGlobalCustomTools(revision);
          })),

    removeCustomTool: (id, workspaceId) =>
      (workspaceId
        ? withWorkspaceTurnGuard(workspaceId, async () => {
            const { revision } = await deleteWorkspaceCustomTool(workspaceId, id);
            await refreshAfterWorkspaceWrite(workspaceId, revision);
            await get().refreshAgents();
          })
        : withTurnGuard(async () => {
            const { revision } = await deleteGlobalCustomTool(id);
            await refreshGlobalCustomTools(revision);
            await get().refreshAgents();
          })),

    saveCustomSuite: (id, def, workspaceId) =>
      (workspaceId
        ? withWorkspaceTurnGuard(workspaceId, async () => {
            const { revision } = await putWorkspaceCustomSuite(
              workspaceId,
              id,
              def,
            );
            await refreshAfterWorkspaceWrite(workspaceId, revision);
          })
        : withTurnGuard(async () => {
            const { revision } = await putGlobalCustomSuite(id, def);
            await refreshGlobalCustomTools(revision);
          })),

    removeCustomSuite: (id, workspaceId) =>
      (workspaceId
        ? withWorkspaceTurnGuard(workspaceId, async () => {
            const { revision } = await deleteWorkspaceCustomSuite(workspaceId, id);
            await refreshAfterWorkspaceWrite(workspaceId, revision);
            await get().refreshAgents();
          })
        : withTurnGuard(async () => {
            const { revision } = await deleteGlobalCustomSuite(id);
            await refreshGlobalCustomTools(revision);
            await get().refreshAgents();
          })),

    saveMcpServer: (id, def, workspaceId) =>
      (workspaceId
        ? withWorkspaceTurnGuard(workspaceId, async () => {
            const { revision } = await putWorkspaceMcpServer(
              workspaceId,
              id,
              def,
            );
            await refreshAfterWorkspaceWrite(workspaceId, revision);
          })
        : withTurnGuard(async () => {
            const { revision } = await putGlobalMcpServer(id, def);
            await refreshGlobalMcp(revision);
          })),

    removeMcpServer: (id, workspaceId) =>
      (workspaceId
        ? withWorkspaceTurnGuard(workspaceId, async () => {
            const { revision } = await deleteWorkspaceMcpServer(workspaceId, id);
            await refreshAfterWorkspaceWrite(workspaceId, revision);
            await get().refreshAgents();
          })
        : withTurnGuard(async () => {
            const { revision } = await deleteGlobalMcpServer(id);
            await refreshGlobalMcp(revision);
            await get().refreshAgents();
          })),

    startMcpServer: async (id, workspaceId) => {
      const result = workspaceId
        ? await startWorkspaceMcpServer(workspaceId, id)
        : await startGlobalMcpServer(id);
      if (workspaceId) {
        const bucket = bucketOf(get(), workspaceId);
        setBucket(workspaceId, {
          mcpRuntime: patchMcpRuntime(bucket.mcpRuntime, id, result),
        });
      } else {
        set((s) => ({
          globalMcpRuntime: patchMcpRuntime(s.globalMcpRuntime, id, result),
        }));
      }
      return result;
    },

    restartMcpServer: async (id, workspaceId) => {
      const result = workspaceId
        ? await restartWorkspaceMcpServer(workspaceId, id)
        : await restartGlobalMcpServer(id);
      if (workspaceId) {
        const bucket = bucketOf(get(), workspaceId);
        setBucket(workspaceId, {
          mcpRuntime: patchMcpRuntime(bucket.mcpRuntime, id, result),
        });
      } else {
        set((s) => ({
          globalMcpRuntime: patchMcpRuntime(s.globalMcpRuntime, id, result),
        }));
      }
      return result;
    },

    stopMcpServer: async (id, workspaceId) => {
      const result = workspaceId
        ? await stopWorkspaceMcpServer(workspaceId, id)
        : await stopGlobalMcpServer(id);
      if (workspaceId) {
        const bucket = bucketOf(get(), workspaceId);
        setBucket(workspaceId, {
          mcpRuntime: patchMcpRuntime(bucket.mcpRuntime, id, result),
        });
      } else {
        set((s) => ({
          globalMcpRuntime: patchMcpRuntime(s.globalMcpRuntime, id, result),
        }));
      }
      return result;
    },

    saveAgent: (id, profile) =>
      withTurnGuard(async () => {
        const { revision } = await putAgent(id, profile);
        // Read back only the saved agent so server normalization (role scope,
        // suite collapse) lands without turning a successful write into a
        // failed full refresh.
        const normalized = await getAgent(id).catch(() => profile);
        set((s) => ({
          revision,
          agents: { ...s.agents, [id]: normalized },
          docClock: stampClock(s.docClock, ["agents"], revision),
        }));
      }),

    saveLog: (level) =>
      withTurnGuard(async () => {
        const { revision } = await putLogSettings(level);
        set({
          revision,
          log: { level },
          docClock: stampClock(get().docClock, ["log"], revision),
        });
      }),

    saveExcludes: (body, workspaceId) =>
      withWorkspaceTurnGuard(workspaceId, async () => {
        const excludes = await putWorkspaceExcludes(workspaceId, body);
        const bucket = bucketOf(get(), workspaceId);
        setBucket(workspaceId, {
          excludes,
          docClock: stampClock(bucket.docClock, ["excludes"], get().revision),
        });
      }),

    saveEngines: (file, workspaceId) =>
      withWorkspaceTurnGuard(workspaceId, async () => {
        const saved = await putWorkspaceEngines(workspaceId, file);
        // Status cards refresh from the settings-changed event; never make a
        // successful engine write fail because a follow-up GET did.
        const bucket = bucketOf(get(), workspaceId);
        set((state) => ({
          revision: saved.revision,
          byWorkspace: {
            ...state.byWorkspace,
            [workspaceId]: {
              ...bucket,
              engines: {
                version: file.version,
                lsp: file.lsp,
                retrieval: file.retrieval,
              },
              docClock: stampClock(bucket.docClock, ["engines"], saved.revision),
            },
          },
        }));
      }),
  };
});
