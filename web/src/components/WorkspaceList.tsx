import { memo, useEffect, useState, type ReactNode } from "react";
import {
  CaretDown,
  CaretRight,
  Cloud,
  FolderSimple,
  Plus,
  Robot,
  SidebarSimple,
} from "@phosphor-icons/react";

import type { WorkspaceListEntry } from "../api/workspaces";
import i18n from "../i18n";
import { openSessionPanel } from "../lib/sessionPanelNav";
import { useBotStore } from "../stores/botStore";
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
} from "../stores/workspaceBadges";
import { useWorkspaceStore } from "../stores/workspaceStore";
import { BotDialog, type BotDialogMode } from "./BotDialog";
import { SessionList } from "./SessionList";
import { WorkspaceUsage } from "./WorkspaceUsage";
import { ContextMenu, type ContextMenuItem } from "./ui/ContextMenu";
import { ListRow } from "./ui/ListRow";
import { Popover } from "./ui/Popover";
import { useConfirmDialog } from "./ui/useConfirmDialog";

function baseName(root: string): string {
  const parts = root.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? root;
}

function titleOf(ws: WorkspaceListEntry): string {
  return ws.display_name || baseName(ws.root) || ws.workspace_id;
}

/** Ensure `wsId` is mounted and active. Multiplexed WS never reconnects on switch. */
export async function routeToWorkspace(wsId: string): Promise<boolean> {
  const store = useWorkspaceStore.getState();
  const row = store.workspaces.find((item) => item.workspace_id === wsId);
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
      return false;
    }
    return true;
  }
  if (store.activeWorkspaceId !== wsId) {
    store.switchTo(wsId);
  }
  return true;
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

function hasUnread(
  wsId: string,
  unread: Record<string, true>,
  owners: Record<string, string>,
): boolean {
  for (const sessionId of Object.keys(unread)) {
    if (owners[sessionId] === wsId) return true;
  }
  return false;
}

function Indicator({ count }: { count: number }) {
  return (
    <span
      title={`${count} waiting for you`}
      aria-label={`${count} waiting for you`}
      className="inline-flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-(--_dk-amber-500) px-1 text-[9px] leading-none font-medium text-white"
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
      className={`panel-head-button${!disabled && danger ? " is-danger" : ""}`}
    >
      {children}
    </button>
  );
}

/** Left drawer: one folder row per workspace, with its own actions and roster. */
export const WorkspaceList = memo(function WorkspaceList({
  collapsed = false,
  onToggle,
}: {
  collapsed?: boolean;
  onToggle?: () => void;
} = {}) {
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
  const [botWorkspaceId, setBotWorkspaceId] = useState<string | null>(null);
  const [menu, setMenu] = useState<{
    x: number;
    y: number;
    items: ContextMenuItem[];
  } | null>(null);
  const [usageWsId, setUsageWsId] = useState<string | null>(null);

  useEffect(() => {
    // Non-blocking: browser mode resolves to a no-op.
    void useRemoteRailStore.getState().refresh();
  }, []);

  useEffect(() => {
    if (collapsed) {
      setMenu(null);
      setUsageWsId(null);
    }
  }, [collapsed]);

  const addWorkspace = () => addWorkspaceViaPicker();

  const newSession = async (wsId: string) => {
    if (!(await routeToWorkspace(wsId))) return;
    useSessionStore.getState().newSession(wsId);
  };

  const newBot = async (wsId: string) => {
    if (!(await routeToWorkspace(wsId))) return;
    setBotWorkspaceId(wsId);
    setBotDialog({ kind: "create" });
  };

  const removeWorkspace = async (ws: WorkspaceListEntry) => {
    const live = useWorkspaceStore
      .getState()
      .workspaces.find((w) => w.workspace_id === ws.workspace_id);
    if ((live?.active_turns ?? ws.active_turns) > 0) return;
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

  const closeBotDialog = () => {
    setBotDialog(null);
    setBotWorkspaceId(null);
  };

  const openCreatedBot = async (botId: string) => {
    const sessionId = await useBotStore.getState().openBot(botId, botWorkspaceId ?? undefined);
    if (sessionId) openSessionPanel(sessionId, undefined, botWorkspaceId ?? undefined);
  };

  const connectRemote = (target: RemoteRailTarget) => {
    void useRemoteRailStore.getState().connectRemote(target.id);
  };

  const returnToLocal = (ws: LocalWorkspaceSummary) => {
    void useRemoteRailStore.getState().switchBackToLocal(ws.root);
  };

  const renderLocalWorkspaceRow = (ws: LocalWorkspaceSummary) => (
    <ListRow
      key={`local:${ws.workspaceId}`}
      as="button"
      size="section"
      depth={0}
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
  );

  const renderRemoteWorkspaceRow = (target: RemoteRailTarget) => (
    <ListRow
      key={`remote:${target.id}`}
      as="button"
      size="section"
      depth={0}
      title={target.workspace ?? target.host ?? target.label}
      aria-disabled={connectingId === target.id}
      className="text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover)"
      onClick={() => {
        if (connectingId !== target.id) connectRemote(target);
      }}
    >
      <Cloud size={13} className="shrink-0 text-(--_dk-text-muted)" />
      <span className="min-w-0 truncate text-[11px]">{target.label}</span>
      {connectingId === target.id && (
        <span className="h-3 w-3 shrink-0 animate-spin rounded-full border border-(--_dk-text-muted) border-t-transparent" />
      )}
    </ListRow>
  );

  const renderWorkspace = (ws: WorkspaceListEntry) => {
    const isActive = ws.workspace_id === activeId;
    const isRemote = sessionMode === "remote";
    const remoteActive = isRemote && isActive;
    const open = openIds[ws.workspace_id] ?? isActive;
    // The permanent default workspace cannot be unmounted (daemon rejects it).
    const removable = ws.is_default !== true;
    const badge = byWorkspace[ws.workspace_id];
    const asking = badge?.asking.length ?? 0;
    // Expanded rows already paint per-session unread dots; the folded row needs its own.
    const hasUnreadMarker =
      !open && hasUnread(ws.workspace_id, unread, unreadOwners);
    const busy = ws.active_turns > 0;

    return (
      <div key={ws.workspace_id}>
        <ListRow
          as="div"
          size="section"
          depth={0}
          data-workspace-active={isActive ? "true" : undefined}
          data-remote-active={remoteActive ? "true" : undefined}
          onContextMenu={(event) => {
            const items: ContextMenuItem[] = [];
            items.push({
              id: "usage",
              label: "Usage",
              onClick: () => setUsageWsId(ws.workspace_id),
            });
            if (remoteActive) {
              items.push({
                id: "disconnect-ssh",
                label: "Disconnect SSH",
                onClick: () => {
                  void useRemoteRailStore.getState().switchBackToLocal();
                },
              });
            }
            if (removable) {
              items.push({
                id: "unmount",
                label: busy
                  ? "Unmount blocked: workspace has active turns"
                  : "Unmount workspace",
                disabled: busy,
                danger: true,
                onClick: () => {
                  void removeWorkspace(ws);
                },
              });
            }
            event.preventDefault();
            setMenu({ x: event.clientX, y: event.clientY, items });
          }}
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
            {isRemote ? (
              <Cloud size={13} className="shrink-0 text-(--_dk-text-muted)" />
            ) : (
              <FolderSimple size={13} className="shrink-0 text-(--_dk-text-muted)" />
            )}
            <span className="min-w-0 truncate text-[11px]">{titleOf(ws)}</span>
          </button>
          <span className="ml-auto flex shrink-0 items-center gap-1">
            {asking > 0 ? (
              <Indicator count={asking} />
            ) : (
              hasUnreadMarker && (
                <span
                  aria-label="unread"
                  title="unread"
                  data-workspace-unread="true"
                  className="h-1.5 w-1.5 shrink-0 rounded-full bg-(--_dk-cat-blue)"
                />
              )
            )}
          </span>
          <div className="flex shrink-0 items-center gap-0.5">
            <IconAction
              label={i18n.t("session.newSession")}
              onClick={() => void newSession(ws.workspace_id)}
            >
              <Plus size={12} />
            </IconAction>
            <IconAction
              label={i18n.t("bot.new")}
              onClick={() => void newBot(ws.workspace_id)}
            >
              <Robot size={12} />
            </IconAction>
          </div>
          <Popover
            width="auto"
            placement="down-right"
            open={usageWsId === ws.workspace_id}
            onOpenChange={(next) => {
              if (!next) {
                setUsageWsId((current) =>
                  current === ws.workspace_id ? null : current,
                );
              }
            }}
            className="pointer-events-none absolute inset-y-0 right-2 flex items-center"
            trigger={() => <span className="block h-px w-px" aria-hidden />}
          >
            <WorkspaceUsage workspaceId={ws.workspace_id} />
          </Popover>
        </ListRow>
        {open && <SessionList workspaceId={ws.workspace_id} depth={1} />}
      </div>
    );
  };

  const toggleLabel = collapsed
    ? i18n.t("session.expandSidebar")
    : i18n.t("session.collapseSidebar");
  const toggleButton = onToggle ? (
    <button
      type="button"
      onClick={onToggle}
      aria-expanded={!collapsed}
      aria-label={toggleLabel}
      title={toggleLabel}
      className="shell-rail-toggle"
    >
      <SidebarSimple size={14} />
    </button>
  ) : null;

  return (
    <div
      className={`flex h-full flex-col transition-colors duration-200 ease-out ${
        collapsed ? "bg-(--_dk-side)" : "bg-(--_dk-sidepanel)"
      }`}
    >
      {collapsed ? (
        <div className="flex h-[34px] shrink-0 items-center justify-center">
          {toggleButton}
        </div>
      ) : (
        <div className="panel-head">
          {toggleButton}
          <span className="panel-head-title">
            {i18n.t("session.workspacesTitle")}
          </span>
          <span className="flex shrink-0 items-center gap-0.5">
            {loading && (
              <span className="h-3 w-3 animate-spin rounded-full border border-(--_dk-text-muted) border-t-transparent" />
            )}
            <IconAction
              label={i18n.t("session.addWorkspace")}
              onClick={() => void addWorkspace()}
            >
              <Plus size={13} />
            </IconAction>
          </span>
        </div>
      )}
      {!collapsed && error && (
        <p className="px-2 py-1 text-[10px] text-(--_dk-ix-danger-fg)" title={error}>
          {error}
        </p>
      )}
      <div
        className={collapsed ? "hidden" : "min-h-0 flex-1 overflow-y-auto py-1"}
        aria-hidden={collapsed || undefined}
      >
        {workspaces.map(renderWorkspace)}
        {railError && (
          <p className="px-2 py-1 text-[10px] text-(--_dk-ix-danger-fg)" title={railError}>
            {railError}
          </p>
        )}
        {sessionMode === "remote" && localWorkspaces.map(renderLocalWorkspaceRow)}
        {sessionMode === "local" && remoteTargets.map(renderRemoteWorkspaceRow)}
      </div>
      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          items={menu.items}
          onClose={() => setMenu(null)}
        />
      )}
      {dialog}
      {botDialog && (
        <BotDialog
          mode={botDialog}
          workspaceId={botWorkspaceId ?? undefined}
          onClose={closeBotDialog}
          onCreated={(bot) => void openCreatedBot(bot.id)}
        />
      )}
    </div>
  );
});
