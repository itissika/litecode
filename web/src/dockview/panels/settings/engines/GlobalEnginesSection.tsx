import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowsClockwise, Cpu, WarningCircle } from "@phosphor-icons/react";

import { getDaemonEngines, type DaemonEngines } from "../../../../api/workspace";
import type { EngineStatus } from "../../../../api/settings";
import { EnginesSkeleton } from "../../../../components/ui/Skeleton";
import { EmbedModelDownloadCard, useEmbedModelDownload } from "./EmbedModelDownload";
import { ENGINES_CHANGED_EVENT, restartRetrievalAfterEmbedInstall } from "./embedInstall";
import { SectionHeader, SettingsPageShell } from "../shared";

/** Shared assets change on install / warmup, not per keystroke. */
export const DAEMON_POLL_MS = 5000;

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function engineTone(engine: EngineStatus | undefined): {
  labelKey: string;
  tone: "ok" | "warn" | "neutral" | "danger";
} {
  if (!engine) return { labelKey: "settings.engines.stopped", tone: "neutral" };
  if (engine.state === "warm") {
    return { labelKey: "settings.engines.ready", tone: "ok" };
  }
  if (engine.state === "warming") {
    return { labelKey: "settings.engines.warming", tone: "warn" };
  }
  if (engine.state === "failed") {
    return { labelKey: "settings.engines.unavailable", tone: "danger" };
  }
  return { labelKey: "settings.engines.stopped", tone: "neutral" };
}

/**
 * Global engines page: the install-wide substrate shared by every workspace.
 *
 * The embedding model and the single `embed-worker` process are daemon assets,
 * not workspace state; `webfetch` / `websearch` are shared engine instances. The
 * per-workspace index and language servers live on the workspace pages.
 */
export function GlobalEnginesSection() {
  const { t } = useTranslation();
  const [detail, setDetail] = useState<DaemonEngines | null>(null);
  const [error, setError] = useState<string | null>(null);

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
    // The model can land from the Start button, Open Remote, or the desktop
    // bridge; the install watcher broadcasts so this card never goes stale.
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
  const worker = detail.embed_worker;
  const shared = Object.entries(detail.shared_engines ?? {}).sort(([a], [b]) =>
    a.localeCompare(b),
  );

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
            <span
              className={`tag tag-${worker?.alive ? "ok" : "neutral"} tag-md`}
            >
              {worker?.alive
                ? t("settings.engines.workerRunning")
                : t("settings.engines.workerIdle")}
            </span>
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

        <section className="space-y-3">
          <SectionHeader title={t("settings.engines.sharedEngines")} divider />
          {shared.length === 0 ? (
            <p className="pl-4 text-dk-xs text-(--_dk-text-muted)">
              {t("common.none")}
            </p>
          ) : (
            <ul className="space-y-1.5 pl-4">
              {shared.map(([id, engine]) => {
                const tag = engineTone(engine);
                return (
                  <li
                    key={id}
                    className="flex min-w-0 items-center justify-between gap-2"
                  >
                    <span className="flex min-w-0 items-center gap-1.5">
                      <Cpu size={13} aria-hidden />
                      <span className="truncate font-mono text-sm text-(--_dk-text-secondary)">
                        {id}
                      </span>
                    </span>
                    <span className={`tag tag-${tag.tone} tag-sm tag-outline`}>
                      {t(tag.labelKey)}
                    </span>
                  </li>
                );
              })}
            </ul>
          )}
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
