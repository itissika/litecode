import { create } from "zustand";
import type {
  WireServerHello,
  SessionSnapshot,
  SessionInfo,
  SessionFolder,
  SessionLifecycle,
  OperationResult,
  OperationKind,
  PrimaryAgentInfo,
  ModelInfo,
  BufferLoaded,
  ThinkingTier,
  ContextMode,
} from "../api/types";
import type { WorkspaceRosterEntry } from "../api/workspaces";
import { useConnectionStore } from "./connectionStore";
import { closePanel } from "../dockview/workbench/commands";
import { useBashStore } from "./bashStore";
import { useToastStore } from "./toastStore";
import { useTurnStore } from "./turnStore";
import { noteSessionFinished, useUnreadStore } from "./unreadStore";
import { useMessageStore } from "./messageStore";
import type { FolderScope } from "../lib/botFolders";
import { openSessionPanel } from "../lib/sessionPanelNav";
import { queueComposerDraft } from "./composerDraft";
import { deleteRejectedMessage, rpcErrorCode } from "../lib/sessionErrors";
import { bucketId, readBucket, wireWorkspaceId } from "./workspaceScope";
import i18n from "../i18n";

export interface WorkspaceSessionBucket {
  sessions: SessionInfo[];
  folders: SessionFolder[];
}

export const EMPTY_SESSION_BUCKET: WorkspaceSessionBucket = Object.freeze({
  sessions: [],
  folders: [],
}) as WorkspaceSessionBucket;

const deleteInFlight = new Set<string>();

export function resetDeleteSessionInFlight(): void {
  deleteInFlight.clear();
}

const ORDER_BUCKET_MS = 60_000;

function orderBucket(updatedAt: number | null | undefined): number {
  return Math.floor((updatedAt ?? 0) / ORDER_BUCKET_MS);
}

function closeSessionPanels(
  sessionId: string,
  workspaceId?: string | null,
): void {
  for (const component of ["agent", "subagent"] as const) {
    const id = `${component}-${sessionId}`;
    if (workspaceId) closePanel(id, workspaceId);
    else closePanel(id);
  }
}

function sortSessions(sessions: SessionInfo[]): SessionInfo[] {
  return [...sessions].sort(
    (a, b) => orderBucket(b.updated_at) - orderBucket(a.updated_at),
  );
}

function sortFolders(folders: SessionFolder[]): SessionFolder[] {
  return [...folders].sort((a, b) => a.sort_order - b.sort_order);
}

function sessionControlsLocked(sessionId: string): boolean {
  const slice = useTurnStore.getState().byId.get(sessionId);
  const run = slice?.runState;
  return (
    run === "running" || run === "cancelling" || slice?.manualCompacting === true
  );
}

function sendSessionRpc<T = unknown>(
  method: string,
  params: Record<string, unknown> | undefined,
  wsId?: string,
): Promise<T> {
  const conn = useConnectionStore.getState();
  const wireWs = wireWorkspaceId(wsId);
  if (wireWs) {
    return conn.sendRpc<T>(method, params, wireWs);
  }
  return params === undefined
    ? conn.sendRpc<T>(method)
    : conn.sendRpc<T>(method, params);
}

interface SessionSlice {
  activePrimary: string;
  pendingPrimaryId: string | null;
  modelId: string | null;
  apiModelId: string;
  label: string;
  thinkingTier: ThinkingTier;
  contextMode: ContextMode;
  pendingThinkingTier: ThinkingTier | null;
  pendingContextMode: ContextMode | null;
  acpPreset: string | null;
  acpConfigOptions: import("../api/acp").AcpConfigOption[];
  acpHandoffPending: boolean;
}

function emptySlice(): SessionSlice {
  return {
    activePrimary: "default",
    pendingPrimaryId: null,
    modelId: null,
    apiModelId: "",
    label: "",
    thinkingTier: "medium",
    contextMode: "standard",
    pendingThinkingTier: null,
    pendingContextMode: null,
    acpPreset: null,
    acpConfigOptions: [],
    acpHandoffPending: false,
  };
}

function getSlice(
  byId: Map<string, SessionSlice>,
  sessionId: string,
): SessionSlice {
  let slice = byId.get(sessionId);
  if (!slice) {
    slice = emptySlice();
    byId.set(sessionId, slice);
  }
  return slice;
}

interface SessionState {
  byId: Map<string, SessionSlice>;
  byWorkspace: Record<string, WorkspaceSessionBucket>;
  rosterHydrated: boolean;
  rosterError: string | null;

  activePrimary: string;
  pendingPrimaryId: string | null;
  primaryAgents: PrimaryAgentInfo[];
  project: string;
  pendingSessionOp: OperationKind | null;
  statusMessage: string | null;
  availableModels: ModelInfo[];
  deletedSessionIds: Record<string, true>;
}

interface SessionStore extends SessionState {
  onHello: (hello: WireServerHello) => void;
  onModelsChanged: (models: ModelInfo[]) => void;
  onPrimaryAgentsChanged: (agents: PrimaryAgentInfo[]) => void;
  applySnapshot: (snap: SessionSnapshot, wsId?: string) => void;
  applyDaemonRoster: (rosters: WorkspaceRosterEntry[]) => void;
  onWorkspaceSessionList: (
    wsId: string,
    sessions: SessionInfo[],
    folders: SessionFolder[],
  ) => void;
  setRosterError: (error: string | null) => void;
  onWorkspaceSessionLifecycle: (wsId: string, params: SessionLifecycle) => void;
  onSessionAttached: (
    params: { session_id: string; turn: any },
    wsId?: string,
  ) => void;
  onOperationResult: (op: OperationResult, wsId?: string) => void;

  newSession: (
    workspaceId?: string,
    initialDraft?: string,
    acpPreset?: string | null,
  ) => void;
  deleteSession: (id: string, wsId?: string) => void;
  trashSession: (id: string, wsId?: string) => void;
  restoreSession: (id: string, wsId?: string) => void;
  emptyTrash: (wsId?: string) => void;
  stopSubagent: (childId: string, wsId?: string) => void;
  setPrimary: (sessionId: string, agentId: string, wsId?: string) => void;
  setModel: (sessionId: string, modelId: string, wsId?: string) => void;
  setThinkingTier: (
    sessionId: string,
    tier: ThinkingTier,
    wsId?: string,
  ) => void;
  setContextMode: (
    sessionId: string,
    mode: ContextMode,
    wsId?: string,
  ) => void;
  setSessionEngine: (
    sessionId: string,
    acpPreset: string | null,
    wsId?: string,
  ) => void;
  setAcpOption: (
    sessionId: string,
    configId: string,
    value: string,
    wsId?: string,
  ) => void;

  renameSession: (id: string, title: string | null, wsId?: string) => void;
  moveSession: (id: string, folderId: string | null, wsId?: string) => void;
  createFolder: (
    name: string,
    scope: FolderScope,
    wsId?: string,
  ) => Promise<string | null>;
  renameFolder: (id: string, name: string, wsId?: string) => void;
  deleteFolder: (id: string, wsId?: string) => void;
  reorderFolders: (ids: string[], wsId?: string) => void;

  clearWorkspace: (wsId: string) => void;
}

export function getSessionBucket(
  state: Pick<SessionStore, "byWorkspace">,
  wsId?: string | null,
): WorkspaceSessionBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_SESSION_BUCKET);
}

/** Resolve the owning wire workspace ID for a session across all buckets. */
export function workspaceIdForSession(sessionId: string): string | undefined {
  const byWorkspace = useSessionStore.getState().byWorkspace;
  for (const [key, bucket] of Object.entries(byWorkspace)) {
    if (bucket.sessions.some((item) => item.id === sessionId)) {
      return wireWorkspaceId(key);
    }
  }
  return undefined;
}

export function findSessionById(
  state: Pick<SessionStore, "byWorkspace">,
  sessionId: string,
  wsId?: string | null,
): SessionInfo | undefined {
  if (!sessionId) return undefined;
  if (wsId) {
    const hit = state.byWorkspace[wsId]?.sessions.find((s) => s.id === sessionId);
    if (hit) return hit;
  }
  const preferred = getSessionBucket(state, wsId).sessions.find(
    (s) => s.id === sessionId,
  );
  if (preferred) return preferred;
  for (const bucket of Object.values(state.byWorkspace)) {
    const hit = bucket.sessions.find((s) => s.id === sessionId);
    if (hit) return hit;
  }
  return undefined;
}

export const useSessionStore = create<SessionStore>((set, get) => {
  function patch(sessionId: string, update: Partial<SessionSlice>): void {
    const byId = new Map(get().byId);
    const slice = { ...getSlice(byId, sessionId), ...update };
    byId.set(sessionId, slice);
    set({ byId });
  }

  function applySnapshot(snap: SessionSnapshot, wsId?: string): void {
    if (!snap.session_id) {
      return;
    }

    const sessionId = snap.session_id;

    patch(sessionId, {
      activePrimary: snap.agent_id || "default",
      pendingPrimaryId: null,
      modelId: snap.model_id ?? null,
      apiModelId: snap.api_model_id ?? "",
      label: snap.label ?? "",
      thinkingTier: snap.thinking_tier ?? "medium",
      contextMode: snap.context_mode ?? "standard",
      pendingThinkingTier: null,
      pendingContextMode: null,
      acpPreset: snap.acp_preset ?? null,
      acpConfigOptions: snap.acp_config_options ?? [],
      acpHandoffPending: snap.acp_handoff_pending === true,
    });

    if (snap.turn) {
      useTurnStore.getState().applySnapshotTurn(sessionId, snap.turn);
    }
    useTurnStore.getState().applyLlmReconnect(sessionId, snap.llm_reconnect);
    useTurnStore.getState().applySnapshotMeter(sessionId, snap);
    if (snap.bash) {
      useBashStore.getState().applySnapshot(sessionId, snap.bash);
    }
    useMessageStore
      .getState()
      .applySubagentBindingStates(sessionId, snap.subagent_binding_states);
    if (snap.buffer.next_seq === 0) {
      useMessageStore.getState().onBufferLoaded(sessionId, {
        session_id: sessionId,
        from_seq: 0,
        to_seq: 0,
        events: [],
      });
      set({ pendingSessionOp: null });
      return;
    }

    const msgSlice = useMessageStore.getState().bySession.get(sessionId);
    const needsInitialLoad =
      !msgSlice || (msgSlice.toSeq === 0 && msgSlice.messages.length === 0);

    if (needsInitialLoad) {
      const toSeq = snap.buffer.next_seq;
      const fromSeq = Math.max(0, toSeq - 40);
      sendSessionRpc<BufferLoaded>(
        "buffer/load",
        {
          from_seq: fromSeq,
          to_seq: toSeq,
          session_id: sessionId,
        },
        wsId,
      )
        .then((loaded) => {
          useMessageStore.getState().onBufferLoaded(sessionId, loaded);
        })
        .catch(() => {
          set({ statusMessage: "Failed to load transcript buffer" });
        });
    } else if (
      msgSlice &&
      !msgSlice.blockLogGrowth &&
      msgSlice.toSeq < snap.buffer.next_seq
    ) {
      useMessageStore
        .getState()
        .loadRange(sessionId, msgSlice.toSeq, snap.buffer.next_seq)
        .catch(() => {});
    }

    set({ pendingSessionOp: null });
  }

  function onOperationResult(op: OperationResult, wsId?: string): void {
    if (op.ok) {
      if (op.op === "new_session") {
        applySnapshot(op.snapshot, wsId);
        set({ pendingSessionOp: null, statusMessage: null });
      }
      if (
        op.op === "set_model" ||
        op.op === "set_active_primary" ||
        op.op === "set_thinking_tier" ||
        op.op === "set_context_mode" ||
        op.op === "set_session_engine" ||
        op.op === "set_acp_option"
      ) {
        applySnapshot(op.snapshot, wsId);
      }
      if (op.op === "revert_to_user_anchor") {
        applySnapshot(op.snapshot, wsId);
        const local = useMessageStore
          .getState()
          .bySession.get(op.snapshot.session_id);
        if (local && local.toSeq > op.snapshot.buffer.last_seq + 1) {
          useTurnStore.getState().onTranscriptReverted(op.snapshot.session_id);
          useMessageStore.getState().onBufferReverted(op.snapshot.session_id, {
            session_id: op.snapshot.session_id,
            last_seq: op.snapshot.buffer.last_seq,
            next_seq: op.snapshot.buffer.next_seq,
          });
        }
        useToastStore.getState().showToast("Transcript reverted", "success");
      }
      if (op.op === "compact_session") {
        applySnapshot(op.snapshot, wsId);
        useToastStore.getState().showToast("Context compacted", "success");
      }
      return;
    }

    const errMsg = op.error?.message ?? op.error?.code ?? "Operation failed";

    if (op.op === "new_session") {
      useToastStore.getState().showToast(errMsg, "error");
      set({
        pendingSessionOp: null,
        statusMessage: errMsg,
      });
      return;
    }

    if (op.op === "delete_session") {
      void useConnectionStore.getState().requestDaemonRoster();
      return;
    }

    if (op.op === "compact_session") {
      applySnapshot(op.snapshot, wsId);
      useToastStore.getState().showToast(errMsg, "error");
      return;
    }

    if (
      op.op === "set_model" ||
      op.op === "set_active_primary" ||
      op.op === "set_thinking_tier" ||
      op.op === "set_context_mode"
    ) {
      useToastStore.getState().showToast(errMsg, "error");
      if (op.snapshot?.session_id) {
        applySnapshot(op.snapshot, wsId);
      }
      return;
    }

    if (op.op === "revert_to_user_anchor") {
      useToastStore.getState().showToast(errMsg, "error");
    }
  }

  interface LifecycleScope {
    sessions: SessionInfo[];
    deletedSessionIds: Record<string, true>;
  }

  interface LifecycleOutcome extends LifecycleScope {
    changed: boolean;
    deleted: boolean;
    turnFinished: boolean;
    turnId?: string;
  }

  function reduceLifecycle(
    scope: LifecycleScope,
    params: SessionLifecycle,
  ): LifecycleOutcome {
    const {
      session_id,
      event,
      turn,
      preview,
      assistant_preview,
      updated_at,
      step_kind,
      project,
      agent_id,
      parent_session_id,
      parent_call_id,
      responsibility,
      reason,
      status,
      model_id,
      api_model_id,
      label,
    } = params;
    const hasCancelledBy = "cancelled_by" in params;
    const cancelledBy = params.cancelled_by ?? null;
    const unchanged = (
      partial: Partial<LifecycleOutcome> = {},
    ): LifecycleOutcome => ({
      sessions: scope.sessions,
      deletedSessionIds: scope.deletedSessionIds,
      changed: false,
      deleted: false,
      turnFinished: false,
      ...partial,
    });
    const exists = scope.sessions.some((s) => s.id === session_id);

    if (event === "deleted") {
      return unchanged({
        deleted: true,
        deletedSessionIds: { ...scope.deletedSessionIds, [session_id]: true },
        sessions: exists
          ? sortSessions(scope.sessions.filter((s) => s.id !== session_id))
          : scope.sessions,
        changed: exists,
      });
    }
    if (scope.deletedSessionIds[session_id]) return unchanged();
    if (event === "status_changed") {
      if (!status || !exists) return unchanged();
      return unchanged({
        changed: true,
        sessions: sortSessions(
          scope.sessions.map((s) =>
            s.id === session_id
              ? { ...s, status, running: status !== "idle" }
              : s,
          ),
        ),
      });
    }
    if (event === "model_changed") {
      if (!exists) return unchanged();
      return unchanged({
        changed: true,
        sessions: sortSessions(
          scope.sessions.map((s) =>
            s.id === session_id
              ? {
                  ...s,
                  model_id: model_id ?? null,
                  api_model_id: api_model_id ?? "",
                  label: label ?? "",
                }
              : s,
          ),
        ),
      });
    }
    if (!exists) {
      const fresh: SessionInfo = {
        id: session_id,
        project: project ?? "",
        updated_at: updated_at ?? Date.now(),
        preview: preview ?? "",
        assistant_preview: assistant_preview ?? undefined,
        title: null,
        folder_id: null,
        label: "",
        running: status
          ? status !== "idle"
          : event === "turn_started" ||
            event === "turn_step" ||
            event === "turn_updated",
        ...(status ? { status } : {}),
        turn: turn ?? null,
        agent_id: agent_id ?? "",
        model_id: null,
        api_model_id: "",
        step_kinds: step_kind ? [step_kind] : [],
        parent_session_id: parent_session_id ?? null,
        parent_call_id: parent_call_id ?? null,
        responsibility: responsibility ?? "",
        last_turn_reason: event === "turn_finished" ? reason : undefined,
        last_turn_cancelled_by:
          event === "turn_finished" && hasCancelledBy ? cancelledBy : undefined,
      };
      return unchanged({
        changed: true,
        turnFinished: event === "turn_finished",
        turnId: turn?.turn_id,
        sessions: sortSessions([...scope.sessions, fresh]),
      });
    }
    switch (event) {
      case "preview_updated":
        return unchanged({
          changed: true,
          sessions: sortSessions(
            scope.sessions.map((s) =>
              s.id === session_id
                ? {
                    ...s,
                    preview: preview ?? s.preview,
                    assistant_preview: assistant_preview ?? s.assistant_preview,
                    updated_at: updated_at ?? s.updated_at,
                  }
                : s,
            ),
          ),
        });
      case "turn_step":
        return unchanged({
          changed: true,
          sessions: sortSessions(
            scope.sessions.map((s) =>
              s.id === session_id
                ? {
                    ...s,
                    running: true,
                    turn: turn ?? s.turn,
                    step_kinds: step_kind
                      ? [...(s.step_kinds ?? []), step_kind]
                      : (s.step_kinds ?? []),
                  }
                : s,
            ),
          ),
        });
      case "turn_started":
        return unchanged({
          changed: true,
          sessions: sortSessions(
            scope.sessions.map((s) =>
              s.id === session_id
                ? {
                    ...s,
                    running: true,
                    status: status ?? ("running" as const),
                    turn: turn ?? s.turn,
                    step_kinds: [],
                    last_turn_reason: undefined,
                    last_turn_cancelled_by: undefined,
                  }
                : s,
            ),
          ),
        });
      case "turn_updated":
        return unchanged({
          changed: true,
          sessions: sortSessions(
            scope.sessions.map((s) =>
              s.id === session_id
                ? {
                    ...s,
                    running: true,
                    status:
                      turn?.phase === "cancelling"
                        ? ("stopping" as const)
                        : ("running" as const),
                    turn: turn ?? s.turn,
                  }
                : s,
            ),
          ),
        });
      case "turn_finished":
        return unchanged({
          changed: true,
          turnFinished: true,
          turnId: turn?.turn_id,
          sessions: sortSessions(
            scope.sessions.map((s) =>
              s.id === session_id
                ? {
                    ...s,
                    running: status ? status !== "idle" : false,
                    status: status ?? ("idle" as const),
                    turn: null,
                    last_turn_reason: reason ?? s.last_turn_reason,
                    last_turn_cancelled_by: hasCancelledBy
                      ? cancelledBy
                      : reason !== undefined
                        ? undefined
                        : s.last_turn_cancelled_by,
                  }
                : s,
            ),
          ),
        });
      default:
        return unchanged();
    }
  }

  function readScope(key: string): WorkspaceSessionBucket {
    return get().byWorkspace[key] ?? EMPTY_SESSION_BUCKET;
  }

  function writeScope(
    key: string,
    next: Partial<WorkspaceSessionBucket>,
  ): void {
    set((state) => {
      const previous = state.byWorkspace[key] ?? EMPTY_SESSION_BUCKET;
      return {
        byWorkspace: {
          ...state.byWorkspace,
          [key]: { ...previous, ...next },
        },
      };
    });
  }

  function runLifecycle(wsId: string | undefined, params: SessionLifecycle): void {
    const key = bucketId(wsId);
    const wireWs = wireWorkspaceId(wsId);
    const currentSessions = readScope(key).sessions;
    const scope: LifecycleScope = {
      sessions: currentSessions,
      deletedSessionIds: get().deletedSessionIds,
    };
    const maySettle =
      params.event === "turn_finished" || params.event === "status_changed";
    const wasRunning =
      maySettle &&
      (currentSessions.find((s) => s.id === params.session_id)?.running ??
        false);
    const outcome = reduceLifecycle(scope, params);

    if (outcome.deleted) set({ deletedSessionIds: outcome.deletedSessionIds });
    if (outcome.changed) writeScope(key, { sessions: outcome.sessions });
    if (
      !scope.deletedSessionIds[params.session_id] &&
      params.event === "model_changed" &&
      get().byId.has(params.session_id)
    ) {
      patch(params.session_id, {
        modelId: params.model_id ?? null,
        apiModelId: params.api_model_id ?? "",
        label: params.label ?? "",
      });
    }
    if (!scope.deletedSessionIds[params.session_id] && params.event === "turn_started" && params.turn?.turn_id) {
      useTurnStore.getState().onTurnStarted({
        session_id: params.session_id,
        turn_id: params.turn.turn_id,
        input: "",
        step_max: params.turn.step_max,
      });
    }
    if (outcome.deleted) {
      useConnectionStore.getState().unsubscribeSession(params.session_id, wireWs);
      useUnreadStore.getState().consume(params.session_id);
      closeSessionPanels(params.session_id, wireWs);
    }
    if (outcome.turnFinished) {
      useTurnStore
        .getState()
        .onLifecycleTurnFinished(params.session_id, outcome.turnId);
    }
    if (wasRunning) {
      const settled = readScope(key).sessions.find(
        (s) => s.id === params.session_id,
      );
      if (settled && !settled.running && !settled.parent_session_id) {
        noteSessionFinished(params.session_id, wireWs);
      }
    }
  }

  return {
    byId: new Map(),
    byWorkspace: {},
    rosterHydrated: false,
    rosterError: null,
    activePrimary: "default",
    pendingPrimaryId: null,
    primaryAgents: [],
    project: "",
    pendingSessionOp: null,
    statusMessage: null,
    availableModels: [],
    deletedSessionIds: {},

    onHello: (hello: WireServerHello) => {
      set((s) => ({
        activePrimary: hello.active_primary ?? s.activePrimary,
        primaryAgents: hello.primary_agents ?? s.primaryAgents,
        pendingPrimaryId: null,
        availableModels: hello.models ?? [],
        project: hello.project || s.project,
      }));
    },

    onModelsChanged: (models: ModelInfo[]) => {
      set({ availableModels: models });
    },

    onPrimaryAgentsChanged: (agents: PrimaryAgentInfo[]) => {
      set({ primaryAgents: agents });
    },

    applySnapshot,

    applyDaemonRoster: (rosters: WorkspaceRosterEntry[]) => {
      const deleted = get().deletedSessionIds;
      const present = new Set<string>();
      const next: Record<string, WorkspaceSessionBucket> = {};
      for (const entry of rosters) {
        if (!entry.workspace_id) continue;
        for (const row of entry.sessions ?? []) present.add(row.id);
        next[entry.workspace_id] = {
          sessions: sortSessions(
            (entry.sessions ?? []).filter((s) => !deleted[s.id]),
          ),
          folders: sortFolders(entry.folders ?? []),
        };
      }
      const nextDeleted: Record<string, true> = {};
      for (const id of Object.keys(deleted)) {
        if (present.has(id)) nextDeleted[id] = true;
      }
      set({
        byWorkspace: next,
        deletedSessionIds: nextDeleted,
        rosterHydrated: true,
        rosterError: null,
      });
    },

    onWorkspaceSessionList: (
      wsId: string,
      sessions: SessionInfo[],
      folders: SessionFolder[],
    ) => {
      const key = bucketId(wsId);
      const deleted = get().deletedSessionIds;
      writeScope(key, {
        sessions: sortSessions(sessions.filter((s) => !deleted[s.id])),
        folders: sortFolders(folders),
      });
      set({ rosterHydrated: true, rosterError: null });
    },

    setRosterError: (error) => {
      set({ rosterError: error });
    },

    onWorkspaceSessionLifecycle: (wsId, params) => {
      runLifecycle(wsId, params);
    },

    onSessionAttached: (params, wsId) => {
      const { session_id, turn } = params;
      set((state) => {
        const targetKey = wsId
          ? bucketId(wsId)
          : Object.keys(state.byWorkspace).find((k) =>
              state.byWorkspace[k]?.sessions.some((s) => s.id === session_id),
            );
        if (!targetKey) return state;
        const bucket = state.byWorkspace[targetKey];
        if (!bucket || !bucket.sessions.some((s) => s.id === session_id)) {
          return state;
        }
        const sessions = sortSessions(
          bucket.sessions.map((s) =>
            s.id === session_id ? { ...s, running: true, turn } : s,
          ),
        );
        return {
          byWorkspace: {
            ...state.byWorkspace,
            [targetKey]: { ...bucket, sessions },
          },
        };
      });
    },

    onOperationResult,

    newSession: (workspaceId, initialDraft, acpPreset) => {
      const { pendingSessionOp } = get();
      if (pendingSessionOp !== null) return;
      const targetWs = wireWorkspaceId(workspaceId);
      set({
        pendingSessionOp: "new_session",
        statusMessage: "Starting new session…",
      });
      const params = acpPreset ? { acp_preset: acpPreset } : undefined;
      sendSessionRpc<{ session_id: string }>("session/new", params, targetWs)
        .then((result) => {
          set({ pendingSessionOp: null, statusMessage: null });
          if (result.session_id) {
            if (initialDraft) {
              queueComposerDraft(result.session_id, initialDraft);
            }
            openSessionPanel(result.session_id, undefined, targetWs);
          }
        })
        .catch(() => {
          set({
            pendingSessionOp: null,
            statusMessage: "Failed to create new session",
          });
        });
    },

    deleteSession: (id: string, wsId?: string) => {
      const key = bucketId(wsId);
      const wireWs = wireWorkspaceId(wsId);
      const target = readScope(key).sessions.find((s) => s.id === id);
      if (
        target?.running ||
        target?.status === "running_with_subagent" ||
        target?.status === "stopping"
      ) {
        return;
      }

      if (deleteInFlight.has(id)) return;
      deleteInFlight.add(id);

      sendSessionRpc("session/delete", { id }, wireWs)
        .then(() => {
          set((state) => ({
            deletedSessionIds: {
              ...state.deletedSessionIds,
              [id]: true as const,
            },
          }));
          writeScope(key, {
            sessions: sortSessions(
              readScope(key).sessions.filter((s) => s.id !== id),
            ),
          });
          useConnectionStore.getState().unsubscribeSession(id, wireWs);
          closeSessionPanels(id, wireWs);
        })
        .catch((err: unknown) => {
          const code = rpcErrorCode(err);
          useToastStore
            .getState()
            .showToast(
              code ? deleteRejectedMessage(err) : "Failed to delete session",
              "error",
            );
          void useConnectionStore.getState().requestDaemonRoster();
        })
        .finally(() => {
          deleteInFlight.delete(id);
        });
    },

    trashSession: (id: string, wsId?: string) => {
      const key = bucketId(wsId);
      const wireWs = wireWorkspaceId(wsId);
      const target = readScope(key).sessions.find((s) => s.id === id);
      if (
        target?.running ||
        target?.status === "running_with_subagent" ||
        target?.status === "stopping"
      ) {
        return;
      }
      if (deleteInFlight.has(id)) return;
      deleteInFlight.add(id);

      sendSessionRpc<{ trashed_at?: number }>("session/trash", { id }, wireWs)
        .then((res) => {
          const trashedAt = res?.trashed_at ?? Date.now();
          writeScope(key, {
            sessions: sortSessions(
              readScope(key).sessions.map((s) =>
                s.id === id ? { ...s, trashed_at: trashedAt } : s,
              ),
            ),
          });
          useUnreadStore.getState().consume(id);
          useConnectionStore.getState().unsubscribeSession(id, wireWs);
          closeSessionPanels(id, wireWs);
        })
        .catch((err: unknown) => {
          const code = rpcErrorCode(err);
          useToastStore
            .getState()
            .showToast(
              code ? deleteRejectedMessage(err) : "Failed to move session to trash",
              "error",
            );
          void useConnectionStore.getState().requestDaemonRoster();
        })
        .finally(() => {
          deleteInFlight.delete(id);
        });
    },

    restoreSession: (id: string, wsId?: string) => {
      const key = bucketId(wsId);
      const wireWs = wireWorkspaceId(wsId);
      sendSessionRpc("session/restore", { id }, wireWs)
        .then(() => {
          writeScope(key, {
            sessions: sortSessions(
              readScope(key).sessions.map((s) =>
                s.id === id ? { ...s, trashed_at: null } : s,
              ),
            ),
          });
        })
        .catch(() => {
          useToastStore
            .getState()
            .showToast("Failed to restore session", "error");
          void useConnectionStore.getState().requestDaemonRoster();
        });
    },

    emptyTrash: (wsId?: string) => {
      const key = bucketId(wsId);
      const wireWs = wireWorkspaceId(wsId);
      const trashedIds = readScope(key)
        .sessions.filter((s) => Boolean(s.trashed_at))
        .map((s) => s.id);
      sendSessionRpc<{ removed?: string[] }>("session/empty_trash", {}, wireWs)
        .then((res) => {
          const removed = new Set(res?.removed ?? trashedIds);
          writeScope(key, {
            sessions: sortSessions(
              readScope(key).sessions.filter((s) => !removed.has(s.id) && !s.trashed_at),
            ),
          });
          for (const id of removed) {
            useUnreadStore.getState().consume(id);
            useConnectionStore.getState().unsubscribeSession(id, wireWs);
            closeSessionPanels(id, wireWs);
          }
        })
        .catch(() => {
          useToastStore
            .getState()
            .showToast("Failed to empty trash", "error");
          void useConnectionStore.getState().requestDaemonRoster();
        });
    },

    stopSubagent: (childId: string, wsId?: string) => {
      sendSessionRpc<{ cancelled?: boolean }>(
        "agent/cancel",
        { session_id: childId },
        wsId,
      )
        .then((res) => {
          if (res?.cancelled === false) {
            useToastStore
              .getState()
              .showToast(i18n.t("session.noRunningTurn"), "info");
          }
        })
        .catch(() => {
          useToastStore.getState().showToast(i18n.t("session.stopFailed"), "error");
        });
    },

    setPrimary: (sessionId, agentId, wsId) => {
      const { pendingSessionOp } = get();
      if (pendingSessionOp !== null) return;
      if (sessionControlsLocked(sessionId)) return;
      patch(sessionId, { pendingPrimaryId: agentId });
      sendSessionRpc(
        "agent/set-primary",
        { agent_id: agentId, session_id: sessionId },
        wsId,
      ).catch(() => {
        patch(sessionId, { pendingPrimaryId: null });
        useToastStore
          .getState()
          .showToast("Failed to set primary agent", "error");
      });
    },

    setModel: (sessionId, modelId, wsId) => {
      if (sessionControlsLocked(sessionId)) return;
      sendSessionRpc(
        "agent/set-model",
        { model_id: modelId, session_id: sessionId },
        wsId,
      ).catch(() => {
        useToastStore.getState().showToast("Failed to set model", "error");
      });
    },

    setThinkingTier: (sessionId, tier, wsId) => {
      if (sessionControlsLocked(sessionId)) return;
      patch(sessionId, { pendingThinkingTier: tier });
      sendSessionRpc(
        "agent/set-thinking-tier",
        { thinking_tier: tier, session_id: sessionId },
        wsId,
      ).catch(() => {
        patch(sessionId, { pendingThinkingTier: null });
        useToastStore
          .getState()
          .showToast("Failed to set thinking tier", "error");
      });
    },

    setContextMode: (sessionId, mode, wsId) => {
      if (sessionControlsLocked(sessionId)) return;
      patch(sessionId, { pendingContextMode: mode });
      sendSessionRpc(
        "agent/set-context-mode",
        { context_mode: mode, session_id: sessionId },
        wsId,
      ).catch(() => {
        patch(sessionId, { pendingContextMode: null });
        useToastStore
          .getState()
          .showToast("Failed to set context mode", "error");
      });
    },

    setSessionEngine: (sessionId, acpPreset, wsId) => {
      if (sessionControlsLocked(sessionId)) return;
      sendSessionRpc(
        "session/set-engine",
        { session_id: sessionId, acp_preset: acpPreset },
        wsId,
      ).catch(() => {
        useToastStore.getState().showToast("Failed to switch engine", "error");
      });
    },

    setAcpOption: (sessionId, configId, value, wsId) => {
      if (sessionControlsLocked(sessionId)) return;
      sendSessionRpc(
        "session/set-acp-option",
        { session_id: sessionId, config_id: configId, value },
        wsId,
      ).catch(() => {
        useToastStore.getState().showToast("Failed to update CLI option", "error");
      });
    },

    renameSession: (id, title, wsId) => {
      const key = bucketId(wsId);
      const previous = readScope(key).sessions.find((s) => s.id === id)?.title;
      const normalized = title?.trim() || null;
      writeScope(key, {
        sessions: readScope(key).sessions.map((s) =>
          s.id === id ? { ...s, title: normalized } : s,
        ),
      });
      sendSessionRpc("session/rename", { id, title: normalized }, wsId).catch(
        () => {
          writeScope(key, {
            sessions: readScope(key).sessions.map((s) =>
              s.id === id ? { ...s, title: previous } : s,
            ),
          });
          useToastStore
            .getState()
            .showToast(i18n.t("session.renameFailed"), "error");
        },
      );
    },

    moveSession: (id, folderId, wsId) => {
      const key = bucketId(wsId);
      const previous = readScope(key).sessions.find((s) => s.id === id)?.folder_id;
      writeScope(key, {
        sessions: readScope(key).sessions.map((s) =>
          s.id === id ? { ...s, folder_id: folderId } : s,
        ),
      });
      sendSessionRpc("session/move", { id, folder_id: folderId }, wsId).catch(
        () => {
          writeScope(key, {
            sessions: readScope(key).sessions.map((s) =>
              s.id === id ? { ...s, folder_id: previous } : s,
            ),
          });
          useToastStore
            .getState()
            .showToast(i18n.t("session.moveFailed"), "error");
        },
      );
    },

    createFolder: async (name, scope, wsId) => {
      const key = bucketId(wsId);
      const trimmed = name.trim();
      if (!trimmed) return null;
      try {
        const result = await sendSessionRpc<{ folder_id: string }>(
          "session/folder/create",
          { name: trimmed, scope },
          wsId,
        );
        const folders = readScope(key).folders;
        if (
          result?.folder_id &&
          !folders.some((folder) => folder.id === result.folder_id)
        ) {
          writeScope(key, {
            folders: [
              ...folders,
              {
                id: result.folder_id,
                name: trimmed,
                sort_order: folders.length,
              },
            ],
          });
        }
        return result?.folder_id ?? null;
      } catch {
        useToastStore
          .getState()
          .showToast(i18n.t("session.createFolderFailed"), "error");
        return null;
      }
    },

    renameFolder: (id, name, wsId) => {
      const key = bucketId(wsId);
      const trimmed = name.trim();
      if (!trimmed) return;
      const previous = readScope(key).folders.find((folder) => folder.id === id)?.name;
      writeScope(key, {
        folders: readScope(key).folders.map((folder) =>
          folder.id === id ? { ...folder, name: trimmed } : folder,
        ),
      });
      sendSessionRpc("session/folder/rename", { id, name: trimmed }, wsId).catch(
        () => {
          writeScope(key, {
            folders: readScope(key).folders.map((folder) =>
              folder.id === id ? { ...folder, name: previous ?? folder.name } : folder,
            ),
          });
          useToastStore
            .getState()
            .showToast(i18n.t("session.renameFolderFailed"), "error");
        },
      );
    },

    deleteFolder: (id, wsId) => {
      const key = bucketId(wsId);
      const previous = readScope(key);
      writeScope(key, {
        folders: previous.folders.filter((folder) => folder.id !== id),
        sessions: previous.sessions.map((session) =>
          session.folder_id === id ? { ...session, folder_id: null } : session,
        ),
      });
      sendSessionRpc("session/folder/delete", { id }, wsId).catch(() => {
        writeScope(key, {
          folders: previous.folders,
          sessions: previous.sessions,
        });
        useToastStore
          .getState()
          .showToast(i18n.t("session.deleteFolderFailed"), "error");
      });
    },

    reorderFolders: (ids, wsId) => {
      const key = bucketId(wsId);
      const previous = readScope(key).folders;
      if (ids.length === 0) return;
      const byId = new Map(previous.map((folder) => [folder.id, folder]));
      const next: SessionFolder[] = [];
      for (const id of ids) {
        const folder = byId.get(id);
        if (folder && !next.includes(folder)) next.push(folder);
      }
      for (const folder of previous) {
        if (!next.includes(folder)) next.push(folder);
      }
      if (next.every((folder, index) => folder.id === previous[index]?.id)) {
        return;
      }
      writeScope(key, {
        folders: next.map((folder, index) => ({ ...folder, sort_order: index })),
      });
      sendSessionRpc(
        "session/folder/reorder",
        { ids: next.map((folder) => folder.id) },
        wsId,
      ).catch(() => {
        writeScope(key, { folders: previous });
        useToastStore
          .getState()
          .showToast(i18n.t("session.reorderFolderFailed"), "error");
      });
    },

    clearWorkspace: (wsId) => {
      if (!wsId) return;
      set((state) => {
        if (!(wsId in state.byWorkspace)) return state;
        const next = { ...state.byWorkspace };
        delete next[wsId];
        return { byWorkspace: next };
      });
    },
  };
});
