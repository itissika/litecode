import { create, type StoreApi, type UseBoundStore } from "zustand";

import { AgentWsClient, type WireEnvelope } from "../api/agentWs";
import { getAuthToken } from "../api/auth";
import type {
  ConnectionState,
  WireServerHello,
  WorkspaceChanged,
  SettingsChanged,
  ServerStats,
  LogLine,
  AgentsChanged,
  SessionSnapshot,
  ModelInfo,
  BufferLoaded,
  BufferItemNotification,
  CompactLifecycle,
  SubagentBound,
  SessionList,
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
import type { WorkspaceChangeKind } from "../api/workspace";
import { useWorkspaceStore, type WorkspacePartial } from "./workspaceStore";
import { useWorkspaceBadgesStore } from "./workspaceBadges";
import { markUnread } from "./unreadStore";
import { useBashStore } from "./bashStore";
import { useToastStore } from "./toastStore";
import { useEngineStore } from "./engineStore";
import { useWorkspaceChangeStore } from "./workspaceChangeStore";
import { useKnowledgeStore } from "./knowledgeStore";
import type { KnowledgeChanged } from "../api/knowledge";
import {
  noteRootAttached,
  noteSessionListSettled,
  noteTransportFailed,
  whenCentreSettled,
} from "../lib/centreSettle";
import { whenIdle } from "../lib/idle";
import { botForSession, sessionDisplayTitle } from "../lib/botDirectory";
import { maybeNotifyTurnEnd } from "../lib/turnNotification";

interface StoreLike {
  getState: () => any;
}
interface SiblingStores {
  session?: StoreLike;
  bot?: StoreLike;
  turn?: StoreLike;
  message?: StoreLike;
  editor?: StoreLike;
  tree?: StoreLike;
  settings?: StoreLike;
  telemetry?: StoreLike;
  git?: StoreLike;
  lsp?: (env: WireEnvelope) => boolean;
  terminal?: (env: WireEnvelope) => boolean;
  terminalCloseAll?: () => void;
}

/** Pick the notification title's bot identity. `null` is explicit no-bot and
 * must not fall back to a stale directory record; only a missing field does. */
export function sessionTitleBot(
  row: { bot?: SessionBotIdentity | null } | undefined,
  directory: { name?: string } | undefined,
): { name?: string } | null | undefined {
  if (row && row.bot !== undefined) return row.bot;
  return directory;
}

const siblingStores: SiblingStores = {};

/** Called by sibling stores during module initialisation. */
export function attachSiblingStores(next: Partial<SiblingStores>): void {
  Object.assign(siblingStores, next);
}

interface ConnectionStore {
  state: ConnectionState;
  project: string;
  /** Server binary version from server/hello. */
  serverVersion: string;
  /** Build channel from server/hello: dev | nightly | official */
  serverVersionChannel: string;
  /** Stable workspace identity from server/hello. */
  workspaceId: string;
  /** Server OS from server/hello. Kept across a socket drop so the file
      panel can still offer "open with the default app" while reconnecting. */
  hostOs: string;
  /** Sessions currently subscribed on the live socket. Cleared on every
      drop so AgentPanels re-subscribe themselves on (re)connect. */
  subscribedSessions: Set<string>;

  init: () => void;
  destroy: () => void;
  sendRpc: <T = unknown>(
    method: string,
    params?: Record<string, unknown>,
  ) => Promise<T>;
  dispatchEnvelope: (env: WireEnvelope) => void;
  /** Re-route the socket at another workspace without a disconnect toast. */
  switchWorkspace: (wsId: string) => void;
  /** Drop the socket when the last workspace unmounted (no 400 retry loop). */
  pauseWorkspace: () => void;
  ensureSubscribe: (sid: string) => Promise<void>;
  unsubscribeSession: (sid: string) => void;
}

let wsClient: AgentWsClient | null = null;
let unbindTransportNudge: (() => void) | null = null;
let unbindDesktopMounts: (() => void) | null = null;
const pendingSubscriptions = new Map<string, Promise<void>>();

/** Sibling pushes carry their origin workspace at the envelope top level. */
function envelopeWorkspaceId(env: WireEnvelope): string | undefined {
  const raw = env.workspace_id;
  return typeof raw === "string" && raw.length > 0 ? raw : undefined;
}

/** Desktop mounted a folder: refresh the registry then follow it. */
type MountBridge = {
  onWorkspaceMounted?: (cb: (root: string) => void) => () => void;
};

function bindDesktopWorkspaceMounts(): () => void {
  const bridge = window.litecode as unknown as MountBridge | undefined;
  const subscribe = bridge?.onWorkspaceMounted;
  if (typeof subscribe !== "function") return () => {};
  return subscribe((root: string) => {
    const store = useWorkspaceStore.getState();
    void store.refreshWorkspaces().then(() => {
      const hit = useWorkspaceStore
        .getState()
        .workspaces.find((entry) => entry.root === root);
      if (hit) useWorkspaceStore.getState().switchTo(hit.workspace_id);
    });
  });
}

/** Foreground check for a socket that is still OPEN but no longer receiving.
 *  Background timers are throttled, so focus handles the return itself. */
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
              // Pushes may have been missed while the socket was down (§10.2).
              useKnowledgeStore.getState().onReconnect();
              // WP-086: one unified session/list on every (re)connect, so
              // child sessions + raw status don't depend on SessionList mount.
              siblingStores.session?.getState().listSessions();
            } else {
              // Any non-connected state means the server has dropped our
              // per-socket subscriptions (a fresh socket starts empty).
              // Clear the local record so each AgentPanel re-subscribes
              // itself on (re)connect via its own connection-state effect.
              set({ state: connection, subscribedSessions: new Set() });
              // A restarted sidecar numbers compaction states from zero again;
              // drop the old baseline so its first snapshot is not ignored.
              siblingStores.turn?.getState().resetCompactionRevisions();
              // WP-184 / WP-176: never auto-send agent/permission deny on
              // disconnect. Keep local permissionQueue as optimistic UI;
              // the next session snapshot's pending_permissions overwrites it.
              // A failed or dropped socket must not hold back startup work
              // waiting on the centre (engines, summary, file tree).
              if (connection === "disconnected" || connection === "reconnecting") {
                noteTransportFailed();
              }
            }
            siblingStores.telemetry?.getState().onConnectionChange(connection);
          },
          onEnvelope: (env) => {
            get().dispatchEnvelope(env);
          },
          onError: (error) => {
            // Explicit WS handshake/transport error surface — never silent
            // (G3: handshake failure must be visible to the user).
            useToastStore.getState().showToast(error, "error");
          },
        });

        set({ state: "connecting" });
        const client = wsClient;
        void (async () => {
          let booted: string | null = null;
          let httpRoster = true;
          try {
            // P0-4/5: the first socket must carry ?workspace_id=.
            booted = await useWorkspaceStore.getState().bootstrap();
          } catch {
            // Mock/legacy transport without /api/workspaces: connect as before.
            httpRoster = false;
          }
          if (wsClient !== client) return;
          if (!booted && httpRoster) {
            // 0 mounted workspaces: park the socket, the empty state owns the
            // window. Any first mount routes through switchWorkspace.
            client.pause();
            return;
          }
          if (booted) client.setWorkspaceId?.(booted);
          client.connect();
        })();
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
        // Kill every live terminal before tearing down the socket so no backend
        // PTY is orphaned on app-level exit.
        siblingStores.terminalCloseAll?.();
        siblingStores.telemetry?.getState().reset();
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
      ): Promise<T> => {
        if (!wsClient || !wsClient.isConnected()) {
          return Promise.reject(
            new Error("No connected WS for RPC: " + method),
          );
        }
        return wsClient.sendJsonRpc<T>(method, params);
      },

      dispatchEnvelope: (env) => {
        // LSP / terminal push frames are handled by sibling helpers first.
        if (siblingStores.lsp?.(env)) {
          return;
        }
        if (siblingStores.terminal?.(env)) {
          return;
        }

        const method: string | undefined = env.method;
        const params: Record<string, unknown> | undefined = env.params;

        if (!method) {
          return;
        }

        const session = siblingStores.session?.getState();
        const turn = siblingStores.turn?.getState();
        const message = siblingStores.message?.getState();
        const editor = siblingStores.editor?.getState();
        const tree = siblingStores.tree?.getState();
        const settings = siblingStores.settings?.getState();
        const telemetry = siblingStores.telemetry?.getState();
        const git = siblingStores.git?.getState();

        switch (method) {
          case "server/hello": {
            const hello = params as unknown as WireServerHello;
            if (!hello.workspace_id || !hello.project) {
              console.error(
                "[connection] server/hello missing workspace identity",
                hello,
              );
            }
            settings?.setRevision(hello.settings_revision);
            // Engines are not first-screen: fetch once the centre settled and
            // the browser is idle. Views still pull on demand.
            void whenCentreSettled()
              .then(whenIdle)
              .then(() => useEngineStore.getState().ensureLoaded());
            void settings?.noteWorkspaceReady();
            // hello.session_id is empty string in single-WS mode; only set
            // global info (project, workspace_id, models, settings_revision, etc.).
            set({
              project: hello.project,
              serverVersion: hello.version ?? "",
              serverVersionChannel: hello.version_channel ?? "",
              workspaceId: hello.workspace_id ?? "",
              hostOs: hello.host_os ?? "",
            });
            session?.onHello(hello);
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
            session?.onModelsChanged(payload.models ?? []);
            return;
          }

          case "agents/changed": {
            const payload = params as unknown as AgentsChanged;
            session?.onPrimaryAgentsChanged(payload.agents ?? []);
            return;
          }

          case "session/snapshot": {
            const snap = params as unknown as SessionSnapshot;
            session?.applySnapshot(snap);
            return;
          }

          case "session/list": {
            const payload = params as unknown as SessionList;
            const ownerWs = envelopeWorkspaceId(env);
            const activeWs = useWorkspaceStore.getState().activeWorkspaceId;
            const targetWs = ownerWs ?? activeWs ?? "";
            if (targetWs) {
              useWorkspaceBadgesStore
                .getState()
                .applySessionList(targetWs, payload.sessions);
            }
            // A sibling roster must not reshuffle the open panel.
            if (ownerWs && activeWs && ownerWs !== activeWs) {
              noteSessionListSettled();
              return;
            }
            session?.onSessionList(payload.sessions, payload.folders ?? []);
            noteSessionListSettled();
            return;
          }

          case "bot/changed": {
            const payload = params as unknown as BotChanged;
            siblingStores.bot?.getState().applyBotEvent(payload);
            return;
          }

          case "session/lifecycle": {
            const lc = params as unknown as SessionLifecycle;
            const ownerWs = envelopeWorkspaceId(env);
            const activeWs = useWorkspaceStore.getState().activeWorkspaceId;
            const targetWs = ownerWs ?? activeWs ?? "";
            if (targetWs) {
              useWorkspaceBadgesStore.getState().applyLifecycle(targetWs, lc);
            }
            // Background workspace: badge + unread only, never the live panel.
            if (ownerWs && activeWs && ownerWs !== activeWs) {
              if (lc.event === "turn_finished") {
                markUnread(lc.session_id, ownerWs);
              }
              return;
            }
            session?.onSessionLifecycle(lc);
            if (lc.event === "turn_started" && lc.turn?.turn_id) {
              turn?.onTurnStarted({
                session_id: lc.session_id,
                turn_id: lc.turn.turn_id,
                input: "",
                step_max: lc.turn.step_max,
              });
            }
            return;
          }

          case "session/attached": {
            const attached = params as { session_id: string; turn: any };
            session?.onSessionAttached(attached);
            return;
          }

          case "buffer/loaded": {
            const loaded = params as unknown as BufferLoaded;
            message?.onBufferLoaded(loaded.session_id, loaded);
            return;
          }

          case "buffer/item": {
            const bi = params as unknown as BufferItemNotification;
            message?.onBufferItem(bi.session_id, bi);
            return;
          }

          case "agent/subagent_bound": {
            const bound = params as unknown as SubagentBound;
            message?.onSubagentBound(bound.session_id, bound);
            // The child session now exists server-side, but `session/list` is
            // only pushed on create/delete — re-pull so the roster and the
            // subagent tool rows can label it without waiting for a subscribe.
            session?.listSessions();
            return;
          }

          case "session/pending_messages": {
            const pending = params as unknown as {
              session_id: string;
              pending_messages?: PendingMessage[];
            };
            turn?.applyPendingMessages(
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
            const turnSlice = turn?.byId?.get(rev.session_id);
            if (
              turnSlice?.runState === "running" ||
              turnSlice?.runState === "cancelling"
            ) {
              turn?.onTranscriptReverted?.(rev.session_id);
            }
            message?.onBufferReverted(rev.session_id, rev);
            return;
          }

          case "session/compact_lifecycle": {
            const life = params as unknown as CompactLifecycle;
            session?.applySnapshot(life.snapshot);
            turn?.onCompactLifecycle?.(life);
            return;
          }

          case "agent/operation_result": {
            session?.onOperationResult(params as unknown as OperationResult);
            return;
          }

          case "agent/permission_request": {
            const pr = params as unknown as PermissionRequest;
            turn?.onPermissionRequest(pr.session_id, pr);
            return;
          }

          case "agent/turn_started": {
            turn?.onTurnStarted(params as unknown as TurnStarted);
            return;
          }

          case "agent/turn_event": {
            turn?.onTurnEvent(params as unknown as TurnEventEnvelope);
            return;
          }

          case "agent/turn_finished": {
            const finished = params as unknown as TurnFinished;
            turn?.onTurnFinished(finished);
            // Subagent turns stay quiet: forwarded children carry
            // `parent_session_id`, and an explicitly opened child panel is
            // identifiable from the session list.
            const rows = session?.sessions as
              | Array<{
                  id: string;
                  title?: string | null;
                  preview?: string;
                  parent_session_id?: string | null;
                  bot?: SessionBotIdentity | null;
                }>
              | undefined;
            const row = rows?.find((entry) => entry.id === finished.session_id);
            if (!finished.parent_session_id && !row?.parent_session_id) {
              const botRows = siblingStores.bot?.getState().bots ?? [];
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

          case "workspace/mounted": {
            const entry = params as unknown as WorkspacePartial | undefined;
            if (entry?.workspace_id) {
              useWorkspaceStore.getState().applyMounted(entry);
            }
            return;
          }

          case "workspace/unmounted": {
            const wsId = (params as { workspace_id?: string } | undefined)
              ?.workspace_id;
            if (wsId) {
              useWorkspaceStore.getState().applyUnmounted(wsId);
              useWorkspaceBadgesStore.getState().forget(wsId);
            }
            return;
          }

          case "workspace/changed": {
            const { paths, kind } = params as unknown as WorkspaceChanged;
            const changeKind = kind as WorkspaceChangeKind;
            useWorkspaceChangeStore.getState().record(paths, changeKind);
            void editor?.handleWorkspaceChange(paths, changeKind);
            void tree?.handleWorkspaceChange(paths, changeKind);
            settings?.handleWorkspaceChange?.(paths, changeKind);
            git?.scheduleRefresh?.(paths);
            return;
          }

          case "knowledge/changed": {
            useKnowledgeStore
              .getState()
              .onKnowledgeChanged(params as unknown as KnowledgeChanged);
            return;
          }

          case "git/head": {
            // Absent `history` stays true: older servers only sent this for HEAD.
            const history =
              (params as { history?: boolean } | undefined)?.history !== false;
            if (history) useWorkspaceChangeStore.getState().recordHead();
            git?.scheduleRefresh?.(undefined, { history });
            return;
          }

          case "settings/changed": {
            settings?.onRemoteSettingsChanged(
              params as unknown as SettingsChanged,
            );
            void useEngineStore.getState().ensureLoaded();
            return;
          }

          case "server/stats": {
            telemetry?.onServerStats(params as unknown as ServerStats);
            return;
          }

          case "log/line": {
            telemetry?.onLogLine(params as unknown as LogLine);
            return;
          }
        }
      },

      switchWorkspace: (wsId) => {
        if (!wsId) return;
        // Route only; the workspace store owns the active selection. A
        // deliberate switch is not a failure, so no error toast and no backoff.
        pendingSubscriptions.clear();
        wsClient?.reconnectForWorkspace(wsId);
      },

      pauseWorkspace: () => {
        pendingSubscriptions.clear();
        wsClient?.pause();
      },

      ensureSubscribe: (sid) => {
        if (!sid) return Promise.reject(new Error("Session ID is required"));
        if (get().subscribedSessions.has(sid)) return Promise.resolve();
        const pending = pendingSubscriptions.get(sid);
        if (pending) return pending;

        let request!: Promise<void>;
        request = get()
          .sendRpc("session/subscribe", { session_id: sid })
          .then(() => {
            if (pendingSubscriptions.get(sid) !== request) return;
            const sessions = new Set(get().subscribedSessions);
            sessions.add(sid);
            set({ subscribedSessions: sessions });
            noteRootAttached();
          })
          .finally(() => {
            if (pendingSubscriptions.get(sid) === request) {
              pendingSubscriptions.delete(sid);
            }
          });
        pendingSubscriptions.set(sid, request);
        return request;
      },

      unsubscribeSession: (sid) => {
        pendingSubscriptions.delete(sid);
        const sessions = new Set(get().subscribedSessions);
        if (!sessions.has(sid)) return;
        sessions.delete(sid);
        set({ subscribedSessions: sessions });
        void get()
          .sendRpc("session/unsubscribe", { session_id: sid })
          .catch(() => {});
      },
    };
  });
