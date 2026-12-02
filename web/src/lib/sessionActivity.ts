import { useSessionStore } from "../stores/sessionStore";
import { isTurnBusy } from "../stores/turnActivity";
import { useTurnStore } from "../stores/turnStore";
import { useWorkspaceStore } from "../stores/workspaceStore";

/**
 * Keep the desktop host in step with all mounted workspaces: while any session
 * is running or cancelling, closing the window asks before it kills the turn.
 * Only the main window runs this app (popouts load a separate document), and
 * browser mode has no bridge — there the tab belongs to the browser.
 */
export function startSessionActivityBridge(): () => void {
  const push = (active: boolean) => {
    void window.litecode?.setSessionsActive?.(active)?.catch(() => undefined);
  };
  let last = isTurnBusy();
  push(last);
  const sync = () => {
    const active = isTurnBusy();
    if (active === last) return;
    last = active;
    push(active);
  };
  const unsubSession = useSessionStore.subscribe(sync);
  const unsubTurn = useTurnStore.subscribe(sync);
  const unsubWs = useWorkspaceStore.subscribe(sync);
  return () => {
    unsubSession();
    unsubTurn();
    unsubWs();
  };
}
