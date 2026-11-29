import type { IDockviewPanelProps } from "dockview-react";

import { findSessionById, useSessionStore } from "../../stores/sessionStore";
import { useTurnStore } from "../../stores/turnStore";
import { useDockWorkspaceId } from "../../lib/panelVisibility";
import { fallbackSessionTitle } from "../../lib/sessionPanelNav";
import {
  sessionDisplayTitle,
  useSessionBotIdentity,
} from "../../lib/botIdentity";
import {
  SessionStatusDot,
  deriveSessionStatus,
} from "../../components/SessionStatusDot";
import { BaseTab, TabTitle } from "./BaseTab";

export function AgentTab(
  props: IDockviewPanelProps<{ sessionId?: string; sessionKind?: string }>,
) {
  const dockWsId = useDockWorkspaceId();
  const wsScope = dockWsId || undefined;
  const sessionId = props.params.sessionId ?? "";
  const session = useSessionStore((s) =>
    findSessionById(s, sessionId, wsScope),
  );
  const pendingCount = useTurnStore(
    (s) => s.byId.get(sessionId)?.permissionQueue.length ?? 0,
  );
  const status = deriveSessionStatus(session, {
    pendingPermissionCount: pendingCount,
  });
  // One identity projection for bot and normal sessions. A bot tab names the
  // bot, never its latest message; a normal session keeps title/preview.
  const bot = useSessionBotIdentity(sessionId);
  const title = sessionDisplayTitle(session, bot);
  // Same rule as AgentPanel's writability: a known non-child session, or a
  // trusted root entry (a freshly created session the list has not seen yet).
  // A blank root reads "NEW"; a child or unclassified id keeps its short id.
  const rootPanel =
    !session?.parent_session_id &&
    (session !== undefined || props.params.sessionKind === "root");

  return (
    <BaseTab onClose={() => props.api.close()}>
      <SessionStatusDot status={status}>
        <TabTitle>
          {title || fallbackSessionTitle(sessionId, rootPanel)}
        </TabTitle>
      </SessionStatusDot>
    </BaseTab>
  );
}
