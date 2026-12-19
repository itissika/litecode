import { create, type StoreApi, type UseBoundStore } from "zustand";

import { AgentWsClient, type WireEnvelope } from "../api/agentWs";
import { getAuthToken } from "../api/auth";
import type {
  ConnectionState,
  WireServerHello,
  WorkspaceChanged,
  SettingsChanged,
  ServerStats,
  AgentsChanged,
  SessionSnapshot,
  ModelInfo,
  BufferLoaded,
  BufferItemNotification,
  CompactLifecycle,
  SubagentBound,
  SessionLifecycle,
  SessionBotIdentity,
  BotChanged,
  OperationResult,
  PermissionRequest,
  TurnStarted,
  TurnEventEnvelope,
  TurnFinished,
  BashJobsNotification,
  PendingMessage,
} from "../api/types";
import type {
  DaemonRosterSnapshot,
  WorkspaceListEntry,
  WorkspaceRosterEntry,
} from "../api/workspaces";
import type { WorkspaceChangeKind } from "../api/workspace";
import type { KnowledgeChanged } from "../api/knowledge";
import { useWorkspaceStore } from "./workspaceStore";
import { useWorkspaceBadgesStore } from "./workspaceBadges";
import { markUnread } from "./unreadStore";
import { useBashStore } from "./bashStore";
import { useToastStore } from "./toastStore";
import { useEngineStore } from "./engineStore";
import { useTreeStore } from "./treeStore";
import { useGitStore } from "./gitStore";
import { getBotBucket, useBotStore } from "./botStore";
import { getSessionBucket, useSessionStore } from "./sessionStore";
import { useTurnStore } from "./turnStore";
import { useMessageStore } from "./messageStore";
import { useEditorStore } from "./editorStore";
import { useSettingsStore } from "./settingsStore";
import { useTelemetryStore } from "./telemetryStore";
import { useWorkspaceChangeStore } from "./workspaceChangeStore";
import { useKnowledgeStore } from "./knowledgeStore";
import { handleLspWireEnvelope } from "../lib/litecodeLsp";
import {
  closeAllTerminals,
  handleTerminalWireEnvelope,
} from "../lib/litecodeTerminal";
import {
  noteRootAttached,
  noteSessionListSettled,
  noteTransportFailed,
  whenCentreSettled,
} from "../lib/centreSettle";
import { whenIdle } from "../lib/idle";
import { botForSession, sessionDisplayTitle } from "../lib/botDirectory";
import { maybeNotifyTurnEnd } from "../lib/turnNotification";

export function sessionTitleBot(
  row: { bot?: SessionBotIdentity | null } | undefined,
  directory: { name?: string } | undefined,
): { name?: string } | null | undefined {
  if (row && row.bot !== undefined) return row.bot;
  return directory;
}

interface ConnectionStore {
  state: ConnectionState;
  project: string;
  serverVersion: string;
  serverVersionChannel: string;
  workspaceId: string;
  hostOs: string;
  subscribedSessions: Set<string>;

  init: () => void;
  destroy: () => void;
  sendRpc: <T = unknown>(
    method: string,
    params?: Record<string, unknown>,
    workspaceId?: string,
  ) => Promise<T>;
  dispatchEnvelope: (env: WireEnvelope) => void;
  requestDaemonRoster: () => Promise<void>;
  ensureSubscribe: (sid: string, workspaceId?: string) => Promise<void>;
  unsubscribeSession: (sid: string, workspaceId?: string) => void;
}

let wsClient: AgentWsClient | null = null;
let unbindTransportNudge: (() => void) | null = null;
let unbindDesktopMounts: (() => void) | null = null;
let pendingDesktopRoot: string | null = null;
const pendingSubscriptions = new Map<string, Promise<void>>();

function flushPendingDesktopSwitch(workspaces: WorkspaceListEntry[]): void {
  if (!pendingDesktopRoot) return;
  const hit = workspaces.find((entry) => entry.root === pendingDesktopRoot);
  if (!hit?.mounted) return;
  pendingDesktopRoot = null;
  useWorkspaceStore.getState().switchTo(hit.workspace_id);
}

let lastDaemonRosterRevision = 0;
const lastWorkspaceRosterRevision = new Map<string, number>();

function resetRosterRevisions(): void {
  lastDaemonRosterRevision = 0;
  lastWorkspaceRosterRevision.clear();
}

function applyDaemonRosterSnapshot(snapshot: DaemonRosterSnapshot): void {
  const rev = typeof snapshot.revision === "number" ? snapshot.revision : 0;
  if (rev > 0 && rev < lastDaemonRosterRevision) {
    return;
  }
  if (rev > lastDaemonRosterRevision) {
    lastDaemonRosterRevision = rev;
  }
  const workspaces = snapshot.workspaces ?? [];
  const rosters = snapshot.rosters ?? [];
  if (workspaces.length > 0) {
    useWorkspaceStore.getState().applyWorkspaces(workspaces);
    flushPendingDesktopSwitch(workspaces);
  }
  useSessionStore.getState().applyDaemonRoster(rosters);
  useBotStore.getState().applyDaemonRoster(rosters);
  useWorkspaceBadgesStore.getState().applyDaemonRoster(rosters);
  noteSessionListSettled();
}

function subKey(sid: string, workspaceId?: string): string {
  return workspaceId ? `${workspaceId}::${sid}` : sid;
}

function resolveRpcWorkspace(
  explicit?: string,
  fallback?: string,
): string | undefined {
  if (explicit && explicit.length > 0) return explicit;
  const active = useWorkspaceStore.getState().activeWorkspaceId;
  if (active && active.length > 0) return active;
  return fallback && fallback.length > 0 ? fallback : undefined;
}

function envelopeWorkspaceId(env: WireEnvelope): string | undefined {
  const raw = env.workspace_id;
  return typeof raw === "string" && raw.length > 0 ? raw : undefined;
}

type MountBridge = {
  onWorkspaceMounted?: (cb: (root: string) => void) => () => void;
};

function bindDesktopWorkspaceMounts(): () => void {
  const bridge = window.litecode as unknown as MountBridge | undefined;
  const subscribe = bridge?.onWorkspaceMounted;
  if (typeof subscribe !== "function") return () => {};
  return subscribe((root: string) => {
    const store = useWorkspaceStore.getState();
    const hit = store.workspaces.find((entry) => entry.root === root && entry.mounted);
    if (hit) {
      store.switchTo(hit.workspace_id);
    } else {
      pendingDesktopRoot = root;
    }
  });
}

const STALE_CHECK_MS = 5_000;

function bindTransportNudge(): () => void {
  const nudge = (force: boolean) => wsClient?.ensureLive(force);
  const onReturn = () => nudge(true);
  const onVisible = () => {
    if (document.visibilityState === "visible") onReturn();
  };
  window.addEventListener("focus", onReturn);
  window.addEventListener("online", onReturn);
  document.addEventListener("visibilitychange", onVisible);
  const timer = window.setInterval(() => {
    if (document.visibilityState === "visible") nudge(false);
  }, STALE_CHECK_MS);
  return () => {
    window.removeEventListener("focus", onReturn);
    window.removeEventListener("online", onReturn);
    document.removeEventListener("visibilitychange", onVisible);
    window.clearInterval(timer);
  };
}

export const useConnectionStore: UseBoundStore<StoreApi<ConnectionStore>> =
  create<ConnectionStore>((set, get) => {
    return {
      state: "disconnected",
      project: "",
      serverVersion: "",
      serverVersionChannel: "",
      workspaceId: "",
      hostOs: "",
      subscribedSessions: new Set(),

      init: () => {
        if (wsClient) return;

        const authToken = getAuthToken();

        wsClient = new AgentWsClient({
          authToken,
          onConnectionChange: (connection) => {
            if (connection === "connected") {
              set({ state: connection });
              useKnowledgeStore.getState().onReconnect();
            } else {
              set({ state: connection, subscribedSessions: new Set() });
              useTurnStore.getState().resetCompactionRevisions();
              if (
                connection === "disconnected" ||
                connection === "reconnecting"
              ) {
                noteTransportFailed();
              }
            }
            useTelemetryStore.getState().onConnectionChange(connection);
          },
          onEnvelope: (env) => {
            get().dispatchEnvelope(env);
          },
          onError: (error) => {
            useToastStore.getState().showToast(error, "error");
          },
        });

        set({ state: "connecting" });
        wsClient.connect();
        unbindTransportNudge?.();
        unbindTransportNudge = bindTransportNudge();
        unbindDesktopMounts?.();
        unbindDesktopMounts = bindDesktopWorkspaceMounts();
      },

      destroy: () => {
        unbindTransportNudge?.();
        unbindTransportNudge = null;
        unbindDesktopMounts?.();
        unbindDesktopMounts = null;
        pendingDesktopRoot = null;
        void closeAllTerminals();
        useTelemetryStore.getState().reset();
        wsClient?.disconnect();
        wsClient = null;
        pendingSubscriptions.clear();
        set({
          state: "disconnected",
          project: "",
          serverVersion: "",
          serverVersionChannel: "",
          workspaceId: "",
          hostOs: "",
          subscribedSessions: new Set(),
        });
      },

      sendRpc: <T = unknown>(
        method: string,
        params?: Record<string, unknown>,
        workspaceId?: string,
      ): Promise<T> => {
        if (!wsClient || !wsClient.isConnected()) {
          return Promise.reject(
            new Error("No connected WS for RPC: " + method),
          );
        }
        const targetWs = resolveRpcWorkspace(workspaceId, get().workspaceId);
        return wsClient.sendJsonRpc<T>(method, params, targetWs);
      },

      dispatchEnvelope: (env) => {
        if (handleLspWireEnvelope(env)) {
          return;
        }
        if (handleTerminalWireEnvelope(env)) {
          return;
        }

        const method: string | undefined = env.method;
        const params: Record<string, unknown> | undefined = env.params;

        if (!method) {
          return;
        }

        const session = useSessionStore.getState();
        const turn = useTurnStore.getState();
        const message = useMessageStore.getState();
        const editor = useEditorStore.getState();
        const settings = useSettingsStore.getState();
        const telemetry = useTelemetryStore.getState();

        switch (method) {
          case "server/hello": {
            resetRosterRevisions();
            const hello = params as unknown as WireServerHello;
            if (!hello.workspace_id || !hello.project) {
              console.error(
                "[connection] server/hello missing workspace identity",
                hello,
              );
            }
            settings.setRevision(hello.settings_revision);
            void whenCentreSettled()
              .then(whenIdle)
              .then(() => useEngineStore.getState().ensureLoaded());
            void settings.noteWorkspaceReady();
            set({
              project: hello.project,
              serverVersion: hello.version ?? "",
              serverVersionChannel: hello.version_channel ?? "",
              workspaceId: hello.workspace_id ?? "",
              hostOs: hello.host_os ?? "",
            });
            session.onHello(hello);
            useWorkspaceStore
              .getState()
              .applyHello(hello.workspaces, hello.workspace_id);
            if (hello.project) {
              void window.litecode?.notifyWorkspace?.(hello.project);
            }
            return;
          }

          case "models/changed": {
            const payload = params as unknown as { models?: ModelInfo[] };
            session.onModelsChanged(payload.models ?? []);
            return;
          }

          case "agents/changed": {
            const payload = params as unknown as AgentsChanged;
            session.onPrimaryAgentsChanged(payload.agents ?? []);
            return;
          }

          case "session/snapshot": {
            const snap = params as unknown as SessionSnapshot;
            session.applySnapshot(snap, envelopeWorkspaceId(env));
            return;
          }

          case "daemon/roster": {
            applyDaemonRosterSnapshot(
              params as unknown as DaemonRosterSnapshot,
            );
            return;
          }

          case "daemon/workspaces": {
            const workspaces = (
              params as unknown as { workspaces?: WorkspaceListEntry[] }
            )?.workspaces;
            if (Array.isArray(workspaces) && workspaces.length > 0) {
              useWorkspaceStore.getState().applyWorkspaces(workspaces);
              flushPendingDesktopSwitch(workspaces);
            }
            return;
          }

          case "daemon/workspace_roster": {
            const roster = params as unknown as WorkspaceRosterEntry;
            const targetWs = roster.workspace_id || envelopeWorkspaceId(env) || "";
            if (!targetWs) return;
            const rev = typeof roster.revision === "number" ? roster.revision : 0;
            const prevWsRev = lastWorkspaceRosterRevision.get(targetWs) ?? 0;
            if (rev > 0 && rev < prevWsRev) return;
            if (rev > 0) {
              lastWorkspaceRosterRevision.set(targetWs, rev);
              if (rev > lastDaemonRosterRevision) lastDaemonRosterRevision = rev;
            }
            useWorkspaceBadgesStore
              .getState()
              .applySessionList(targetWs, roster.sessions ?? []);
            session.onWorkspaceSessionList(
              targetWs,
              roster.sessions ?? [],
              roster.folders ?? [],
            );
            if (Array.isArray(roster.bots)) {
              useBotStore
                .getState()
                .applyWorkspaceBots(targetWs, roster.bots);
            }
            noteSessionListSettled();
            return;
          }

          case "bot/changed": {
            const payload = params as unknown as BotChanged;
            useBotStore
              .getState()
              .applyBotEvent(payload, envelopeWorkspaceId(env));
            return;
          }

          case "session/lifecycle": {
            const lc = params as unknown as SessionLifecycle;
            const ownerWs = envelopeWorkspaceId(env);
            const activeWs = useWorkspaceStore.getState().activeWorkspaceId;
            const targetWs = ownerWs ?? activeWs ?? "";
            if (!targetWs) return;
            useWorkspaceBadgesStore.getState().applyLifecycle(targetWs, lc);
            if (ownerWs && activeWs && ownerWs !== activeWs) {
              if (lc.event === "turn_finished") {
                markUnread(lc.session_id, ownerWs);
              }
            }
            session.onWorkspaceSessionLifecycle(targetWs, lc);
            return;
          }

          case "session/attached": {
            const attached = params as { session_id: string; turn: any };
            session.onSessionAttached(attached, envelopeWorkspaceId(env));
            return;
          }

          case "buffer/loaded": {
            const loaded = params as unknown as BufferLoaded;
            message.onBufferLoaded(loaded.session_id, loaded);
            return;
          }

          case "buffer/item": {
            const bi = params as unknown as BufferItemNotification;
            message.onBufferItem(bi.session_id, bi);
            return;
          }

          case "agent/subagent_bound": {
            const bound = params as unknown as SubagentBound;
            message.onSubagentBound(bound.session_id, bound);
            return;
          }

          case "session/pending_messages": {
            const pending = params as unknown as {
              session_id: string;
              pending_messages?: PendingMessage[];
            };
            turn.applyPendingMessages(
              pending.session_id,
              pending.pending_messages ?? [],
            );
            return;
          }

          case "bash/jobs": {
            const bash = params as unknown as BashJobsNotification;
            if (bash.session_id) {
              useBashStore.getState().applySnapshot(bash.session_id, {
                jobs: bash.jobs ?? [],
                waits: bash.waits ?? [],
              });
            }
            return;
          }

          case "buffer/reverted": {
            const rev = params as unknown as {
              session_id: string;
              last_seq: number;
              next_seq: number;
            };
            const turnSlice = turn.byId.get(rev.session_id);
            if (
              turnSlice?.runState === "running" ||
              turnSlice?.runState === "cancelling"
            ) {
              turn.onTranscriptReverted(rev.session_id);
            }
            message.onBufferReverted(rev.session_id, rev);
            return;
          }

          case "session/compact_lifecycle": {
            const life = params as unknown as CompactLifecycle;
            session.applySnapshot(life.snapshot, envelopeWorkspaceId(env));
            turn.onCompactLifecycle(life);
            return;
          }

          case "agent/operation_result": {
            session.onOperationResult(
              params as unknown as OperationResult,
              envelopeWorkspaceId(env),
            );
            return;
          }

          case "agent/permission_request": {
            const pr = params as unknown as PermissionRequest;
            turn.onPermissionRequest(pr.session_id, pr);
            return;
          }

          case "agent/turn_started": {
            turn.onTurnStarted(params as unknown as TurnStarted);
            return;
          }

          case "agent/turn_event": {
            turn.onTurnEvent(params as unknown as TurnEventEnvelope);
            return;
          }

          case "agent/turn_finished": {
            const finished = params as unknown as TurnFinished;
            turn.onTurnFinished(finished);
            const ownerWs = envelopeWorkspaceId(env);
            const rows = getSessionBucket(session, ownerWs).sessions;
            const row = rows.find((entry) => entry.id === finished.session_id);
            if (!finished.parent_session_id && !row?.parent_session_id) {
              const botRows = getBotBucket(
                useBotStore.getState(),
                ownerWs,
              ).bots;
              maybeNotifyTurnEnd(
                finished,
                sessionDisplayTitle(
                  row,
                  sessionTitleBot(
                    row,
                    botForSession(botRows, finished.session_id),
                  ),
                ),
              );
            }
            return;
          }

          case "workspace/unmounted": {
            const payload = params as
              | { workspace_id?: string; removed?: boolean }
              | undefined;
            const wsId = envelopeWorkspaceId(env) ?? payload?.workspace_id;
            const removed = Boolean(payload?.removed);
            if (wsId) {
              const prefix = `${wsId}::`;
              const nextSubs = new Set(get().subscribedSessions);
              let changed = false;
              for (const k of nextSubs) {
                if (k.startsWith(prefix)) {
                  nextSubs.delete(k);
                  changed = true;
                }
              }
              for (const k of pendingSubscriptions.keys()) {
                if (k.startsWith(prefix)) pendingSubscriptions.delete(k);
              }
              if (changed) set({ subscribedSessions: nextSubs });
              useWorkspaceStore.getState().applyUnmounted(wsId, removed);
              useWorkspaceBadgesStore.getState().forget(wsId);
            }
            return;
          }

          case "workspace/changed": {
            const { paths, kind } = params as unknown as WorkspaceChanged;
            const changeKind = kind as WorkspaceChangeKind;
            const ownerWs = envelopeWorkspaceId(env);
            useWorkspaceChangeStore.getState().record(paths, changeKind, ownerWs);
            void editor.handleWorkspaceChange(paths, changeKind, ownerWs);
            void useTreeStore
              .getState()
              .handleWorkspaceChange(paths, changeKind, ownerWs);
            settings.handleWorkspaceChange(paths, changeKind, ownerWs);
            useGitStore.getState().scheduleRefresh(paths, undefined, ownerWs);
            return;
          }

          case "knowledge/changed": {
            const activeWs = useWorkspaceStore.getState().activeWorkspaceId;
            useKnowledgeStore
              .getState()
              .onKnowledgeChanged(
                params as unknown as KnowledgeChanged,
                envelopeWorkspaceId(env) ?? activeWs ?? undefined,
              );
            return;
          }

          case "git/head": {
            const history =
              (params as { history?: boolean } | undefined)?.history !== false;
            const ownerWs = envelopeWorkspaceId(env);
            if (history) useWorkspaceChangeStore.getState().recordHead(ownerWs);
            useGitStore
              .getState()
              .scheduleRefresh(undefined, { history }, ownerWs);
            return;
          }

          case "settings/changed": {
            settings.onRemoteSettingsChanged(
              params as unknown as SettingsChanged,
            );
            void useEngineStore.getState().ensureLoaded();
            return;
          }

          case "server/stats": {
            telemetry.onServerStats(params as unknown as ServerStats);
            return;
          }
        }
      },

      requestDaemonRoster: async () => {
        try {
          const snapshot = await get().sendRpc<DaemonRosterSnapshot>(
            "daemon/roster",
          );
          if (snapshot && Array.isArray(snapshot.rosters)) {
            applyDaemonRosterSnapshot(snapshot);
          }
        } catch (err: unknown) {
          useSessionStore
            .getState()
            .setRosterError(
              err instanceof Error ? err.message : "Failed to load daemon roster",
            );
        }
      },

      ensureSubscribe: (sid, workspaceId) => {
        if (!sid) return Promise.reject(new Error("Session ID is required"));
        const wsId = resolveRpcWorkspace(workspaceId, get().workspaceId);
        const key = subKey(sid, wsId);
        if (get().subscribedSessions.has(key)) return Promise.resolve();
        const pending = pendingSubscriptions.get(key);
        if (pending) return pending;

        let request!: Promise<void>;
        request = get()
          .sendRpc("session/subscribe", { session_id: sid }, wsId)
          .then(() => {
            if (pendingSubscriptions.get(key) !== request) return;
            const sessions = new Set(get().subscribedSessions);
            sessions.add(key);
            set({ subscribedSessions: sessions });
            noteRootAttached();
          })
          .finally(() => {
            if (pendingSubscriptions.get(key) === request) {
              pendingSubscriptions.delete(key);
            }
          });
        pendingSubscriptions.set(key, request);
        return request;
      },

      unsubscribeSession: (sid, workspaceId) => {
        if (workspaceId) {
          const key = subKey(sid, workspaceId);
          pendingSubscriptions.delete(key);
          const sessions = new Set(get().subscribedSessions);
          if (!sessions.has(key)) return;
          sessions.delete(key);
          set({ subscribedSessions: sessions });
          void get()
            .sendRpc("session/unsubscribe", { session_id: sid }, workspaceId)
            .catch(() => {});
          return;
        }
        const suffix = `::${sid}`;
        const sessions = new Set(get().subscribedSessions);
        const matchedWs: Array<string | undefined> = [];
        for (const key of Array.from(sessions)) {
          if (key === sid || key.endsWith(suffix)) {
            sessions.delete(key);
            pendingSubscriptions.delete(key);
            const ws = key.endsWith(suffix)
              ? key.slice(0, key.length - suffix.length)
              : undefined;
            matchedWs.push(ws);
          }
        }
        if (matchedWs.length === 0) return;
        set({ subscribedSessions: sessions });
        for (const ws of matchedWs) {
          void get()
            .sendRpc("session/unsubscribe", { session_id: sid }, ws)
            .catch(() => {});
        }
      },
    };
  });
