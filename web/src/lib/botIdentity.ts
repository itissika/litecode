import type { BotInfo, SessionBotIdentity } from "../api/types";
import { getBotBucket, useBotStore } from "../stores/botStore";
import { findSessionById, useSessionStore } from "../stores/sessionStore";
import { useDockWorkspaceId } from "./panelVisibility";
import { botForSession } from "./botDirectory";

export {
  botFolderId,
  botForSession,
  botParentId,
  botPosition,
  sessionDisplayTitle,
} from "./botDirectory";

export function useBotForSession(
  sessionId: string | undefined,
  workspaceId?: string,
): BotInfo | undefined {
  const dockWsId = useDockWorkspaceId();
  const wsScope = workspaceId || dockWsId || undefined;
  return useBotStore((state) =>
    botForSession(getBotBucket(state, wsScope).bots, sessionId),
  );
}

export function useSessionBotIdentity(
  sessionId: string | undefined,
  workspaceId?: string,
): SessionBotIdentity | BotInfo | undefined {
  const dockWsId = useDockWorkspaceId();
  const wsScope = workspaceId || dockWsId || undefined;
  const fromSession = useSessionStore((state) =>
    sessionId ? findSessionById(state, sessionId, wsScope)?.bot : undefined,
  );
  const fromDirectory = useBotForSession(sessionId, wsScope);
  if (fromSession === null) return undefined;
  return fromSession ?? fromDirectory;
}
