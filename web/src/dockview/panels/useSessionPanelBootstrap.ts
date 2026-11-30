import { useEffect, useState } from "react";
import type { DockviewPanelApi } from "dockview-react";

import type { SessionInfo } from "../../api/types";
import { releaseSessionTab } from "../../components/sessionTeardown";
import {
  sessionDisplayTitle,
  useSessionBotIdentity,
} from "../../lib/botIdentity";
import { useDockWorkspaceId, useWorkspaceVisible } from "../../lib/panelVisibility";
import { useConnectionStore } from "../../stores/connectionStore";
import { findSessionById, useSessionStore } from "../../stores/sessionStore";
import { useToastStore } from "../../stores/toastStore";
import { useUnreadStore } from "../../stores/unreadStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";

/**
 * Shared session dock panel lifecycle: tracks active state, subscribes on the
 * owning workspace lane, closes only when that workspace confirms the session
 * is gone, and releases the subscription on real unmount.
 */
export function useSessionPanelBootstrap(
  api: DockviewPanelApi,
  sessionId: string,
): { isActive: boolean; session: SessionInfo | undefined; title: string } {
  const panelWsId = useDockWorkspaceId();
  const workspaceVisible = useWorkspaceVisible();
  const connState = useConnectionStore((s) => s.state);
  const wsMounted = useWorkspaceStore((s) => {
    if (!panelWsId) return true;
    const row = s.workspaces.find((w) => w.workspace_id === panelWsId);
    return row ? row.mounted : true;
  });
  const [isActive, setIsActive] = useState(api.isActive);

  useEffect(() => {
    const d = api.onDidActiveChange((e) => setIsActive(e.isActive));
    return () => d.dispose();
  }, [api]);

  useEffect(() => {
    if (!isActive || !workspaceVisible || !sessionId) return;
    useUnreadStore.getState().consume(sessionId);
  }, [isActive, workspaceVisible, sessionId]);

  useEffect(() => {
    if (!sessionId || connState !== "connected" || !wsMounted) return;
    let disposed = false;
    useConnectionStore
      .getState()
      .ensureSubscribe(sessionId, panelWsId || undefined)
      .catch((error: unknown) => {
        if (disposed) return;
        const message =
          error instanceof Error ? error.message : "Failed to open session";
        if (/session.*not found/i.test(message)) {
          useToastStore
            .getState()
            .showToast("This session no longer exists", "error");
          api.close();
        }
      });
    return () => {
      disposed = true;
    };
  }, [api, sessionId, connState, panelWsId, wsMounted]);

  useEffect(() => {
    if (!sessionId) return;
    return () => {
      releaseSessionTab(sessionId, panelWsId || undefined);
    };
  }, [sessionId, panelWsId]);

  const session = useSessionStore((s) =>
    findSessionById(s, sessionId, panelWsId || undefined),
  );
  const bot = useSessionBotIdentity(sessionId);
  return { isActive, session, title: sessionDisplayTitle(session, bot) };
}
