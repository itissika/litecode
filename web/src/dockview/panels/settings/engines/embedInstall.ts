import {
  getEnginesDetail,
  refreshRetrieval,
  type EnginesDetail,
} from "../../../../api/workspace";
import { useWorkspaceStore } from "../../../../stores/workspaceStore";

/**
 * App-wide follow-up to an embed model install (slim installer).
 *
 * The download runs in the Electron host and can be started from the Engines
 * card, the Start button, or Open Remote, and the Engines view may be closed
 * by the time it finishes. Whoever started it, once the model is on disk a
 * retrieval engine that failed for lack of it is restarted, and every open
 * Engines view is told to refetch so no stale "model missing" state lingers.
 *
 * The model is one install-wide asset, so the restart fans out over every
 * mounted workspace by explicit id — never the ambient active workspace, which
 * the user may have switched during the settle window.
 */

export const ENGINES_CHANGED_EVENT = "litecode:engines-changed";

const COMPONENT = "embed-model";
const SETTLE_POLL_MS = 1000;
const SETTLE_MAX_POLLS = 10;

let inflight: Promise<void> | null = null;

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** Let a warmup that began before the model landed settle, then ask for a retry. */
async function reconcileOne(
  workspaceId: string | undefined,
  pollMs: number,
): Promise<void> {
  const load = (): Promise<EnginesDetail> => getEnginesDetail(workspaceId);
  let detail = await load();
  for (
    let i = 0;
    i < SETTLE_MAX_POLLS && detail.retrieval.usable === "warming";
    i++
  ) {
    await sleep(pollMs);
    detail = await load();
  }
  // "unavailable" = desired but Failed; request_refresh reconciles it.
  if (detail.retrieval.usable === "unavailable") {
    await refreshRetrieval(workspaceId);
  }
}

/** Mounted workspace ids, or `[]` when the roster is empty (isolated tests). */
function mountedWorkspaceIds(): string[] {
  const rows = useWorkspaceStore.getState().workspaces ?? [];
  return rows.filter((row) => row.mounted).map((row) => row.workspace_id);
}

/**
 * Restart retrieval where it is wanted but unavailable, then notify Engines
 * views. One pass per mounted workspace; deduped while in flight.
 */
export function restartRetrievalAfterEmbedInstall(
  opts: { pollMs?: number; workspaceIds?: string[] } = {},
): Promise<void> {
  if (inflight) return inflight;
  const pollMs = opts.pollMs ?? SETTLE_POLL_MS;
  inflight = (async () => {
    try {
      const ids = opts.workspaceIds ?? mountedWorkspaceIds();
      // Only an empty roster falls back to the routed call: a workspace-less
      // install still has one engine to reconcile.
      const targets: (string | undefined)[] = ids.length > 0 ? ids : [undefined];
      await Promise.all(
        targets.map((id) =>
          reconcileOne(id, pollMs).catch((error) => {
            console.warn("retrieval restart after embed install failed", error);
          }),
        ),
      );
    } finally {
      if (typeof window !== "undefined") {
        window.dispatchEvent(new Event(ENGINES_CHANGED_EVENT));
      }
    }
  })().finally(() => {
    inflight = null;
  });
  return inflight;
}

/** Listen for host "embed model installed" events for the life of the app. */
export function installEmbedInstallWatcher(): () => void {
  if (typeof window === "undefined") return () => undefined;
  const bridge = window.litecode;
  if (!bridge?.onComponentProgress || bridge.getSessionMode?.() === "remote") return () => undefined;
  const stop = bridge.onComponentProgress((event) => {
    if (event.id === COMPONENT && event.phase === "done") void restartRetrievalAfterEmbedInstall();
  });
  return () => stop?.();
}
