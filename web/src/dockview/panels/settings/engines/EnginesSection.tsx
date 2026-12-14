import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  getEnginesDetail,
  type EnginesDetail,
} from "../../../../api/workspace";
import {
  setEngineDetailPolling,
  useEngineStore,
} from "../../../../stores/engineStore";
import { EnginesSkeleton } from "../../../../components/ui/Skeleton";
import { SettingsPageShell, SettingsSectionBlock } from "../shared";
import { ENGINES_CHANGED_EVENT } from "./embedInstall";
import { EngineView } from "./EngineView";
import { lspUsable, retrievalBusy, retrievalUsable } from "./retrievalBar";

export const POLL_FAST_MS = 1000;
export const POLL_IDLE_MS = 5000;
/** After a refresh/rebuild click: poll at 1s for this many cycles. */
export const FAST_CYCLES_AFTER_REFRESH = 3;

/**
 * One workspace's engines: enable/disable intent (`engines.json`), code-search
 * index progress and counts, and that workspace's language-server status.
 * The install-wide embedding model lives on the global Engines page.
 */
export function EnginesSection({
  workspaceId,
  embedded = false,
}: {
  workspaceId: string;
  embedded?: boolean;
}) {
  const { t } = useTranslation();
  const [detail, setDetail] = useState<EnginesDetail | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  /** Bumps after every fetch settles, so polling re-arms even when the payload is identical. */
  const [pollTick, setPollTick] = useState(0);
  useEffect(() => {
    setEngineDetailPolling(true);
    return () => setEngineDetailPolling(false);
  }, []);
  const refresh = useCallback(() => {
    void getEnginesDetail(workspaceId)
      .then((next) => {
        setDetail(next);
        setLoadError(null);
        useEngineStore.getState().applyFromDetail(next, workspaceId);
      })
      .catch((e) => setLoadError(e instanceof Error ? e.message : String(e)))
      .finally(() => setPollTick((t) => t + 1));
  }, [workspaceId]);
  useEffect(() => {
    setDetail(null);
    refresh();
    // Embed model installed (from the global page or Open Remote): refetch so
    // a "model missing" state clears without reopening Settings.
    window.addEventListener(ENGINES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(ENGINES_CHANGED_EVENT, refresh);
  }, [refresh]);
  // WP-136: poll the whole time Settings is visible — 1s while the backend is
  // refreshing / an engine warms / just after a refresh click, else ~5s.
  const fastCycles = useRef(0);
  const [pollNonce, setPollNonce] = useState(0);
  const onRefreshRequested = useCallback(() => {
    fastCycles.current = FAST_CYCLES_AFTER_REFRESH;
    setPollNonce((n) => n + 1); // re-arm at the fast interval now
  }, []);
  const [pageVisible, setPageVisible] = useState(
    () => typeof document === "undefined" || document.visibilityState !== "hidden",
  );
  useEffect(() => {
    const onVis = () => {
      const visible = document.visibilityState !== "hidden";
      setPageVisible(visible);
      if (visible) refresh();
    };
    document.addEventListener("visibilitychange", onVis);
    return () => document.removeEventListener("visibilitychange", onVis);
  }, [refresh]);
  useEffect(() => {
    if (!detail || !pageVisible) return;
    const fast =
      fastCycles.current > 0 ||
      retrievalBusy(detail.retrieval) ||
      retrievalUsable(detail.retrieval) === "warming" ||
      lspUsable(detail.lsp) === "warming";
    const timer = window.setTimeout(
      () => {
        if (fastCycles.current > 0) fastCycles.current -= 1;
        refresh();
      },
      fast ? POLL_FAST_MS : POLL_IDLE_MS,
    );
    return () => window.clearTimeout(timer);
  }, [detail, refresh, pageVisible, pollNonce, pollTick]);

  const title = t("settings.engines.title");

  const body = loadError ? (
    <p className="text-sm text-(--_dk-red-500)">{loadError}</p>
  ) : !detail ? (
    <EnginesSkeleton />
  ) : (
    <EngineView
      workspaceId={workspaceId}
      detail={detail}
      onChanged={refresh}
      onRefreshRequested={onRefreshRequested}
    />
  );

  if (embedded) {
    return (
      <SettingsSectionBlock title={title} docs={["engines"]}>
        {body}
      </SettingsSectionBlock>
    );
  }
  return <SettingsPageShell title={title}>{body}</SettingsPageShell>;
}
