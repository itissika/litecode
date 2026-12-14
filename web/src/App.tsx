import { useEffect } from "react";

import { AppShellDockview } from "./dockview/AppShellDockview";
import { ClickShield } from "./components/ClickShield";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { ToastHost } from "./components/ToastHost";
import { WindowCloseGuard } from "./components/WindowCloseGuard";
import { installEmbedInstallWatcher } from "./dockview/panels/settings/engines/embedInstall";
import { installDebugConsole } from "./lib/debugTrace";
import {
  closeBrowserPanel,
  openAgentBrowserPanel,
} from "./lib/browserPanel";
import { useConnectionStore } from "./stores/connectionStore";
import { openKnownSessionPanel } from "./lib/sessionPanelNav";
import { getSessionBucket, useSessionStore } from "./stores/sessionStore";
import { routeToWorkspace } from "./components/WorkspaceList";

export default function App() {
  const init = useConnectionStore((s) => s.init);
  const destroy = useConnectionStore((s) => s.destroy);

  useEffect(() => {
    installDebugConsole();
    init();
    const stopEmbedWatcher = installEmbedInstallWatcher();
    return () => {
      stopEmbedWatcher();
      destroy();
    };
  }, [init, destroy]);

  useEffect(() => {
    const unsubscribe = window.litecode?.onTurnNotificationClick?.(({ sessionId }) => {
      if (!sessionId) return;
      const state = useSessionStore.getState();
      let ownerWs: string | undefined;
      let ownerRows = getSessionBucket(state).sessions;
      for (const [wsId, bucket] of Object.entries(state.byWorkspace)) {
        if (bucket.sessions.some((row) => row.id === sessionId)) {
          ownerWs = wsId;
          ownerRows = bucket.sessions;
          break;
        }
      }
      if (ownerWs) {
        void routeToWorkspace(ownerWs).then((ok) => {
          if (ok) openKnownSessionPanel(sessionId, ownerRows, undefined, ownerWs);
        });
        return;
      }
      openKnownSessionPanel(sessionId, ownerRows);
    });
    return () => unsubscribe?.();
  }, []);

  // The agent can ask the visible workbench to open/close a browser tab. The
  // native page still lives in main; this only manages the dockview panel.
  useEffect(() => {
    const unsubscribeOpen = window.litecode?.onBrowserOpenRequest?.(({ id, url }) => {
      if (!id) return;
      openAgentBrowserPanel(id, typeof url === "string" ? url : "");
    });
    const unsubscribeClose = window.litecode?.onBrowserCloseRequest?.(({ id }) => {
      if (id) closeBrowserPanel(id);
    });
    return () => {
      unsubscribeOpen?.();
      unsubscribeClose?.();
    };
  }, []);

  return (
    <>
      <ErrorBoundary label="Workbench">
        <AppShellDockview />
      </ErrorBoundary>
      <ToastHost />
      <WindowCloseGuard />
      <ClickShield />
    </>
  );
}
