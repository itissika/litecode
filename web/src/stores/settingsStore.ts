import { create } from "zustand";

import {
  deleteCustomProvider,
  deleteGlobalMcpServer,
  deleteProviderKey,
  deleteWorkspaceMcpServer,
  fetchLayer,
  getGlobalMcpServers,
  getLlmSettings,
  getLogSettings,
  getSettingsSummary,
  getWorkspaceEngines,
  getWorkspaceExcludes,
  getWorkspaceMcpServers,
  putGlobalMcpServer,
  putLayerModels,
  putLogSettings,
  postCustomProvider,
  putCustomProvider,
  putModelEnabled,
  putProviderKey,
  putWorkspaceEngines,
  putWorkspaceExcludes,
  putWorkspaceMcpServer,
  restartGlobalMcpServer,
  restartWorkspaceMcpServer,
  setLayerPluginEnabled,
  startGlobalMcpServer,
  startWorkspaceMcpServer,
  stopGlobalMcpServer,
  stopWorkspaceMcpServer,
  SettingsApiError,
  type CustomProviderInput,
  type CustomProviderUpdate,
  type LayerResponse,
  type LlmSettings,
  type LogSettings,
  type McpProbeResult,
  type McpServerDefinition,
  type SettingsSummary,
  type WorkspaceEnginesDoc,
  type WorkspaceEnginesPatch,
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
  layer: LayerResponse | null;
  globalMcpDefs: McpDefItem[];
  globalMcpRuntime: McpRuntimeMap;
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
  /** Load one workspace bucket (`engines`, `excludes`, `mcp`, `layer`). */
  ensureWorkspaceLoaded: (workspaceId: string, force?: boolean) => Promise<void>;
  loadLayer: (workspaceId?: string) => Promise<LayerResponse>;
  saveLayerModels: (models: Record<string, string>, workspaceId?: string) => Promise<void>;
  toggleLayerPlugin: (id: string, enabled: boolean, workspaceId?: string) => Promise<void>;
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
  /** Omit `workspaceId` for the install-wide document; pass one for `.litecode`. */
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
  saveLog: (level: string | null) => Promise<void>;
  saveExcludes: (
    body: WorkspaceExcludesLists,
    workspaceId: string,
  ) => Promise<void>;
  saveEngines: (
    patch: WorkspaceEnginesPatch,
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

/** Global writes are never blocked by workspace turns (config-commit contract). */
async function withTurnGuard<T>(
  fn: () => Promise<T>,
  opts?: { silentError?: boolean },
): Promise<T> {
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
    run("mcp", async () => {
      const listing = splitMcpListing(await getGlobalMcpServers());
      patch.globalMcpDefs = listing.mcpDefs;
      patch.globalMcpRuntime = listing.mcpRuntime;
    });
    run("layer", async () => {
      patch.layer = await fetchLayer();
    });
    run("log", async () => {
      patch.log = await getLogSettings();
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
    run("mcp", async () => {
      const listing = splitMcpListing(await getWorkspaceMcpServers(workspaceId));
      patch.mcpDefs = listing.mcpDefs;
      patch.mcpRuntime = listing.mcpRuntime;
    });
    run("layer", async () => {
      patch.layer = await fetchLayer(workspaceId);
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
    const [engines, mcpList, excludes, layer] = await Promise.all([
      getWorkspaceEngines(workspaceId),
      getWorkspaceMcpServers(workspaceId),
      getWorkspaceExcludes(workspaceId),
      fetchLayer(workspaceId).catch(() => bucketOf(get(), workspaceId).layer),
    ]);
    const listing = splitMcpListing(mcpList);
    const bucket = bucketOf(get(), workspaceId);
    set((state) => ({
      revision,
      byWorkspace: {
        ...state.byWorkspace,
        [workspaceId]: {
          ...bucket,
          engines,
          excludes,
          layer,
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

  async function refreshGlobalMcp(revision: number): Promise<void> {
    const [servers, layer] = await Promise.all([
      getGlobalMcpServers(),
      fetchLayer().catch(() => get().layer),
    ]);
    const listing = splitMcpListing(servers);
    set({
      revision,
      layer,
      globalMcpDefs: listing.mcpDefs,
      globalMcpRuntime: listing.mcpRuntime,
      docClock: stampClock(get().docClock, ["mcp", "layer"], revision),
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
    layer: null,
    globalMcpDefs: [],
    globalMcpRuntime: {},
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

      if (!get().llm) {
        void loadGlobalDocuments(["llm"], { forceRevisioned: false }).catch(() => {});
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
      const catalogChanged = paths.some((path) =>
        path.replaceAll("\\", "/").endsWith(".litecode/mcp.json"),
      );
      const excludesChanged = paths.some((path) =>
        path.replaceAll("\\", "/").endsWith(".litecode/excludes.json"),
      );
      if (!catalogChanged && !excludesChanged) return;

      set((state) => {
        const byWorkspace = { ...state.byWorkspace };
        if (workspaceId) {
          const bucket = bucketOf(state, workspaceId);
          const nextClock = { ...bucket.docClock };
          if (catalogChanged) {
            delete nextClock.mcp;
            delete nextClock.layer;
          }
          if (excludesChanged) delete nextClock.excludes;
          byWorkspace[workspaceId] = { ...bucket, docClock: nextClock };
        }
        return { byWorkspace };
      });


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

    loadLayer: async (workspaceId) => {
      const next = await fetchLayer(workspaceId);
      if (workspaceId) {
        const bucket = bucketOf(get(), workspaceId);
        setBucket(workspaceId, {
          layer: next,
          docClock: stampClock(bucket.docClock, ["layer"], get().revision),
        });
      } else {
        set({
          layer: next,
          docClock: stampClock(get().docClock, ["layer"], get().revision),
        });
      }
      return next;
    },

    saveLayerModels: (models, workspaceId) =>
      (workspaceId
        ? withWorkspaceTurnGuard(workspaceId, async () => {
            await putLayerModels(models, workspaceId);
            await get().loadLayer(workspaceId);
          })
        : withTurnGuard(async () => {
            await putLayerModels(models);
            await get().loadLayer();
          })),

    toggleLayerPlugin: (id, enabled, workspaceId) =>
      (workspaceId
        ? withWorkspaceTurnGuard(workspaceId, async () => {
            await setLayerPluginEnabled(id, enabled, workspaceId);
            await get().loadLayer(workspaceId);
          })
        : withTurnGuard(async () => {
            await setLayerPluginEnabled(id, enabled);
            await get().loadLayer();
          })),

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
          })
        : withTurnGuard(async () => {
            const { revision } = await deleteGlobalMcpServer(id);
            await refreshGlobalMcp(revision);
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

    saveEngines: (patch, workspaceId) =>
      withWorkspaceTurnGuard(workspaceId, async () => {
        const saved = await putWorkspaceEngines(workspaceId, patch);
        let refreshed: WorkspaceEnginesDoc | null = null;
        try {
          refreshed = await getWorkspaceEngines(workspaceId);
        } catch {
          // Keep optimistic merge if follow-up GET fails transiently.
        }
        const bucket = bucketOf(get(), workspaceId);
        const prev = bucket.engines ?? {
          retrieval_override: null,
          lsp_override: null,
          retrieval_enabled: true,
          lsp_enabled: true,
          global_retrieval_enabled: true,
          global_lsp_enabled: true,
        };
        const nextRetrievalOverride =
          patch.retrieval_override !== undefined
            ? patch.retrieval_override
            : prev.retrieval_override;
        const nextLspOverride =
          patch.lsp_override !== undefined ? patch.lsp_override : prev.lsp_override;
        const nextEngines: WorkspaceEnginesDoc = refreshed ?? {
          ...prev,
          retrieval_override: nextRetrievalOverride,
          lsp_override: nextLspOverride,
          retrieval_enabled:
            prev.global_retrieval_enabled && (nextRetrievalOverride ?? true),
          lsp_enabled: nextLspOverride ?? prev.global_lsp_enabled,
        };
        set((state) => ({
          revision: saved.revision,
          byWorkspace: {
            ...state.byWorkspace,
            [workspaceId]: {
              ...bucket,
              engines: nextEngines,
              docClock: stampClock(bucket.docClock, ["engines"], saved.revision),
            },
          },
        }));
      }),
  };
});
