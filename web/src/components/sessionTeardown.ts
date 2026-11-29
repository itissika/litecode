import { hasPanel } from "../dockview/workbench/queries";
import { useConnectionStore } from "../stores/connectionStore";
import { useMessageStore } from "../stores/messageStore";
import { useNotificationStore } from "../stores/notificationStore";
import { useTurnStore } from "../stores/turnStore";
import { clearFoldCardOpen } from "./foldCardState";
import { isSubagentRosterHeld } from "./subagentRosterHolds";

interface TeardownScope {
  /**
   * Also drop the local projection (message + turn slices). `false` keeps them
   * so the next expand can catch up INCREMENTALLY instead of cold-starting.
   */
  dropProjection: boolean;
}

/** The session's own dock tab (`agent-<id>`) is open and owns its stream. */
function ownedByDockTab(sessionId: string, workspaceId?: string): boolean {
  return hasPanel(`agent-${sessionId}`, workspaceId);
}

export function teardownSession(
  sessionId: string,
  scope: TeardownScope,
  workspaceId?: string,
): void {
  useConnectionStore.getState().unsubscribeSession(sessionId, workspaceId);
  useNotificationStore.getState().reset(sessionId);
  clearFoldCardOpen(sessionId);
  if (scope.dropProjection) {
    useMessageStore.getState().reset(sessionId);
    useTurnStore.getState().resetTurn(sessionId);
  }
}

export function releaseSessionTab(sessionId: string, workspaceId?: string): void {
  if (isSubagentRosterHeld(sessionId)) return;
  teardownSession(sessionId, { dropProjection: true }, workspaceId);
}

export function releaseSubagentCard(
  sessionId: string,
  workspaceId?: string,
): void {
  if (ownedByDockTab(sessionId, workspaceId)) return;
  teardownSession(sessionId, { dropProjection: false }, workspaceId);
}
