import { useEffect, useState, type ReactNode } from "react";
import {
  CaretDown,
  CaretRight,
  FolderSimple,
  Info,
  Plus,
  Power,
  Robot,
  Terminal,
} from "@phosphor-icons/react";

import type { WorkspaceListEntry } from "../api/workspaces";
import { openSessionPanel } from "../lib/sessionPanelNav";
import { setActiveDockviewWorkspace } from "../dockview/workbench/host";
import { useBotStore } from "../stores/botStore";
import { useConnectionStore } from "../stores/connectionStore";
import {
  useRemoteRailStore,
  type LocalWorkspaceSummary,
  type RemoteRailTarget,
} from "../stores/remoteRailStore";
import { useSessionStore } from "../stores/sessionStore";
import { useToastStore } from "../stores/toastStore";
import { useUnreadStore } from "../stores/unreadStore";
import {
  useWorkspaceBadgesStore,
  type SessionListRow,
} from "../stores/workspaceBadges";
import { useWorkspaceStore } from "../stores/workspaceStore";
import { BotDialog, type BotDialogMode } from "./BotDialog";
import { SessionList } from "./SessionList";
import { WorkspaceUsage } from "./WorkspaceUsage";
import { ListRow } from "./ui/ListRow";
import { Popover } from "./ui/Popover";
import { useConfirmDialog } from "./ui/useConfirmDialog";

const SOCKET_WAIT_MS = 2500;
const SOCKET_POLL_MS = 50;

function baseName(root: string): string {
  const parts = root.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? root;
}

function titleOf(ws: WorkspaceListEntry): string {
  return ws.display_name || baseName(ws.root) || ws.workspace_id;
}

/** A switch re-handshakes the socket; the next RPC needs it routed again. */
function waitForSocket(
  wsId?: string,
  limit: number = SOCKET_WAIT_MS,
): Promise<void> {
  const ready = () => {
    const conn = useConnectionStore.getState();
    if (conn.state !== "connected") return false;
    return !wsId || conn.workspaceId === wsId;
  };
  if (ready()) return Promise.resolve();
  return new Promise((resolve) => {
    const started = Date.now();
    const timer = setInterval(() => {
      if (ready() || Date.now() - started > limit) {
        clearInterval(timer);
        resolve();
      }
    }, SOCKET_POLL_MS);
  });
}

/** Point the routed socket and the active dock at `wsId` before any RPC. */
async function routeToWorkspace(wsId: string): Promise<void> {
  const store = useWorkspaceStore.getState();
  const row = store.workspaces.find((item) => item.workspace_id === wsId);
  // A cold registry row has no live instance: mount it instead of routing a
  // socket at it, which the server would reject with a 404 handshake (P1-2).
  if (row && !row.mounted) {
    await store.addWorkspace(row.root);
    const mounted = useWorkspaceStore
      .getState()
      .workspaces.find(
        (item) => item.workspace_id === wsId && item.mounted,
      );
    if (!mounted) {
      const error = useWorkspaceStore.getState().error;
      useToastStore
        .getState()
        .showToast(error || `Cannot open workspace: ${titleOf(row)}`, "error");
      return;
    }
    setActiveDockviewWorkspace(wsId);
  } else if (store.activeWorkspaceId !== wsId) {
    store.switchTo(wsId);
    setActiveDockviewWorkspace(wsId);
  }
  // P1-9: an equal id does not prove a routed socket; always wait.
  await waitForSocket(wsId);
}

/** Folder picker → mount. Shared by the rail and the stage empty state. */
export async function addWorkspaceViaPicker(): Promise<void> {
  const bridge = window.litecode;
  const picked = bridge?.pickWorkspaceFolder
    ? await bridge.pickWorkspaceFolder()
    : window.prompt("Workspace folder path");
  const root = picked?.trim();
  if (!root) return;
  await useWorkspaceStore.getState().addWorkspace(root);
}

async function openBackgroundSession(wsId: string, sessionId: string): Promise<void> {
  await routeToWorkspace(wsId);
  openSessionPanel(sessionId);
}

function countUnread(
  wsId: string,
  unread: Record<string, true>,
  owners: Record<string, string>,
): number {
  let total = 0;
  for (const sessionId of Object.keys(unread)) {
    if (owners[sessionId] === wsId) total += 1;
  }
  return total;
}

function Indicator({ tone, count }: { tone: "running" | "ask" | "unread"; count: number }) {
  const fill =
    tone === "ask"
      ? "bg-(--_dk-amber-500)"
      : tone === "unread"
        ? "bg-(--_dk-accent-hover)"
        : "bg-(--_dk-cat-blue)";
  const label =
    tone === "ask" ? "waiting for you" : tone === "unread" ? "unread" : "running";
  return (
    <span
      title={`${count} ${label}`}
      aria-label={`${count} ${label}`}
      className={`inline-flex h-3.5 min-w-3.5 items-center justify-center rounded-full px-1 text-[9px] leading-none font-medium text-white ${fill}`}
    >
      {count > 99 ? "99+" : count}
    </span>
  );
}

function IconAction({
  label,
  onClick,
  disabled,
  danger = false,
  children,
}: {
  label: string;
  onClick: () => void;
  disabled?: boolean;
  danger?: boolean;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      disabled={disabled}
      onClick={(event) => {
        event.stopPropagation();
        onClick();
      }}
      className={[
        "flex h-5 w-5 shrink-0 items-center justify-center rounded transition-colors",
        disabled
          ? "cursor-not-allowed text-(--_dk-text-disabled) opacity-50"
          : "text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-primary)",
        !disabled && danger ? "hover:text-(--_dk-red-500)" : "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      {children}
    </button>
  );
}

function BackgroundSessions({
  wsId,
  sessions,
}: {
  wsId: string;
  sessions: SessionListRow[];
}) {
  if (sessions.length === 0) {
    return (
      <p className="px-3 py-2 text-[10px] text-(--_dk-text-disabled)">No sessions</p>
    );
  }
  return (
    <div className="max-h-[45vh] overflow-y-auto">
      {sessions.slice(0, 50).map((row) => (
        <button
          key={row.id}
          type="button"
          title={row.preview}
          onClick={() => void openBackgroundSession(wsId, row.id)}
          className="flex w-full items-center gap-2 px-3 py-1 text-left text-[11px] text-(--_dk-text-secondary) transition-colors hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-primary)"
        >
          <span className="min-w-0 flex-1 truncate">
            {row.title || row.preview || row.id.slice(0, 8)}
          </span>
        </button>
      ))}
    </div>
  );
}

/** Left drawer: one folder row per workspace, with its own actions and roster. */
export function WorkspaceList() {
  const workspaces = useWorkspaceStore((s) => s.workspaces);
  const activeId = useWorkspaceStore((s) => s.activeWorkspaceId);
  const loading = useWorkspaceStore((s) => s.loading);
  const error = useWorkspaceStore((s) => s.error);
  const sessionMode = useRemoteRailStore((s) => s.sessionMode);
  const remoteTargets = useRemoteRailStore((s) => s.remoteTargets);
  const localWorkspaces = useRemoteRailStore((s) => s.localWorkspaces);
  const connectingId = useRemoteRailStore((s) => s.connectingId);
  const railError = useRemoteRailStore((s) => s.error);
  const byWorkspace = useWorkspaceBadgesStore((s) => s.byWorkspace);
  const unread = useUnreadStore((s) => s.unread);
  const unreadOwners = useUnreadStore((s) => s.wsBySession);
  const { confirm, dialog } = useConfirmDialog();
  const [openIds, setOpenIds] = useState<Record<string, boolean>>({});
  const [botDialog, setBotDialog] = useState<BotDialogMode | null>(null);
  const [remoteOpen, setRemoteOpen] = useState(true);

  useEffect(() => {
    // Non-blocking: browser mode resolves to a no-op.
    void useRemoteRailStore.getState().refresh();
  }, []);

  const addWorkspace = () => addWorkspaceViaPicker();

  const newSession = async (wsId: string) => {
    await routeToWorkspace(wsId);
    useSessionStore.getState().newSession();
  };

  const newBot = async (wsId: string) => {
    await routeToWorkspace(wsId);
    setBotDialog({ kind: "create" });
  };

  const removeWorkspace = async (ws: WorkspaceListEntry) => {
    if (ws.active_turns > 0) return;
    const ok = await confirm({
      title: "Remove workspace",
      body: `${titleOf(ws)} is unmounted and dropped from the registry.`,
      danger: true,
      confirmLabel: "Remove",
      cancelLabel: "Cancel",
    });
    if (!ok) return;
    await useWorkspaceStore.getState().removeWorkspace(ws.workspace_id, true);
  };

  const closeBotDialog = () => setBotDialog(null);

  const openCreatedBot = async (botId: string) => {
    const sessionId = await useBotStore.getState().openBot(botId);
    if (sessionId) openSessionPanel(sessionId);
  };

  const connectRemote = (target: RemoteRailTarget) => {
    void useRemoteRailStore.getState().connectRemote(target.id);
  };

  const returnToLocal = (ws: LocalWorkspaceSummary) => {
    void useRemoteRailStore.getState().switchBackToLocal(ws.root);
  };

  /** Remote mode: the surviving local daemon roster, one click away. */
  const renderLocalBridges = () => (
    <div className="border-t border-(--_dk-line)" data-testid="rail-local-bridges">
      <div className="flex h-7 items-center px-2 text-[10px] font-medium uppercase tracking-wide text-(--_dk-text-muted)">
        Local Workspaces
      </div>
      {localWorkspaces.length === 0 ? (
        <p className="px-3 py-1 text-[10px] text-(--_dk-text-disabled)">No local daemon</p>
      ) : (
        localWorkspaces.map((ws) => (
          <ListRow
            key={ws.workspaceId}
            as="button"
            size="section"
            title={ws.root}
            className="text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover)"
            onClick={() => returnToLocal(ws)}
          >
            <FolderSimple size={13} className="shrink-0 text-(--_dk-text-muted)" />
            <span className="min-w-0 truncate text-[11px]">{ws.displayName}</span>
            {ws.activeTurns && (
              <span className="ml-auto h-1.5 w-1.5 shrink-0 rounded-full bg-(--_dk-cat-blue)" />
            )}
          </ListRow>
        ))
      )}
    </div>
  );

  /** Local mode: saved SSH targets; connecting keeps this daemon alive. */
  const renderRemoteTargets = () => (
    <div className="border-t border-(--_dk-line)" data-testid="rail-remote-targets">
      <button
        type="button"
        aria-expanded={remoteOpen}
        onClick={() => setRemoteOpen((value) => !value)}
        className="flex w-full items-center gap-1 px-2 py-1.5 text-[10px] font-medium uppercase tracking-wide text-(--_dk-text-muted) hover:bg-(--_dk-ix-bg-hover)"
      >
        {remoteOpen ? (
          <CaretDown size={10} weight="bold" />
        ) : (
          <CaretRight size={10} weight="bold" />
        )}
        <span className="truncate">Remote / SSH</span>
        <span className="ml-auto">{remoteTargets.length}</span>
      </button>
      {remoteOpen &&
        remoteTargets.map((target) => (
          <ListRow
            key={target.id}
            as="button"
            size="section"
            title={target.workspace ?? target.host ?? target.label}
            aria-disabled={connectingId === target.id}
            className="text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover)"
            onClick={() => {
              if (connectingId !== target.id) connectRemote(target);
            }}
          >
            <Terminal size={13} className="shrink-0 text-(--_dk-text-muted)" />
            <span className="min-w-0 truncate text-[11px]">{target.label}</span>
            {target.host && (
              <span className="ml-auto shrink-0 text-[10px] text-(--_dk-text-muted)">
                SSH · {target.host}
              </span>
            )}
            {connectingId === target.id && (
              <span className="h-3 w-3 shrink-0 animate-spin rounded-full border border-(--_dk-text-muted) border-t-transparent" />
            )}
          </ListRow>
        ))}
    </div>
  );

  const renderWorkspace = (ws: WorkspaceListEntry) => {
    const isActive = ws.workspace_id === activeId;
    const remoteActive = sessionMode === "remote" && isActive;
    const open = openIds[ws.workspace_id] ?? isActive;
    const badge = byWorkspace[ws.workspace_id];
    const running = badge?.running.length ?? 0;
    const asking = badge?.asking.length ?? 0;
    const unreadCount = countUnread(ws.workspace_id, unread, unreadOwners);
    const busy = ws.active_turns > 0;

    return (
      <div key={ws.workspace_id}>
        <ListRow
          as="div"
          size="section"
          data-remote-active={remoteActive ? "true" : undefined}
          className={
            isActive
              ? "bg-(--_dk-ix-bg-selected) text-(--_dk-text-primary)"
              : "text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover)"
          }
        >
          <button
            type="button"
            title={ws.root}
            aria-expanded={open}
            onClick={() =>
              setOpenIds((current) => ({ ...current, [ws.workspace_id]: !open }))
            }
            className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
          >
            {open ? (
              <CaretDown size={10} weight="bold" className="shrink-0" />
            ) : (
              <CaretRight size={10} weight="bold" className="shrink-0" />
            )}
            <FolderSimple size={13} className="shrink-0 text-(--_dk-text-muted)" />
            <span className="min-w-0 truncate text-[11px]">{titleOf(ws)}</span>
            {remoteActive && (
              <span className="shrink-0 text-[10px] tracking-wide text-(--_dk-text-muted)">
                SSH
              </span>
            )}
          </button>
          <span className="ml-auto flex shrink-0 items-center gap-1">
            {running > 0 && <Indicator tone="running" count={running} />}
            {asking > 0 && <Indicator tone="ask" count={asking} />}
            {unreadCount > 0 && <Indicator tone="unread" count={unreadCount} />}
          </span>
          <div className="flex shrink-0 items-center gap-0.5">
            <IconAction label="New session" onClick={() => void newSession(ws.workspace_id)}>
              <Plus size={12} />
            </IconAction>
            <IconAction label="New bot" onClick={() => void newBot(ws.workspace_id)}>
              <Robot size={12} />
            </IconAction>
            <Popover
              width="auto"
              placement="down-right"
              trigger={({ toggle }) => (
                <IconAction label="Usage" onClick={toggle}>
                  <Info size={12} />
                </IconAction>
              )}
            >
              <WorkspaceUsage workspaceId={ws.workspace_id} />
            </Popover>
            <IconAction
              label={busy ? "Unmount blocked: workspace has active turns" : "Unmount workspace"}
              disabled={busy}
              danger
              onClick={() => void removeWorkspace(ws)}
            >
              <Power size={12} />
            </IconAction>
          </div>
        </ListRow>
        {open && (
          <div className="border-b border-(--_dk-line) pb-1">
            {isActive ? (
              <div className="h-[min(45vh,420px)] overflow-hidden">
                <SessionList embedded />
              </div>
            ) : (
              <BackgroundSessions
                wsId={ws.workspace_id}
                sessions={badge?.sessions ?? []}
              />
            )}
          </div>
        )}
      </div>
    );
  };

  return (
    <div className="flex h-full flex-col bg-(--_dk-overlay)">
      <div className="flex h-9 shrink-0 items-center justify-between border-b border-(--_dk-line) px-2">
        <span className="text-[10px] font-medium uppercase tracking-wide text-(--_dk-text-muted)">
          Workspaces
        </span>
        <span className="flex items-center gap-1">
          {loading && (
            <span className="h-3 w-3 animate-spin rounded-full border border-(--_dk-text-muted) border-t-transparent" />
          )}
          <IconAction label="Add workspace" onClick={() => void addWorkspace()}>
            <Plus size={13} />
          </IconAction>
        </span>
      </div>
      {error && (
        <p className="px-2 py-1 text-[10px] text-(--_dk-ix-danger-fg)" title={error}>
          {error}
        </p>
      )}
      <div className="min-h-0 flex-1 overflow-y-auto py-1">
        {workspaces.length === 0 ? (
          <div className="px-3 py-2" data-testid="rail-empty-hint">
            <p className="text-[11px] text-(--_dk-text-secondary)">
              {loading ? "Loading workspaces…" : "No workspaces yet"}
            </p>
            {!loading && (
              <>
                <p className="mt-1 text-[10px] leading-snug text-(--_dk-text-disabled)">
                  点击 + 添加工作区目录 / Click + to add a folder
                </p>
                <button
                  type="button"
                  onClick={() => void addWorkspace()}
                  className="mt-2 flex w-full items-center justify-center gap-1 rounded-md border border-(--_dk-line) px-2 py-1 text-[11px] text-(--_dk-text-secondary) transition-colors hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-primary)"
                >
                  <Plus size={12} weight="bold" />
                  Add workspace
                </button>
              </>
            )}
          </div>
        ) : (
          workspaces.map(renderWorkspace)
        )}
        {railError && (
          <p className="px-2 py-1 text-[10px] text-(--_dk-ix-danger-fg)" title={railError}>
            {railError}
          </p>
        )}
        {sessionMode === "remote" && renderLocalBridges()}
        {sessionMode === "local" && remoteTargets.length > 0 && renderRemoteTargets()}
      </div>
      {dialog}
      {botDialog && (
        <BotDialog
          mode={botDialog}
          onClose={closeBotDialog}
          onCreated={(bot) => void openCreatedBot(bot.id)}
        />
      )}
    </div>
  );
}
