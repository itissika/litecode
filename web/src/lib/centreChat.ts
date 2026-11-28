import { activeDockviewWorkspace, bindDockview } from "../dockview/workbench/host";
import { mainCenterHasPanel } from "../dockview/workbench/queries";
import { useSessionStore } from "../stores/sessionStore";
import {
  noteRestoredCentre,
  resetCentreSettleForTests,
  settleCentre,
} from "./centreSettle";

/**
 * When the restored centre grid contains no panels at all, open a chat.
 *
 * Any persisted centre panel — an editor, an agent, a subagent — is the
 * user's layout. Edge rails (Explorer, Sessions, Terminal) are not the
 * centre and do not count. Ordinary layout, independent of whether a
 * provider key exists. Two signals have to arrive first: the dockview
 * layout must have finished restoring (a panel added before `fromJSON`
 * settles is wiped), and `server/hello` must have reached us (`session/new`
 * needs the socket). Once per page load. Empty sessions are collected by
 * session GC.
 */

let ready = false;
let transportReady = false;
/** Already decided for this page load, whether or not a panel was created. */
let considered = false;
let stopWatchingNew: (() => void) | null = null;

function ensureCentreChat(): void {
  if (!transportReady || !ready || considered) return;
  considered = true;
  if (mainCenterHasPanel()) {
    noteRestoredCentre();
    return;
  }
  const sessions = useSessionStore;
  sessions.getState().newSession();
  if (sessions.getState().pendingSessionOp !== "new_session") {
    // Another session op held the lock (or newSession is stubbed): nothing
    // of ours is in flight.
    settleCentre();
    return;
  }
  stopWatchingNew = sessions.subscribe((state) => {
    if (state.pendingSessionOp !== "new_session") {
      stopWatchingNew?.();
      stopWatchingNew = null;
      settleCentre();
    }
  });
}

/** The active workspace's dockview layout finished restoring (or was built
 *  from scratch). A background workspace's settle never decides the centre. */
export function noteLayoutSettled(workspaceId?: string): void {
  const active = activeDockviewWorkspace();
  if (workspaceId && active !== null && active !== workspaceId) return;
  ready = true;
  ensureCentreChat();
}

/**
 * `server/hello` arrived, so the socket can take `session/new`.
 * Called before the settings summary fetch: a failed summary must not
 * leave the centre empty.
 */
export function noteTransportReady(): void {
  transportReady = true;
  ensureCentreChat();
}

/** Test hook: forget the signals this page load already saw. */
export function resetCentreChatForTests(): void {
  ready = false;
  transportReady = false;
  considered = false;
  stopWatchingNew?.();
  stopWatchingNew = null;
  resetCentreSettleForTests();
  bindDockview(null);
}
