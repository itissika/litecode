import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent,
  type ReactNode,
} from "react";
import {
  ArrowsClockwise,
  CheckCircle,
  Info,
  Play,
  Stop,
  WarningCircle,
  XCircle,
} from "@phosphor-icons/react";
import { useTranslation } from "react-i18next";

import i18n from "../../../../i18n";
import {
  getInstallStatus,
  installServer,
  probeLspServers,
  refreshRetrieval,
  type EnginesDetail,
  type LspServerProbe,
  type RetrievalEngineDetail,
} from "../../../../api/workspace";
import type { WorkspaceEnginesDoc } from "../../../../api/settings";
import { useSettingsStore } from "../../../../stores/settingsStore";
import { useToastStore } from "../../../../stores/toastStore";
import { useSettingsSaveBlocked } from "../shared";
import { readScopeEngines, useScopeData } from "../scope";
import { retrievalBar, retrievalTip } from "./retrievalBar";
import {
  SETTINGS_PERSIST_ERROR_CHANNEL,
  shouldHydrateDraftFromStore,
  useDocPersist,
  useSettingsPersist,
} from "../persist";

const DEFAULT_ENGINES: WorkspaceEnginesDoc = {
  version: 1,
  lsp: { desired: false, servers: [] },
  retrieval: { desired: false },
};

/** Persisted intent of one workspace (`engines.json`), never another's. */
function snapshotEngines(workspaceId: string): WorkspaceEnginesDoc {
  return readScopeEngines(workspaceId) ?? DEFAULT_ENGINES;
}

/* ------------------------------------------------------------------ */
/* Retrieval section                                                   */
/* ------------------------------------------------------------------ */

type EngineUsable = RetrievalEngineDetail["usable"];

function engineTag(usable: EngineUsable): {
  label: string;
  tone: "ok" | "warn" | "neutral" | "danger";
} {
  switch (usable) {
    case "ready":
      return { label: i18n.t("settings.engines.ready"), tone: "ok" };
    case "warming":
      return { label: i18n.t("settings.engines.warming"), tone: "warn" };
    case "stopped":
      return { label: i18n.t("settings.engines.stopped"), tone: "neutral" };
    default:
      return { label: i18n.t("settings.engines.unavailable"), tone: "danger" };
  }
}

/** Play/stop follows persisted desired, not runtime usable. Warming does not disable. */
function intentControl(desired: boolean): {
  icon: "play" | "stop";
  action: "start" | "stop";
  label: string;
} {
  if (desired) {
    return { icon: "stop", action: "stop", label: i18n.t("settings.engines.stopEngine") };
  }
  return { icon: "play", action: "start", label: i18n.t("settings.engines.startEngine") };
}

function formatRelative(iso?: string | null): string | null {
  if (!iso) return null;
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return null;
  const mins = Math.max(0, Math.floor((Date.now() - then) / 60_000));
  if (mins < 1) return i18n.t("settings.engines.justNow");
  if (mins < 60) return i18n.t("settings.engines.minsAgo", { mins });
  const hours = Math.floor(mins / 60);
  if (hours < 24) return i18n.t("settings.engines.hoursAgo", { hours });
  return i18n.t("settings.engines.daysAgo", { days: Math.floor(hours / 24) });
}

function IconSquareButton({
  label,
  disabled,
  onClick,
  size = "md",
  children,
}: {
  label: string;
  disabled?: boolean;
  onClick: () => void;
  size?: "xs" | "sm" | "md" | "lg";
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      className={`btn btn-icon${size !== "md" ? ` btn-${size}` : ""}`}
      aria-label={label}
      title={label}
      disabled={disabled}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

function RetrievalSection({
  workspaceId,
  detail,
  onChanged,
  onRefreshRequested,
}: {
  workspaceId: string;
  detail: RetrievalEngineDetail;
  onChanged: () => void;
  onRefreshRequested?: () => void;
}) {
  const { t } = useTranslation();
  const engines = useScopeData({ scope: "workspace", workspaceId }).engines ??
    DEFAULT_ENGINES;
  const saveEngines = useSettingsStore((s) => s.saveEngines);
  // Per-workspace gate: Workspace B stays usable while Workspace A runs.
  const saveBlocked = useSettingsSaveBlocked(workspaceId);
  const [busy, setBusy] = useState(false);
  const run = async (action: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await action();
      onChanged();
    } finally {
      setBusy(false);
    }
  };

  /** Both the refresh and rebuild affordances go through the backend's decision. */
  const refreshIndex = () => {
    onRefreshRequested?.();
    void run(() => refreshRetrieval(workspaceId));
  };

  const desired = engines.retrieval.desired;
  const globalEnabled = detail.global_enabled ?? true;
  const globalAccepted = detail.global_accepted ?? (globalEnabled && detail.model_ready);
  const tag =
    !globalEnabled
      ? { label: t("settings.engines.stopped"), tone: "neutral" as const }
      : desired && detail.usable === "unavailable" && !detail.model_ready
        ? { label: t("settings.engines.needsModel"), tone: "warn" as const }
        : engineTag(detail.usable);
  const index = detail.index;
  // WP-136: bar is derived only from backend retrieval.{total,code,session}.
  const bar = retrievalBar(detail);
  const detailTip = retrievalTip(detail);
  const width = bar.indeterminate ? undefined : `${bar.pct ?? 0}%`;
  const relative = formatRelative(index.created_at);
  const rebuildNeeded = index.needs_rebuild;
  const refreshDisabled =
    busy ||
    bar.tone === "busy" ||
    detail.usable === "warming" ||
    (detail.usable === "unavailable" && !detail.model_ready);
  const skipTip = (() => {
    const dirs = detail.policy.product_internal_dirs ?? [];
    const globs = detail.policy.exclude_globs ?? [];
    const parts: string[] = [];
    if (dirs.length > 0) parts.push(t("settings.engines.internalDirs", { dirs: dirs.join(", ") }));
    if (globs.length > 0) parts.push(t("settings.engines.exclude", { globs: globs.join(", ") }));
    return parts.length > 0 ? parts.join(" · ") : t("settings.engines.noSkipPaths");
  })();

  const onToggleDesired = () => {
    if (!globalAccepted) return;
    void run(() =>
      saveEngines(
        {
          ...snapshotEngines(workspaceId),
          retrieval: { desired: !desired },
        },
        workspaceId,
      ),
    );
  };

  const toggleDisabled = busy || saveBlocked || !globalAccepted;

  return (
    <section className="space-y-3">
      <div className="settings-op-divider flex items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <h3 className="text-sm font-medium text-(--_dk-text-primary)">
            {t("settings.engines.semanticRetrieval")}
          </h3>
          <span className={`tag tag-${tag.tone} tag-md`}>{tag.label}</span>
          {detail.embed_device === "cuda-ort" ? (
            <span className="tag tag-ok tag-soft tag-md">cuda</span>
          ) : null}
        </div>
        <button
          type="button"
          role="switch"
          aria-checked={desired}
          aria-label={t("settings.engines.semanticRetrieval")}
          data-testid="workspace-retrieval-toggle"
          disabled={toggleDisabled}
          onClick={onToggleDesired}
          className={`relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full border border-transparent transition-colors disabled:cursor-not-allowed disabled:opacity-40 ${
            desired && globalAccepted ? "bg-(--_dk-accent)" : "bg-(--_dk-line-visible)"
          }`}
        >
          <span
            className={`pointer-events-none inline-block h-3.5 w-3.5 rounded-full bg-white transition-transform ${
              desired ? "translate-x-4" : "translate-x-0.5"
            }`}
          />
        </button>
      </div>

      <div className="space-y-3 pl-4">
        {detail.error && (
          <p
            className="truncate text-dk-xs text-(--_dk-red-500)"
            title={detail.error}
          >
            {detail.error}
          </p>
        )}

        {detail.model_ready ? null : (
          <div className="flex min-w-0 items-center gap-2 text-xs text-(--_dk-text-secondary)">
            <XCircle
              size={14}
              weight="fill"
              className="shrink-0 text-(--_dk-red-500)"
              aria-hidden
            />
            <span className="min-w-0 break-all text-dk-xs">
              {t("settings.engines.modelMissingGlobal")}
            </span>
          </div>
        )}

        <div className="space-y-1.5">
          <div className="flex items-center gap-2">
            <div
              className="engine-index-track min-w-0 flex-1"
              title={detailTip}
              data-tone={bar.tone}
              data-testid="engine-index-track"
            >
              <div
                className={`engine-index-fill${bar.pulse ? " is-pulse" : ""}${bar.indeterminate ? " is-indeterminate" : ""}`}
                data-tone={bar.tone}
                data-indeterminate={bar.indeterminate ? "true" : "false"}
                data-testid="engine-index-fill"
                style={width === undefined ? undefined : { width }}
              />
            </div>
            {rebuildNeeded ? (
              <button
                type="button"
                className="btn btn-xs"
                disabled={refreshDisabled}
                title={t("settings.engines.rebuildIndexHint")}
                onClick={refreshIndex}
              >
                {t("settings.engines.rebuildIndex")}
              </button>
            ) : null}
            <IconSquareButton
              label={t("settings.engines.refreshIndex")}
              size="xs"
              disabled={refreshDisabled}
              onClick={refreshIndex}
            >
              <ArrowsClockwise
                size={14}
                weight="bold"
                className={bar.tone === "busy" ? "animate-spin" : undefined}
              />
            </IconSquareButton>
            <span
              className="engine-icon-static"
              title={skipTip}
              aria-label={skipTip}
            >
              <Info size={14} />
            </span>
          </div>
          {relative && (
            <p className="text-dk-xs text-(--_dk-text-disabled)">
              {t("settings.engines.updated", { relative })}
            </p>
          )}
          <p className="text-dk-xs text-(--_dk-text-disabled)">
            {t("settings.engines.indexCounts", {
              files: index.indexed_files,
              code: detail.code.chunks_done,
              session: detail.session.chunks_done,
            })}
          </p>
        </div>
      </div>
    </section>
  );
}

/* ------------------------------------------------------------------ */
/* LSP section                                                         */
/* ------------------------------------------------------------------ */

function ActionButton({
  children,
  onClick,
  disabled = false,
}: {
  children: ReactNode;
  onClick: (event: MouseEvent<HTMLButtonElement>) => void;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className="btn btn-sm"
    >
      {children}
    </button>
  );
}

function InstallProgress({
  progress,
}: {
  progress?: { downloaded_bytes: number; total_bytes?: number | null } | null;
}) {
  const { t } = useTranslation();
  if (!progress)
    return <span className="text-xs text-(--_dk-text-muted)">{t("settings.engines.installing")}</span>;
  const percent = progress.total_bytes
    ? Math.min(
        100,
        Math.round((progress.downloaded_bytes * 100) / progress.total_bytes),
      )
    : null;
  return (
    <div className="min-w-32">
      <div className="h-1.5 overflow-hidden rounded bg-(--_dk-line)">
        <div
          className={`h-full bg-(--_dk-accent-hover) ${percent === null ? "w-1/2 animate-pulse" : ""}`}
          style={percent === null ? undefined : { width: `${percent}%` }}
        />
      </div>
      <div className="mt-1 text-dk-2xs text-(--_dk-text-muted)">
        {percent === null
          ? `${Math.round(progress.downloaded_bytes / 1024 / 1024)} MB`
          : `${percent}%`}
      </div>
    </div>
  );
}

function LspServerCard({
  probe,
  checked,
  installing,
  onToggle,
  onInstall,
}: {
  probe: LspServerProbe;
  checked: boolean;
  installing?: {
    taskId: string;
    progress?: { downloaded_bytes: number; total_bytes?: number | null } | null;
  };
  onToggle: () => void;
  onInstall: () => void;
}) {
  const { t } = useTranslation();
  const ready = probe.status === "available";
  const summary = [
    probe.installed_version ? `v${probe.installed_version}` : null,
    ...probe.sources,
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <div
      className="tool-binding-card flex flex-col overflow-hidden"
      data-enabled={checked ? "true" : "false"}
    >
      <button
        type="button"
        aria-pressed={checked}
        disabled={!ready && !checked}
        onClick={onToggle}
        aria-label={t("settings.engines.serverAria", { id: probe.id, state: checked ? t("settings.agents.enabled") : t("settings.agents.disabled") })}
        className="tool-binding-toggle"
      />
      <div className="tool-binding-content flex flex-col">
        <div className="flex min-h-[60px] w-full items-start justify-between gap-2 p-3">
          <div className="min-w-0">
            <p className="tool-binding-title truncate font-mono text-sm text-(--_dk-text-primary)">
              {probe.id}
            </p>
            <div className="mt-1 flex h-4 items-center gap-1.5">
              <span className="truncate text-dk-xs text-(--_dk-text-muted)">
                {summary}
              </span>
              {probe.error || (probe.managed_path && !ready) ? (
                <span
                  className="tool-binding-action shrink-0 cursor-help text-(--_dk-red-500)"
                  aria-label={t("settings.engines.errorDetails")}
                  title={[
                    probe.error,
                    !ready && probe.managed_path
                      ? t("settings.engines.expectedPath", { path: probe.managed_path })
                      : null,
                  ]
                    .filter(Boolean)
                    .join("\n")}
                >
                  <WarningCircle size={14} weight="fill" />
                </span>
              ) : null}
            </div>
          </div>
          <span
            className={`tag ${checked ? "tag-ok" : "tag-neutral"} tag-sm tag-outline`}
          >
            {checked ? t("common.on") : t("common.off")}
          </span>
        </div>
        <div className="tool-binding-foot flex shrink-0 items-center justify-between gap-2 px-3 py-2.5">
          <span
            className={
              ready ? "text-(--_dk-emerald-500)" : "text-(--_dk-amber-500)"
            }
          >
            {installing ? (
              <InstallProgress progress={installing.progress} />
            ) : (
              probe.status
            )}
          </span>
          {ready ? (
            <span
              className="shrink-0 text-(--_dk-emerald-500)"
              title={t("settings.engines.ready")}
              aria-label={t("settings.engines.ready")}
            >
              <CheckCircle size={14} weight="fill" />
            </span>
          ) : (
            <div className="tool-binding-action flex items-center gap-1.5">
              <span
                className="shrink-0 text-(--_dk-red-500)"
                title={t("settings.engines.notInstalled")}
                aria-label={t("settings.engines.notInstalled")}
              >
                <XCircle size={14} weight="fill" />
              </span>
              {probe.official_url && (
                <a
                  className="text-dk-xs text-(--_dk-accent-hover) underline"
                  href={probe.official_url}
                  target="_blank"
                  rel="noreferrer"
                  onClick={(event) => event.stopPropagation()}
                >
                  {t("settings.engines.guide")}
                </a>
              )}
              <ActionButton
                onClick={(event) => {
                  event.stopPropagation();
                  void onInstall();
                }}
                disabled={Boolean(installing)}
              >
                {t("settings.engines.install")}
              </ActionButton>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

function LspSection({
  workspaceId,
  detail,
  refresh,
}: {
  workspaceId: string;
  detail: EnginesDetail["lsp"];
  refresh: () => void;
}) {
  const { t } = useTranslation();
  const engines = useScopeData({ scope: "workspace", workspaceId }).engines ??
    DEFAULT_ENGINES;
  const saveEngines = useSettingsStore((s) => s.saveEngines);
  const saveBlocked = useSettingsSaveBlocked(workspaceId);
  const { persistStatus, setPersistStatus } = useDocPersist("engines");
  const [probes, setProbes] = useState<LspServerProbe[]>(detail.probes);
  const [selected, setSelected] = useState<Set<string>>(
    new Set(engines.lsp.servers),
  );
  const [installing, setInstalling] = useState<
    Record<
      string,
      {
        taskId: string;
        progress?: {
          downloaded_bytes: number;
          total_bytes?: number | null;
        } | null;
      }
    >
  >({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const selectedIds = useMemo(() => [...selected].sort(), [selected]);

  const load = useCallback(async () => {
    const next = await probeLspServers(workspaceId);
    if (mountedRef.current) setProbes(next);
  }, [workspaceId]);
  useEffect(() => {
    void load();
  }, [load]);
  useEffect(() => {
    setProbes(detail.probes);
  }, [detail]);
  useEffect(() => {
    if (!shouldHydrateDraftFromStore(persistStatus)) return;
    setSelected(new Set(engines.lsp.servers));
  }, [engines.lsp.servers, persistStatus]);

  useSettingsPersist(selectedIds, {
    debounceMs: 0,
    setStatus: setPersistStatus,
    serialize: (ids) => ({ ok: ids }),
    commit: async (ids) => {
      try {
        const current = snapshotEngines(workspaceId);
        await saveEngines(
          {
            ...current,
            lsp: {
              servers: ids,
              desired: ids.length === 0 ? false : current.lsp.desired,
            },
          },
          workspaceId,
        );
        refresh();
      } catch (e) {
        const message = e instanceof Error ? e.message : String(e);
        useToastStore
          .getState()
          .showToast(
            message === "turn_in_progress"
              ? t("settings.engines.cannotChangeWhileTurn")
              : message,
            "error",
            5000,
            SETTINGS_PERSIST_ERROR_CHANNEL,
          );
        throw e;
      }
    },
    revert: () => setSelected(new Set(snapshotEngines(workspaceId).lsp.servers)),
  });

  const install = async (id: string) => {
    if (!mountedRef.current) return;
    try {
      const task = await installServer(id, workspaceId);
      if (!mountedRef.current) return;
      setInstalling((current) => ({
        ...current,
        [id]: { taskId: task.task_id, progress: task.progress },
      }));
      let current = task;
      while (current.status === "installing") {
        await new Promise((resolve) => setTimeout(resolve, 800));
        if (!mountedRef.current) return;
        current = await getInstallStatus(task.task_id);
        if (!mountedRef.current) return;
        setInstalling((items) => ({
          ...items,
          [id]: { taskId: task.task_id, progress: current.progress },
        }));
      }
      if (current.status === "failed") {
        setError(`${id}: ${current.error ?? t("settings.engines.installationFailed")}`);
      } else {
        setError(null);
      }
      await load();
    } catch (caught) {
      if (mountedRef.current) {
        setError(
          `${id}: ${caught instanceof Error ? caught.message : String(caught)}`,
        );
      }
    } finally {
      if (mountedRef.current) {
        setInstalling((items) => {
          const next = { ...items };
          delete next[id];
          return next;
        });
      }
    }
  };

  const run = async (action: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await action();
      refresh();
    } finally {
      setBusy(false);
    }
  };

  // Engine ops: a single transport-style control (start ⇄ stop) driven by the
  // usable state, mirroring the retrieval section. The enabled set (card On/Off)
  // is the single source of truth and is persisted silently on every toggle.
  // Start requires ≥1 installed AND enabled language server.
  const hasRunnableServer = probes.some(
    (probe) => selected.has(probe.id) && probe.status === "available",
  );
  const desired = engines.lsp.desired;
  const control = intentControl(desired);
  const ControlIcon = control.icon === "play" ? Play : Stop;
  const controlDisabled =
    busy || saveBlocked || (control.action === "start" && !hasRunnableServer);
  const onEngineClick = () => {
    const current = snapshotEngines(workspaceId);
    if (control.action === "start") {
      if (current.lsp.servers.length === 0) return;
      void run(() =>
        saveEngines(
          {
            ...current,
            lsp: { ...current.lsp, desired: true },
          },
          workspaceId,
        ),
      );
    } else {
      void run(() =>
        saveEngines(
          {
            ...current,
            lsp: { ...current.lsp, desired: false },
          },
          workspaceId,
        ),
      );
    }
  };

  // Toggle a card. Gate: a not-installed (×) server cannot be enabled; it can
  // only be turned off if already on. Persisted via useSettingsPersist.
  const toggle = (probe: LspServerProbe) => {
    const ready = probe.status === "available";
    const checked = selected.has(probe.id);
    if (!ready && !checked) return;
    const next = new Set(selected);
    next.has(probe.id) ? next.delete(probe.id) : next.add(probe.id);
    setSelected(next);
  };

  const tag = engineTag(detail.usable);

  return (
    <section className="space-y-3">
      {(error || detail.error) && (
        <p className="rounded border border-(--_dk-red-500) px-3 py-2 text-dk-xs text-(--_dk-red-500)">
          {error ?? detail.error}
        </p>
      )}
      <div className="settings-op-divider flex items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <h3 className="text-sm font-medium text-(--_dk-text-primary)">
            {t("settings.engines.languageServers")}
          </h3>
          <span className={`tag tag-${tag.tone} tag-md`}>{tag.label}</span>
        </div>
        <IconSquareButton
          label={control.label}
          disabled={controlDisabled}
          onClick={onEngineClick}
        >
          <ControlIcon size={14} weight="fill" />
        </IconSquareButton>
      </div>

      <div className="lsp-grid">
        {probes.map((probe) => (
          <LspServerCard
            key={probe.id}
            probe={probe}
            checked={selected.has(probe.id)}
            installing={installing[probe.id]}
            onToggle={() => toggle(probe)}
            onInstall={() => void install(probe.id)}
          />
        ))}
      </div>

      {(detail.servers?.length ?? 0) > 0 && (
        <div className="space-y-1 text-dk-xs text-(--_dk-text-secondary)">
          <p className="font-medium text-(--_dk-text-primary)">
            {t("settings.engines.runningInstances")}
          </p>
          <ul className="space-y-1">
            {detail.servers!.map((s) => (
              <li key={`${s.command}:${s.project_root}`}>
                {s.command} — {s.state}
                {s.index_settled ? "" : ` ${t("settings.engines.indexing")}`}
                {s.last_error ? `: ${s.last_error}` : ""}
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}

/* ------------------------------------------------------------------ */
/* Combined engine view                                                */
/* ------------------------------------------------------------------ */

export function EngineView({
  workspaceId,
  detail,
  onChanged,
  onRefreshRequested,
}: {
  /** Workspace whose `engines.json` and index this view reads. */
  workspaceId: string;
  detail: EnginesDetail;
  onChanged: () => void;
  /** WP-136: refresh/rebuild clicked → caller polls at 1s for a few cycles. */
  onRefreshRequested?: () => void;
}) {
  return (
    <div className="space-y-6">
      <RetrievalSection
        workspaceId={workspaceId}
        detail={detail.retrieval}
        onChanged={onChanged}
        onRefreshRequested={onRefreshRequested}
      />
      <LspSection
        workspaceId={workspaceId}
        detail={detail.lsp}
        refresh={onChanged}
      />
    </div>
  );
}
