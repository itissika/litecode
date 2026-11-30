import {
  Fragment,
  useCallback,
  useEffect,
  useMemo,
  useState,
  type MouseEvent,
  type ReactNode,
} from "react";
import { ArrowCounterClockwise, CaretDown, CaretRight, FolderSimple, Robot, Trash } from "@phosphor-icons/react";

import type { BotInfo, SessionFolder, SessionInfo } from "../api/types";
import { useConnectionStore } from "../stores/connectionStore";
import { getBotBucket, useBotStore } from "../stores/botStore";
import { getSessionBucket, useSessionStore } from "../stores/sessionStore";
import { useWorkspaceStore } from "../stores/workspaceStore";
import { useToastStore } from "../stores/toastStore";
import { useUnreadStore } from "../stores/unreadStore";
import { BotDialog, type BotDialogMode } from "./BotDialog";
import { BotItem } from "./BotItem";
import { SessionItem } from "./SessionItem";
import { SessionFolderHeader } from "./SessionFolderHeader";
import { ContextMenu, type ContextMenuItem } from "./ui/ContextMenu";
import { useConfirmDialog } from "./ui/useConfirmDialog";
import { ListRow } from "./ui/ListRow";
import { folderScope, type FolderScope } from "../lib/botFolders";
import { botFolderId, botForSession, botParentId, sessionDisplayTitle } from "../lib/botDirectory";
import { botChildren, botRoots, botSubtree } from "../lib/botOrg";
import { reorderFolderIds } from "../lib/sessionFolders";
import { openSessionPanel } from "../lib/sessionPanelNav";
import {
  watchCenterSessionMarkers,
  type CenterSessionMarkers,
} from "../dockview/workbench/queries";
import { routeToWorkspace } from "./WorkspaceList";
import i18n from "../i18n";

const COLLAPSED_KEY = "litecode.sessionFolders.collapsed";

/** Next frame: the dock is visible before a panel is added to a just-routed
 *  workspace, so Dockview measures a real box instead of 0×0. */
function nextFrame(): Promise<void> {
  return new Promise<void>((resolve) =>
    requestAnimationFrame(() => resolve()),
  );
}
type MenuState =
  | { kind: "session"; id: string; x: number; y: number }
  | { kind: "bot"; id: string; x: number; y: number }
  | { kind: "folder"; id: string; x: number; y: number };

function loadCollapsed(key: string): Record<string, boolean> {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    return parsed && typeof parsed === "object"
      ? (parsed as Record<string, boolean>)
      : {};
  } catch {
    return {};
  }
}

const DEFAULT_BOT_GROUP_KEY = "__default_bots__";
const DEFAULT_SESSION_GROUP_KEY = "__default_sessions__";

function DefaultGroupHeader({
  icon,
  label,
  count,
  collapsed,
  depth = 0,
  onToggle,
}: {
  icon: ReactNode;
  label: string;
  count: number;
  collapsed: boolean;
  depth?: number;
  onToggle: () => void;
}) {
  return (
    <ListRow
      as="button"
      size="session"
      depth={depth}
      guides={depth > 0}
      aria-expanded={!collapsed}
      onClick={onToggle}
      className="cursor-pointer text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover)"
    >
      {collapsed ? (
        <CaretRight size={10} className="shrink-0 text-(--_dk-text-muted)" />
      ) : (
        <CaretDown size={10} className="shrink-0 text-(--_dk-text-muted)" />
      )}
      {icon}
      <span className="min-w-0 flex-1 truncate text-left">{label}</span>
      <span className="pointer-events-none absolute inset-y-0 right-0 flex items-center pr-3 text-[10px] text-(--_dk-text-disabled)">
        {count}
      </span>
    </ListRow>
  );
}

/**
 * 工作区折叠树内的会话/Bot 分支：`workspaceId` 决定读哪个桶，
 * `depth` 对齐统一的 ListRow / TreeIndentGuides 缩进层级。
 */
export function SessionList({
  workspaceId,
  depth = 0,
}: {
  workspaceId?: string;
  depth?: number;
} = {}) {
  const activeWorkspaceId = useWorkspaceStore((s) => s.activeWorkspaceId);
  const effectiveWsId = workspaceId ?? activeWorkspaceId ?? "";

  const bucket = useSessionStore((s) =>
    workspaceId
      ? s.byWorkspace[effectiveWsId]
      : getSessionBucket(s, effectiveWsId || undefined),
  );
  const sessions = bucket?.sessions ?? [];
  const folders = bucket?.folders ?? [];
  const loading = bucket?.loading ?? false;
  const error = bucket?.error ?? null;
  const botsBucket = useBotStore((s) =>
    workspaceId ? s.byWorkspace[effectiveWsId] : getBotBucket(s, effectiveWsId || undefined),
  );
  const bots = botsBucket?.bots ?? [];
  const botsError = botsBucket?.error ?? null;
  const trashSession = useSessionStore((s) => s.trashSession);
  const restoreSession = useSessionStore((s) => s.restoreSession);
  const emptyTrash = useSessionStore((s) => s.emptyTrash);
  const listSessions = useSessionStore((s) => s.listSessions);
  const listSessionsFor = useSessionStore((s) => s.listSessionsFor);
  const renameSession = useSessionStore((s) => s.renameSession);
  const moveSession = useSessionStore((s) => s.moveSession);
  const listBots = useBotStore((s) => s.listBots);
  const openBot = useBotStore((s) => s.openBot);
  const updateBot = useBotStore((s) => s.updateBot);
  const deleteBot = useBotStore((s) => s.deleteBot);
  const moveBot = useBotStore((s) => s.moveBot);
  const moveBotUnder = useBotStore((s) => s.moveBotUnder);
  const unparentBot = useBotStore((s) => s.unparentBot);
  const createFolder = useSessionStore((s) => s.createFolder);
  const renameFolder = useSessionStore((s) => s.renameFolder);
  const deleteFolder = useSessionStore((s) => s.deleteFolder);
  const reorderFolders = useSessionStore((s) => s.reorderFolders);
  const connState = useConnectionStore((s) => s.state);
  const { confirm, dialog } = useConfirmDialog();

  // The server also lists subagent CHILD sessions (the roster needs them to
  // label a child that was never subscribed), so filter the sidebar to roots.
  // That is the only rule here: emptiness / visibility is decided by the
  // server's list projection (`SessionListRow::is_listed`), never re-derived
  // in the sidebar.
  // A bot's default session is an ordinary session on the server, but the
  // sidebar gives the bot one identity row instead of two entries.
  const sessionsById = useMemo(
    () => new Map(sessions.map((session) => [session.id, session])),
    [sessions],
  );
  const orderedBots = useMemo(
    () =>
      [...bots].sort(
        (left, right) =>
          (left.sort_order ?? 0) - (right.sort_order ?? 0) ||
          left.created_at - right.created_at ||
          left.name.localeCompare(right.name),
      ),
    [bots],
  );
  const botSessionIds = useMemo(
    () => new Set(bots.map((bot) => bot.session_id)),
    [bots],
  );
  const roots = useMemo(
    () =>
      sessions.filter(
        (session) =>
          !session.parent_session_id && !botSessionIds.has(session.id),
      ),
    [sessions, botSessionIds],
  );
  const orderedFolders = useMemo(
    () => [...folders].sort((a, b) => a.sort_order - b.sort_order),
    [folders],
  );
  const botFolders = useMemo(
    () => orderedFolders.filter((folder) => folderScope(folder.id) === "bot"),
    [orderedFolders],
  );
  const sessionFolders = useMemo(
    () => orderedFolders.filter((folder) => folderScope(folder.id) === "session"),
    [orderedFolders],
  );
  const botChildrenById = useMemo(
    () => botChildren(orderedBots),
    [orderedBots],
  );
  const {
    botByFolder,
    botUngrouped,
    sessionByFolder,
    sessionUngrouped,
    trashedSessions,
  } = useMemo(() => {
    const botMap = new Map<string, BotInfo[]>();
    const sessionMap = new Map<string, SessionInfo[]>();
    for (const folder of botFolders) {
      botMap.set(folder.id, botRoots(orderedBots, folder.id));
    }
    for (const folder of sessionFolders) sessionMap.set(folder.id, []);
    const looseSessions: SessionInfo[] = [];
    const trashed: SessionInfo[] = [];
    for (const session of roots) {
      if (session.trashed_at) {
        trashed.push(session);
        continue;
      }
      const folder = session.folder_id;
      const bucket =
        folder && folderScope(folder) === "session"
          ? sessionMap.get(folder)
          : undefined;
      if (bucket) bucket.push(session);
      else looseSessions.push(session);
    }
    trashed.sort((a, b) => (b.trashed_at ?? 0) - (a.trashed_at ?? 0));
    return {
      botByFolder: botMap,
      botUngrouped: botRoots(orderedBots, null),
      sessionByFolder: sessionMap,
      sessionUngrouped: looseSessions,
      trashedSessions: trashed,
    };
  }, [roots, orderedBots, botFolders, sessionFolders]);

  const [collapsed, setCollapsed] = useState<Record<string, boolean>>(() =>
    loadCollapsed(workspaceId ? `${COLLAPSED_KEY}:${workspaceId}` : COLLAPSED_KEY),
  );
  // Sessions shown by the agent-area groups; a split can show several.
  // Focused is the one active tab among them, and drives the stronger marker.
  const [centerMarkers, setCenterMarkers] = useState<CenterSessionMarkers>({
    visible: [],
    focused: undefined,
  });
  const visibleSessionIds = centerMarkers.visible;
  const focusedSessionId = centerMarkers.focused;
  // A background workspace keeps its own dock active panel; only the mounted
  // workspace may paint the visibility / focus marker.
  const paintsMarkers = !effectiveWsId || effectiveWsId === activeWorkspaceId;
  const unread = useUnreadStore((s) => s.unread);
  const [renamingSessionId, setRenamingSessionId] = useState<string | null>(null);
  const [renamingBotId, setRenamingBotId] = useState<string | null>(null);
  const [renamingFolderId, setRenamingFolderId] = useState<string | null>(null);
  const [botDialog, setBotDialog] = useState<BotDialogMode | null>(null);
  const [menu, setMenu] = useState<MenuState | null>(null);

  useEffect(() => {
    try {
      localStorage.setItem(
        workspaceId ? `${COLLAPSED_KEY}:${workspaceId}` : COLLAPSED_KEY,
        JSON.stringify(collapsed),
      );
    } catch {
      // localStorage can be unavailable; collapsing is still session-local.
    }
  }, [collapsed, workspaceId]);

  useEffect(
    () => watchCenterSessionMarkers(setCenterMarkers, effectiveWsId || undefined),
    [effectiveWsId],
  );

  // Shared wall-clock tick (1min) so each row's relative "time since update"
  // stays live at minute granularity without spawning a timer per SessionItem.
  // Minute granularity keeps re-render frequency low (once per row per minute).
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 60000);
    return () => clearInterval(t);
  }, []);

  // One roster per workspace: a scoped list asks for its own bucket, an
  // unscoped one keeps the routed-socket call (legacy callers).
  const reload = useCallback(() => {
    if (workspaceId !== undefined) {
      listSessionsFor(workspaceId);
      return;
    }
    listSessions();
  }, [workspaceId, listSessionsFor, listSessions]);

  // Wait for the WS to actually be usable before pulling the list. On startup
  // the socket is still handshaking when this panel mounts, so an immediate
  // `reload()` would race the connect and fail with "No connected WS".
  // Gating on `connected` (and re-firing on every reconnect) makes the
  // connecting → connected transition itself the trigger — no manual Retry
  // needed for the normal path. A genuine failure *after* connect still sets
  // `error` and surfaces the Retry affordance.
  useEffect(() => {
    if (connState === "connected") {
      reload();
      listBots(workspaceId);
    }
  }, [connState, reload, listBots, workspaceId]);

  const connecting = connState === "connecting" || connState === "reconnecting";

  /** Switch or mount target workspace before opening or mutating it. */
  const routePending = () =>
    Boolean(effectiveWsId) && effectiveWsId !== activeWorkspaceId;

  const routeIfBackground = async (): Promise<boolean> => {
    if (!routePending()) return true;
    return routeToWorkspace(effectiveWsId);
  };

  const openScoped = async (sessionId: string) => {
    const switched = routePending();
    const ok = await routeIfBackground();
    if (!ok) return;
    if (switched) await nextFrame();
    const row = sessionsById.get(sessionId);
    const bot = row?.bot === null ? undefined : (row?.bot ?? botForSession(bots, sessionId));
    const initialTitle = sessionDisplayTitle(row, bot) || undefined;
    openSessionPanel(sessionId, undefined, effectiveWsId || undefined, initialTitle);
  };

  const runScoped = (action: () => void) => {
    if (!routePending()) {
      action();
      return;
    }
    void routeToWorkspace(effectiveWsId).then((ok) => {
      if (ok) action();
    });
  };

  const handleSessionClick = (sessionId: string) => {
    void openScoped(sessionId);
  };

  const toggle = (key: string) => {
    setCollapsed((current) => ({ ...current, [key]: !current[key] }));
  };

  // v1 allows duplicate names, but the user should know within one domain.
  const notifyDuplicateFolder = (name: string, exceptId?: string) => {
    const scope = exceptId ? folderScope(exceptId) : undefined;
    if (
      folders.some(
        (folder) =>
          folder.id !== exceptId &&
          folder.name.trim() === name &&
          (!scope || folderScope(folder.id) === scope),
      )
    ) {
      useToastStore
        .getState()
        .showToast(i18n.t("session.duplicateFolderName"), "info");
    }
  };

  const reorderFolder = (
    sourceId: string,
    targetId: string,
    position: "before" | "after",
  ) => {
    if (folderScope(sourceId) !== folderScope(targetId)) return;
    const next = reorderFolderIds(
      orderedFolders.map((folder) => folder.id),
      sourceId,
      targetId,
      position,
    );
    if (next) runScoped(() => reorderFolders(next, effectiveWsId));
  };

  const moveFolder = (id: string, delta: -1 | 1) => {
    const scope = folderScope(id);
    const peers = orderedFolders.filter(
      (folder) => folderScope(folder.id) === scope,
    );
    const index = peers.findIndex((folder) => folder.id === id);
    const neighbor = peers[index + delta];
    if (!neighbor) return;
    reorderFolder(id, neighbor.id, delta < 0 ? "before" : "after");
  };

  const focusGroup = (folderId: string) => {
    setCollapsed((current) => ({ ...current, [folderId]: false }));
    setRenamingSessionId(null);
    setRenamingBotId(null);
    setRenamingFolderId(folderId);
  };

  const moveRow = async (
    scope: FolderScope,
    id: string,
    folderId: string,
  ) => {
    if (routePending()) await routeToWorkspace(effectiveWsId);
    if (scope === "bot") {
      await moveBot(id, folderId, effectiveWsId || undefined);
    } else {
      moveSession(id, folderId, effectiveWsId);
    }
  };

  /** New group from a row's context menu: create it with that row inside. */
  const startGroup = async (scope: FolderScope, id: string) => {
    if (routePending()) await routeToWorkspace(effectiveWsId);
    const folderId = await createFolder(
      i18n.t("session.newGroup"),
      scope,
      effectiveWsId,
    );
    if (!folderId) return;
    await moveRow(scope, id, folderId);
    focusGroup(folderId);
  };

  /** Row-on-row drop: join the target's group, or seed a new one with both. */
  const groupRows = async (sourceId: string, targetId: string) => {
    if (sourceId === targetId || !sessionsById.has(sourceId)) return;
    // Bot rows are a tree, not folder-groupable peers: a drop on a bot row sets
    // its parent (see BotItem). Only session rows still group by drop.
    const byId = new Map(sessions.map((row) => [row.id, row]));
    const targetFolder = byId.get(targetId)?.folder_id ?? null;
    const sourceFolder = byId.get(sourceId)?.folder_id ?? null;
    const usable = (folder: string | null) =>
      folder && folderScope(folder) === "session" ? folder : null;
    const targetGroup = usable(targetFolder);
    const sourceGroup = usable(sourceFolder);
    if (targetGroup) {
      if (sourceGroup !== targetGroup) {
        await moveRow("session", sourceId, targetGroup);
      }
      return;
    }
    if (sourceGroup) {
      await moveRow("session", targetId, sourceGroup);
      return;
    }
    const folderId = await createFolder(
      i18n.t("session.newGroup"),
      "session",
      effectiveWsId,
    );
    if (!folderId) return;
    await moveRow("session", sourceId, folderId);
    await moveRow("session", targetId, folderId);
    focusGroup(folderId);
  };

  const botSession = (bot: BotInfo) =>
    sessionsById.get(bot.session_id);
  const botBusy = (bot: BotInfo) => {
    const session = botSession(bot);
    return Boolean(
      session?.running ||
        session?.status === "running_with_subagent" ||
        session?.status === "stopping",
    );
  };
  const openBotById = async (id: string) => {
    // `bot/open` runs on the routed socket: switch before asking.
    if (routePending()) await routeToWorkspace(effectiveWsId);
    const sessionId = await openBot(id);
    if (sessionId) await openScoped(sessionId);
  };
  const startBotRename = (id: string) => {
    setRenamingSessionId(null);
    setRenamingFolderId(null);
    setRenamingBotId(id);
  };
  const commitBotRename = async (bot: BotInfo, name: string) => {
    setRenamingBotId(null);
    const trimmed = name.trim();
    if (!trimmed || trimmed === bot.name) return;
    if (routePending()) await routeToWorkspace(effectiveWsId);
    await updateBot(bot.id, { name: trimmed }, effectiveWsId || undefined);
  };
  const requestDeleteBot = (bot: BotInfo) => {
    if (botBusy(bot)) {
      useToastStore
        .getState()
        .showToast(i18n.t("bot.cannotDeleteBusy"), "info");
      return;
    }
    void confirm({
      title: i18n.t("bot.deleteTitle"),
      body: i18n.t("bot.deleteConfirm", { name: bot.name }),
      danger: true,
      confirmLabel: i18n.t("common.delete"),
      cancelLabel: i18n.t("common.cancel"),
    }).then((ok) => {
      if (ok) runScoped(() => void deleteBot(bot.id));
    });
  };

  const renderSession = (session: SessionInfo, grouped = false) => (
    <SessionItem
      key={session.id}
      session={session}
      now={now}
      depth={depth + (grouped ? 1 : 0)}
      visible={paintsMarkers && visibleSessionIds.includes(session.id)}
      focused={paintsMarkers && focusedSessionId === session.id}
      unread={unread[session.id] === true}
      onOpen={handleSessionClick}
      onDelete={(id) => runScoped(() => trashSession(id, effectiveWsId))}
      onDropSession={(sourceId) => void groupRows(sourceId, session.id)}
      onContextMenu={(event: MouseEvent) => {
        event.preventDefault();
        event.stopPropagation();
        setMenu({
          kind: "session",
          id: session.id,
          x: event.clientX,
          y: event.clientY,
        });
      }}
      renaming={renamingSessionId === session.id}
      onStartRename={() => {
        setRenamingFolderId(null);
        setRenamingBotId(null);
        setRenamingSessionId(session.id);
      }}
      onRename={(title) => {
        setRenamingSessionId(null);
        runScoped(() => renameSession(session.id, title, effectiveWsId));
      }}
      onRenameCancel={() => setRenamingSessionId(null)}
    />
  );

  const renderBot = (
    bot: BotInfo,
    botDepth = 0,
    grouped = false,
    seen: Set<string> = new Set(),
  ) => {
    if (seen.has(bot.id)) return null;
    seen.add(bot.id);
    const children = botChildrenById.get(bot.id) ?? [];
    return (
      <Fragment key={bot.id}>
        <BotItem
          bot={bot}
          session={botSession(bot)}
          now={now}
          depth={depth + (grouped ? 1 : 0) + botDepth}
          visible={paintsMarkers && visibleSessionIds.includes(bot.session_id)}
          focused={paintsMarkers && focusedSessionId === bot.session_id}
          unread={unread[bot.session_id] === true}
          onOpen={(id) => void openBotById(id)}
          onDelete={requestDeleteBot}
          onDropBot={(sourceId) => { if (bots.some((b) => b.id === sourceId)) runScoped(() => { void moveBotUnder(sourceId, bot.id, effectiveWsId || undefined); }); }}
          onContextMenu={(event: MouseEvent) => {
            event.preventDefault();
            event.stopPropagation();
            setMenu({
              kind: "bot",
              id: bot.id,
              x: event.clientX,
              y: event.clientY,
            });
          }}
          renaming={renamingBotId === bot.id}
          onStartRename={() => startBotRename(bot.id)}
          onRename={(name) => void commitBotRename(bot, name)}
          onRenameCancel={() => setRenamingBotId(null)}
        />
        {children.map((child) => renderBot(child, botDepth + 1, grouped, seen))}
      </Fragment>
    );
  };

  const renderBotEntries = (entries: BotInfo[], grouped = false) =>
    entries.map((bot) => renderBot(bot, 0, grouped));

  const renderSessionEntries = (entries: SessionInfo[], grouped = false) =>
    entries.map((session) => renderSession(session, grouped));

  const menuItems = useMemo<ContextMenuItem[]>(() => {
    if (!menu) return [];
    if (menu.kind === "folder") {
      const folder = folders.find((item) => item.id === menu.id);
      if (!folder) return [];
      return [
        {
          id: "rename-folder",
          label: i18n.t("session.renameFolder"),
          restoreFocus: false,
          onClick: () => {
            setCollapsed((current) => ({ ...current, [folder.id]: false }));
            setRenamingSessionId(null);
            setRenamingFolderId(folder.id);
          },
        },
        { id: "folder-separator", separator: true },
        {
          id: "delete-folder",
          label: i18n.t("session.deleteFolder"),
          danger: true,
          restoreFocus: false,
          onClick: () => {
            void confirm({
              title: i18n.t("session.deleteFolder"),
              body: i18n.t("session.deleteFolderConfirm", { name: folder.name }),
              danger: true,
              confirmLabel: i18n.t("common.delete"),
              cancelLabel: i18n.t("common.cancel"),
            }).then((ok) => {
              if (ok) runScoped(() => deleteFolder(folder.id, effectiveWsId));
            });
          },
        },
      ];
    }
    if (menu.kind === "bot") {
      const bot = bots.find((item) => item.id === menu.id);
      if (!bot) return [];
      const items: ContextMenuItem[] = [
        {
          id: "edit-bot",
          label: i18n.t("bot.edit"),
          restoreFocus: false,
          onClick: () => setBotDialog({ kind: "edit", bot }),
        },
        {
          id: "rename-bot",
          label: i18n.t("bot.rename"),
          restoreFocus: false,
          onClick: () => startBotRename(bot.id),
        },
        {
          id: "group-bot",
          label: i18n.t("session.newGroup"),
          restoreFocus: false,
          onClick: () => void startGroup("bot", bot.id),
        },
      ];
      if (botParentId(bot)) {
        items.push({
          id: "unparent-bot",
          label: i18n.t("bot.moveToTopLevel"),
          onClick: () => runScoped(() => void unparentBot(bot.id, effectiveWsId || undefined)),
        });
      }
      const botFoldersForMenu = orderedFolders.filter(
        (folder) => folderScope(folder.id) === "bot",
      );
      if (botFoldersForMenu.length > 0) {
        items.push({ id: "bot-separator", separator: true });
        for (const folder of botFoldersForMenu) {
          items.push({
            id: `move-bot-${folder.id}`,
            label: i18n.t("session.moveToFolderName", { name: folder.name }),
            disabled: botFolderId(bot) === folder.id,
            onClick: () => runScoped(() => void moveBot(bot.id, folder.id, effectiveWsId || undefined)),
          });
        }
        if (botFolderId(bot)) {
          items.push({
            id: "move-bot-ungrouped",
            label: i18n.t("session.removeFromFolder"),
            onClick: () => runScoped(() => void moveBot(bot.id, null, effectiveWsId || undefined)),
          });
        }
      }
      items.push({ id: "bot-danger-separator", separator: true });
      items.push({
        id: "delete-bot",
        label: i18n.t("bot.delete"),
        danger: true,
        disabled: botBusy(bot),
        onClick: () => requestDeleteBot(bot),
      });
      return items;
    }
    const session = sessions.find((item) => item.id === menu.id);
    const items: ContextMenuItem[] = [
      {
        id: "rename-session",
        label: i18n.t("session.renameSession"),
        restoreFocus: false,
        onClick: () => {
          setRenamingFolderId(null);
          setRenamingSessionId(menu.id);
        },
      },
      {
        id: "group-session",
        label: i18n.t("session.newGroup"),
        restoreFocus: false,
        onClick: () => void startGroup("session", menu.id),
      },
    ];
    const sessionFoldersForMenu = orderedFolders.filter(
      (folder) => folderScope(folder.id) === "session",
    );
    if (sessionFoldersForMenu.length > 0) {
      items.push({ id: "session-separator", separator: true });
      for (const folder of sessionFoldersForMenu) {
        items.push({
          id: `move-${folder.id}`,
          label: i18n.t("session.moveToFolderName", { name: folder.name }),
          disabled: session?.folder_id === folder.id,
          onClick: () => moveSession(menu.id, folder.id, effectiveWsId),
        });
      }
      if (session?.folder_id) {
        items.push({
          id: "move-ungrouped",
          label: i18n.t("session.removeFromFolder"),
          onClick: () => moveSession(menu.id, null, effectiveWsId),
        });
      }
    }
    return items;
  }, [
    menu,
    folders,
    orderedFolders,
    sessions,
    bots,
    deleteFolder,
    moveSession,
    renameSession,
    moveBot,
    unparentBot,
    requestDeleteBot,
    startGroup,
  ]);

  const renderFolder = (folder: SessionFolder, scope: FolderScope) => {
    const entries =
      scope === "bot"
        ? (botByFolder.get(folder.id) ?? [])
        : (sessionByFolder.get(folder.id) ?? []);
    const count =
      scope === "bot"
        ? (entries as BotInfo[]).reduce(
            (total, bot) => total + botSubtree(bot, botChildrenById).length,
            0,
          )
        : entries.length;
    const isCollapsed = Boolean(collapsed[folder.id]);
    return (
      <div key={folder.id}>
        <SessionFolderHeader
          folder={folder}
          depth={depth}
          count={count}
          collapsed={isCollapsed}
          renaming={renamingFolderId === folder.id}
          onToggle={() => toggle(folder.id)}
          onContextMenu={(event) => {
            event.preventDefault();
            event.stopPropagation();
            setMenu({
              kind: "folder",
              id: folder.id,
              x: event.clientX,
              y: event.clientY,
            });
          }}
          onRename={(name) => {
            setRenamingFolderId(null);
            notifyDuplicateFolder(name, folder.id);
            runScoped(() => renameFolder(folder.id, name, effectiveWsId));
          }}
          onRenameCancel={() => setRenamingFolderId(null)}
          onDropSession={(sessionId) => {
            if (sessions.some((session) => session.id === sessionId)) {
              runScoped(() => moveSession(sessionId, folder.id, effectiveWsId));
            }
          }}
          onDropBot={(botId) => { if (bots.some((b) => b.id === botId)) runScoped(() => { void moveBot(botId, folder.id, effectiveWsId || undefined); }); }}
          onReorderFolder={reorderFolder}
          onMoveFolder={moveFolder}
        />
        {!isCollapsed &&
          (entries.length > 0 ? (
            scope === "bot" ? (
              renderBotEntries(entries as BotInfo[], true)
            ) : (
              renderSessionEntries(entries as SessionInfo[], true)
            )
          ) : (
            <ListRow
              size="session"
              depth={depth + 1}
              guides
              className="text-(--_dk-text-disabled)"
            >
              <span className="min-w-0 truncate">
                {i18n.t("session.emptyFolder")}
              </span>
            </ListRow>
          ))}
      </div>
    );
  };

  const renderBody = () => {
    if (roots.length === 0 && orderedFolders.length === 0 && bots.length === 0) {
      // While the socket is establishing or recovering, show a connecting
      // state rather than a misleading error/retry.
      if (connecting && !error) {
        return (
          <p className="p-4 text-center text-xs text-(--_dk-text-disabled)">
            {i18n.t("common.connecting")}
          </p>
        );
      }
      if (error) {
        return (
          <div className="flex flex-col items-center gap-2 p-4 text-center">
            <p className="text-xs text-(--_dk-red-500)">{error}</p>
            <button
              type="button"
              onClick={() => reload()}
              className="btn-ghost"
            >
              {i18n.t("common.retry")}
            </button>
          </div>
        );
      }
      return (
        <p className="p-4 text-center text-xs text-(--_dk-text-disabled)">
          {loading
            ? i18n.t("session.loadingSessions")
            : i18n.t("session.noSavedSessions")}
        </p>
      );
    }
    const botsCollapsed = Boolean(collapsed[DEFAULT_BOT_GROUP_KEY]);
    const sessionsCollapsed = Boolean(collapsed[DEFAULT_SESSION_GROUP_KEY]);
    const trashExpanded = collapsed["__trash__"] === false;
    const ungroupedBotCount = botUngrouped.reduce(
      (total, bot) => total + botSubtree(bot, botChildrenById).length,
      0,
    );
    return (
      <div>
        {botFolders.map((folder) => renderFolder(folder, "bot"))}
        {botUngrouped.length > 0 && (
          <div>
            <DefaultGroupHeader
              icon={
                <Robot
                  size={13}
                  className="shrink-0 text-(--_dk-text-muted)"
                  aria-hidden
                />
              }
              label={i18n.t("bot.title")}
              count={ungroupedBotCount}
              collapsed={botsCollapsed}
              depth={depth}
              onToggle={() => toggle(DEFAULT_BOT_GROUP_KEY)}
            />
            {!botsCollapsed && renderBotEntries(botUngrouped, true)}
          </div>
        )}
        {sessionFolders.map((folder) => renderFolder(folder, "session"))}
        {sessionUngrouped.length > 0 && (
          <div>
            <DefaultGroupHeader
              icon={
                <FolderSimple
                  size={13}
                  className="shrink-0 text-(--_dk-text-muted)"
                  aria-hidden
                />
              }
              label={i18n.t("session.sectionTitle")}
              count={sessionUngrouped.length}
              collapsed={sessionsCollapsed}
              depth={depth}
              onToggle={() => toggle(DEFAULT_SESSION_GROUP_KEY)}
            />
            {!sessionsCollapsed && renderSessionEntries(sessionUngrouped, true)}
          </div>
        )}
        {trashedSessions.length > 0 && (
          <div data-session-trash-group="true">
            <div className="group relative h-9">
              <ListRow
                as="button"
                size="session"
                depth={depth}
                guides={depth > 0}
                aria-expanded={trashExpanded}
                onClick={() =>
                  setCollapsed((current) => ({
                    ...current,
                    __trash__: trashExpanded,
                  }))
                }
                className="w-full cursor-pointer text-(--_dk-text-muted) hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-secondary) focus-visible:shadow-[0_0_0_2px_var(--_dk-ix-ring)]"
              >
                {trashExpanded ? (
                  <CaretDown size={10} weight="bold" className="shrink-0" aria-hidden />
                ) : (
                  <CaretRight size={10} weight="bold" className="shrink-0" aria-hidden />
                )}
                <Trash size={13} className="shrink-0 text-(--_dk-text-muted)" aria-hidden />
                <span className="min-w-0 flex-1 truncate text-left">
                  {i18n.t("session.trash")}
                </span>
                <span className="pointer-events-none absolute inset-y-0 right-0 flex items-center pr-3 text-[10px] text-(--_dk-text-disabled) transition-opacity group-hover:opacity-0">
                  {trashedSessions.length}
                </span>
              </ListRow>
              <button
                type="button"
                aria-label={i18n.t("session.emptyTrash")}
                title={i18n.t("session.emptyTrash")}
                onClick={(event) => {
                  event.stopPropagation();
                  void (async () => {
                    const ok = await confirm({
                      title: i18n.t("session.emptyTrashTitle"),
                      body: i18n.t("session.emptyTrashConfirm", {
                        count: trashedSessions.length,
                      }),
                      danger: true,
                      confirmLabel: i18n.t("session.emptyTrash"),
                      cancelLabel: i18n.t("common.cancel"),
                    });
                    if (ok) runScoped(() => emptyTrash(effectiveWsId));
                  })();
                }}
                className="btn-danger btn-icon pointer-events-none absolute right-0 top-0 h-9 w-9 p-0 opacity-0 transition-opacity group-hover:pointer-events-auto group-hover:opacity-100"
              >
                <Trash size={14} aria-hidden />
              </button>
            </div>
            {trashExpanded &&
              trashedSessions.map((session) => {
                const label = sessionDisplayTitle(session, null);
                const visible = paintsMarkers && visibleSessionIds.includes(session.id);
                const focused = paintsMarkers && focusedSessionId === session.id;
                return (
                  <div
                    key={session.id}
                    className="group relative h-9"
                    data-session-trashed-row={session.id}
                    data-session-visible={visible || focused ? "true" : undefined}
                    data-session-focused={focused ? "true" : undefined}
                  >
                    <ListRow
                      size="session"
                      depth={depth + 1}
                      guides
                      onContextMenu={(event) => {
                        event.preventDefault();
                        event.stopPropagation();
                      }}
                      onClick={() => handleSessionClick(session.id)}
                      className={`cursor-pointer text-(--_dk-text-muted) hover:text-(--_dk-text-secondary) focus-visible:shadow-[0_0_0_2px_var(--_dk-ix-ring)] ${
                        focused
                          ? "bg-(--_dk-ix-bg-hover) after:pointer-events-none after:absolute after:inset-y-0 after:right-px after:w-px after:bg-(--_dk-accent-ring) after:content-['']"
                          : visible
                            ? "bg-(--_dk-ix-bg-selected) hover:bg-(--_dk-ix-bg-hover) active:bg-(--_dk-ix-bg-pressed)"
                            : "hover:bg-(--_dk-ix-bg-hover) active:bg-(--_dk-ix-bg-pressed)"
                      }`}
                    >
                      <span
                        className="min-w-0 flex-1 truncate text-[11px]"
                        title={label || undefined}
                      >
                        {label || (
                          <span className="text-(--_dk-text-disabled)">
                            {i18n.t("session.noPreview")}
                          </span>
                        )}
                      </span>
                    </ListRow>
                    <button
                      type="button"
                      aria-label={i18n.t("session.restoreSession")}
                      title={i18n.t("session.restoreSession")}
                      onClick={(event) => {
                        event.stopPropagation();
                        runScoped(() => restoreSession(session.id, effectiveWsId));
                      }}
                      className="btn-ghost btn-icon pointer-events-none absolute right-0 top-0 h-9 w-9 p-0 text-(--_dk-text-muted) opacity-0 transition-opacity hover:text-(--_dk-text-primary) group-hover:pointer-events-auto group-hover:opacity-100"
                    >
                      <ArrowCounterClockwise size={14} aria-hidden />
                    </button>
                  </div>
                );
              })}
          </div>
        )}
      </div>
    );
  };

  const listStatus = (
    <>
      {error && connState === "connected" && (
        <button
          type="button"
          onClick={() => reload()}
          className={`btn-ghost text-(--_dk-ix-danger-fg)`}
          title={error}
        >
          {i18n.t("common.retry")}
        </button>
      )}
      {(loading || connecting) && (
        <span
          className="h-3 w-3 shrink-0 animate-spin rounded-full border border-(--_dk-text-muted) border-t-transparent"
          title={
            connecting
              ? i18n.t("common.connecting")
              : i18n.t("session.loadingSessions")
          }
        />
      )}
    </>
  );

  return (
    <div>
      {((error && connState === "connected") || loading || connecting) && (
        <div className="flex items-center justify-end gap-2 px-3 pt-1">
          {listStatus}
        </div>
      )}
      {botsError && bots.length === 0 && (
        <button
          type="button"
          onClick={() => listBots(workspaceId)}
          title={botsError}
          className="block w-full px-3 py-2 text-left text-[10px] text-(--_dk-ix-danger-fg)"
        >
          {i18n.t("bot.loadFailed")} · {i18n.t("bot.retry")}
        </button>
      )}
      {renderBody()}
      {menu && menuItems.length > 0 && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          items={menuItems}
          onClose={() => setMenu(null)}
        />
      )}
      {dialog}
      {botDialog && (
        <BotDialog
          mode={botDialog}
          workspaceId={effectiveWsId || undefined}
          onClose={() => setBotDialog(null)}
          onCreated={(bot) => void openBotById(bot.id)}
        />
      )}
    </div>
  );
}