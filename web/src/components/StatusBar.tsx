import { useEffect, useState } from "react";

import { useConnectionStore } from "../stores/connectionStore";
import {
  formatMemoryLabel,
  formatMemoryTitle,
  useTelemetryStore,
} from "../stores/telemetryStore";
import { remoteServeHint } from "../lib/uiCopy";
import i18n from "../i18n";

/** Aggregate daemon-tree RSS: the sampler sums the daemon plus every mounted
 *  workspace's engine children, so this reads one number, not per-workspace. */
const RSS_TITLE = "Total resident memory (daemon & all workspaces)";

interface StatusBarProps {
  sessionMode?: "local" | "remote";
}

export function StatusBar({ sessionMode = "local" }: StatusBarProps) {
  const connection = useConnectionStore((s) => s.state);
  const memory = useTelemetryStore((s) => s.memory);

  // Desktop bridge contract: `onRemoteDisconnected` sets the disconnected look.
  // Nothing here clears it — after reconnect desktop reloads the whole window,
  // which remounts this bar in its normal state.
  const [remoteDisconnected, setRemoteDisconnected] = useState(false);
  useEffect(() => {
    return window.litecode?.onRemoteDisconnected(() =>
      setRemoteDisconnected(true),
    );
  }, []);

  const rssLabel =
    connection !== "connected" ? "RSS —" : formatMemoryLabel(memory);
  const rssTitle =
    connection !== "connected" ? RSS_TITLE : formatMemoryTitle(memory);

  return (
    <div
      className="status-bar-root"
      data-disconnected={remoteDisconnected ? "" : undefined}
    >
      <div className="status-bar-strip">
        {sessionMode === "remote" ? (
          <span className="status-bar-rss" title={remoteServeHint()}>
            {i18n.t("common.remote")}
          </span>
        ) : null}
        <span className="status-bar-rss" title={rssTitle}>
          {rssLabel}
        </span>
      </div>
    </div>
  );
}
