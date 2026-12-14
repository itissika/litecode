import { reconcileDaemonEngines } from "../../../../api/workspace";

/**
 * App-wide follow-up to an embed model install (slim installer).
 * Triggers a single global daemon reconcile and broadcasts a UI refresh event.
 */

export const ENGINES_CHANGED_EVENT = "litecode:engines-changed";

const COMPONENT = "embed-model";

let inflight: Promise<void> | null = null;

export function restartRetrievalAfterEmbedInstall(): Promise<void> {
  if (inflight) return inflight;
  inflight = (async () => {
    try {
      await reconcileDaemonEngines();
    } catch (error) {
      console.warn("global daemon reconcile after embed install failed", error);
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
  if (!bridge?.onComponentProgress || bridge.getSessionMode?.() === "remote") {
    return () => undefined;
  }
  const stop = bridge.onComponentProgress((event) => {
    if (event.id === COMPONENT && event.phase === "done") {
      void restartRetrievalAfterEmbedInstall();
    }
  });
  return () => stop?.();
}
