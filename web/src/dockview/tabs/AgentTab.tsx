import type { IDockviewPanelProps } from "dockview-react";

import { findSessionById, useSessionStore } from "../../stores/sessionStore";
import { useTurnStore } from "../../stores/turnStore";
import { useDockWorkspaceId } from "../../lib/panelVisibility";
import {
  SessionStatusDot,
  deriveSessionStatus,
} from "../../components/SessionStatusDot";
import { BaseTab, TabTitle } from "./BaseTab";
import { usePanelTitle } from "./usePanelTitle";

export function AgentTab(
  props: IDockviewPanelProps<{ sessionId?: string }>,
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
  const title = usePanelTitle(props.api, props.api.id);

  return (
    <BaseTab onClose={() => props.api.close()}>
      <SessionStatusDot status={status}>
        <TabTitle>{title}</TabTitle>
      </SessionStatusDot>
    </BaseTab>
  );
}
