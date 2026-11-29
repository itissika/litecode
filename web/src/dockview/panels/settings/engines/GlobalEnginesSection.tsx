import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowsClockwise, WarningCircle } from "@phosphor-icons/react";

import {
  getDaemonEngines,
  setGlobalRetrievalEnabled,
  type DaemonEngines,
} from "../../../../api/workspace";
import { EnginesSkeleton } from "../../../../components/ui/Skeleton";
import { EmbedModelDownloadCard, useEmbedModelDownload } from "./EmbedModelDownload";
import { ENGINES_CHANGED_EVENT, restartRetrievalAfterEmbedInstall } from "./embedInstall";
import { SectionHeader, SettingsPageShell } from "../shared";

/** Shared assets change on install / toggle, not per keystroke. */
export const DAEMON_POLL_MS = 5000;

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * Global engines page: the install-wide semantic retrieval substrate shared by
 * every workspace (embedding model and the single `embed-worker` process).
 */
export function GlobalEnginesSection() {
  const { t } = useTranslation();
  const [detail, setDetail] = useState<DaemonEngines | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [toggling, setToggling] = useState(false);

  const refresh = useCallback(() => {
    void getDaemonEngines()
      .then((next) => {
        setDetail(next);
        setError(null);
      })
      .catch((e) => setError(messageOf(e)));
  }, []);

  useEffect(() => {
    refresh();
    window.addEventListener(ENGINES_CHANGED_EVENT, refresh);
    const timer = window.setInterval(refresh, DAEMON_POLL_MS);
    return () => {
      window.removeEventListener(ENGINES_CHANGED_EVENT, refresh);
      window.clearInterval(timer);
    };
  }, [refresh]);

  const embed = useEmbedModelDownload(async () => {
    await restartRetrievalAfterEmbedInstall();
    refresh();
  });

  if (error && !detail) {
    return (
      <SettingsPageShell title={t("settings.engines.globalTitle")}>
        <p className="text-sm text-(--_dk-red-500)">{error}</p>
      </SettingsPageShell>
    );
  }
  if (!detail) {
    return (
      <SettingsPageShell title={t("settings.engines.globalTitle")}>
        <EnginesSkeleton />
      </SettingsPageShell>
    );
  }

  const model = detail.embedding_model;
  const modelReady = model?.ready === true;
  const retrievalEnabled = detail.retrieval_enabled ?? true;
  const worker = detail.embed_worker;
  const toggleGlobalRetrieval = () => {
    setToggling(true);
    void setGlobalRetrievalEnabled(!retrievalEnabled)
      .then((next) => {
        setDetail(next);
        setError(null);
        window.dispatchEvent(new Event(ENGINES_CHANGED_EVENT));
      })
      .catch((e) => setError(messageOf(e)))
      .finally(() => setToggling(false));
  };

  return (
    <SettingsPageShell
      title={t("settings.engines.globalTitle")}
      actions={
        <button
          type="button"
          className="btn btn-icon"
          aria-label={t("settings.engines.refresh")}
          title={t("settings.engines.refresh")}
          onClick={refresh}
        >
          <ArrowsClockwise size={16} />
        </button>
      }
    >
      <div className="space-y-5">
        <section className="space-y-3">
          <SectionHeader title={t("settings.engines.embeddingModel")} divider>
            <span className={`tag tag-${modelReady ? "ok" : "warn"} tag-md`}>
              {modelReady
                ? t("settings.engines.ready")
                : t("settings.engines.notInstalled")}
            </span>
          </SectionHeader>
          <div className="space-y-2 pl-4">
            {modelReady ? null : embed.available ? (
              <EmbedModelDownloadCard
                state={embed.state}
                onStart={() => void embed.start()}
              />
            ) : (
              <p className="text-dk-xs text-(--_dk-text-secondary)">
                {t("settings.engines.embedNeeded")}
              </p>
            )}
            {model ? (
              <p
                className="truncate font-mono text-dk-xs text-(--_dk-text-disabled)"
                title={model.model_dir}
              >
                {model.model_dir}
              </p>
            ) : null}
          </div>
        </section>

        <section className="space-y-3">
          <SectionHeader title={t("settings.engines.embedWorker")} divider>
            <div className="flex items-center gap-2">
              <span
                className={`tag tag-${!retrievalEnabled ? "neutral" : worker?.alive ? "ok" : "neutral"} tag-md`}
              >
                {!retrievalEnabled
                  ? t("settings.engines.stopped")
                  : worker?.alive
                    ? t("settings.engines.workerRunning")
                    : t("settings.engines.workerIdle")}
              </span>
              <button
                type="button"
                role="switch"
                aria-checked={retrievalEnabled}
                aria-label={t("settings.engines.semanticRetrieval")}
                disabled={toggling}
                onClick={toggleGlobalRetrieval}
                className={`relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full border border-transparent transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${
                  retrievalEnabled ? "bg-(--_dk-accent)" : "bg-(--_dk-line-visible)"
                }`}
              >
                <span
                  className={`pointer-events-none inline-block h-3.5 w-3.5 rounded-full bg-white transition-transform ${
                    retrievalEnabled ? "translate-x-4" : "translate-x-0.5"
                  }`}
                />
              </button>
            </div>
          </SectionHeader>
          <div className="space-y-1 pl-4">
            <p className="text-dk-xs text-(--_dk-text-muted)">
              {t("settings.engines.embedWorkerHint")}
            </p>
            {worker?.alive && worker.pid ? (
              <p className="font-mono text-dk-xs text-(--_dk-text-disabled)">
                {t("settings.engines.pid", { pid: worker.pid })}
              </p>
            ) : null}
          </div>
        </section>

        {error ? (
          <p className="flex items-start gap-1.5 text-dk-xs text-(--_dk-red-500)">
            <WarningCircle size={14} weight="fill" aria-hidden />
            <span className="min-w-0 break-words">{error}</span>
          </p>
        ) : null}

        <p className="text-dk-xs text-(--_dk-text-disabled)">
          {t("settings.engines.workspaceScopedHint")}
        </p>
      </div>
    </SettingsPageShell>
  );
}
