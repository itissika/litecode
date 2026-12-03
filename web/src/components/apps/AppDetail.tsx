import { useCallback, useEffect, useState } from "react";

import {
  ArrowClockwise,
  ArrowSquareOut,
  DownloadSimple,
  Play,
  Plug,
  Prohibit,
  TerminalWindow,
  Trash,
  X,
} from "@phosphor-icons/react";

import { fetchAppLogs, type AppMcpSpec, type AppView } from "../../api/apps";
import {
  getWorkspaceMcpServers,
  putWorkspaceMcpServer,
  startWorkspaceMcpServer,
  type McpServerDefinition,
  type McpServerItem,
} from "../../api/settings";
import { builtinAppName, openAppPanel, openBuiltinAppView } from "../../lib/appPanel";
import { appDescription } from "../../lib/appText";
import i18n from "../../i18n";
import { useDockWorkspaceId } from "../../lib/panelVisibility";
import { getAppsBucket, useAppsStore } from "../../stores/appsStore";
import { useToastStore } from "../../stores/toastStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { AgentMarkdown } from "../AgentMarkdown";
import { AppIcon } from "./AppIcon";

function extractMcpPath(raw: string, template: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return template.includes("{") ? null : template;
  }
  if (/^https?:\/\//i.test(trimmed)) {
    try {
      const parsed = new URL(trimmed);
      return `${parsed.pathname}${parsed.search}`;
    } catch {
      return null;
    }
  }
  if (trimmed.startsWith("/")) {
    return trimmed;
  }
  if (template.includes("{endpoint}")) {
    return template.replace("{endpoint}", trimmed);
  }
  return `/${trimmed}`;
}

function defaultMcpServerId(app: AppView, spec: AppMcpSpec): string {
  return spec.server_id || app.id.replace(/[^a-z0-9_]/gi, "_").toLowerCase();
}

function readExistingPath(item: McpServerItem | null): string {
  const args = item?.args ?? [];
  const idx = args.indexOf("--path");
  if (idx >= 0 && typeof args[idx + 1] === "string") {
    return args[idx + 1];
  }
  return "";
}

function statusLabel(status: AppView["status"]): string {
  return i18n.t(`apps.status.${status}`, { defaultValue: status });
}

function sourceLabel(source: AppView["source"]): string {
  return i18n.t(`apps.source.${source}`, { defaultValue: source });
}

function categoryLabel(category: AppView["category"]): string {
  return i18n.t(`apps.category.${category}`, { defaultValue: category });
}

export function AppDetail({
  app,
  close,
}: {
  app: AppView;
  close: () => void;
}) {
  const dockWsId = useDockWorkspaceId();
  const activeWsId = useWorkspaceStore((state) => state.activeWorkspaceId);
  const wsScope = dockWsId || undefined;
  const effectiveWsId = dockWsId || activeWsId || undefined;
  const busy = useAppsStore((state) => getAppsBucket(state, wsScope).busy[app.id]);
  const install = useAppsStore((state) => state.install);
  const start = useAppsStore((state) => state.start);
  const stop = useAppsStore((state) => state.stop);
  const uninstall = useAppsStore((state) => state.uninstall);
  const trust = useAppsStore((state) => state.trust);
  const showToast = useToastStore((state) => state.showToast);
  const [confirmUninstall, setConfirmUninstall] = useState(false);
  const [mcpServer, setMcpServer] = useState<McpServerItem | null>(null);
  const [mcpPathInput, setMcpPathInput] = useState("");
  const [mcpTokenInput, setMcpTokenInput] = useState("");
  const [mcpBusy, setMcpBusy] = useState(false);
  const [logsOpen, setLogsOpen] = useState(false);
  const [logsText, setLogsText] = useState<string | null>(null);
  const [logsBusy, setLogsBusy] = useState(false);
  const isBuiltin = app.source === "builtin";
  const managed = app.install;
  const isInstalled = managed?.installed ?? true;
  const progress = managed?.progress ?? null;
  const installError = managed?.error ?? null;
  const docsText = app.docs
    ? i18n.language.toLowerCase().startsWith("zh")
      ? app.docs.zh
      : app.docs.en
    : null;
  const mcpSpec = app.mcp;
  const mcpServerId = mcpSpec ? defaultMcpServerId(app, mcpSpec) : null;

  const refreshMcp = useCallback(async () => {
    if (!mcpSpec || !mcpServerId || !effectiveWsId) return;
    try {
      const list = await getWorkspaceMcpServers(effectiveWsId);
      const found = list.find((item) => item.id === mcpServerId) ?? null;
      setMcpServer(found);
      const existingPath = readExistingPath(found);
      if (existingPath) {
        setMcpPathInput((prev) => prev || existingPath);
      }
    } catch {
      // Non-fatal: MCP section still allows saving a fresh config.
    }
  }, [effectiveWsId, mcpServerId, mcpSpec]);

  useEffect(() => {
    setConfirmUninstall(false);
    setLogsOpen(false);
    setLogsText(null);
    setMcpServer(null);
    setMcpPathInput(mcpSpec && !mcpSpec.path.includes("{") ? mcpSpec.path : "");
    setMcpTokenInput("");
  }, [app.id, mcpSpec]);

  useEffect(() => {
    void refreshMcp();
  }, [refreshMcp]);

  const loadLogs = useCallback(async () => {
    setLogsBusy(true);
    try {
      setLogsText(await fetchAppLogs(app.id, wsScope));
    } catch (error) {
      showToast(error instanceof Error ? error.message : String(error), "error");
    } finally {
      setLogsBusy(false);
    }
  }, [app.id, showToast, wsScope]);

  const handleSaveMcp = async () => {
    if (!mcpSpec || !mcpServerId || !effectiveWsId) return;
    const resolvedPath = extractMcpPath(mcpPathInput, mcpSpec.path);
    if (!resolvedPath) {
      showToast(i18n.t("apps.mcpPathRequired"), "error");
      return;
    }
    const envVar = `${mcpServerId.toUpperCase()}_MCP_TOKEN`;
    const existingToken = mcpServer?.env?.[envVar] ?? "";
    const tokenValue = mcpTokenInput.trim() || existingToken;
    if (mcpSpec.token_header && !tokenValue) {
      showToast(i18n.t("apps.mcpTokenRequired"), "error");
      return;
    }
    const args = ["app-mcp", app.id, "--path", resolvedPath];
    const env: Record<string, string> = {};
    if (mcpSpec.token_header && tokenValue) {
      args.push("--header-env", `${mcpSpec.token_header}=${envVar}`);
      env[envVar] = tokenValue;
    }
    const def: McpServerDefinition = {
      command: "litecode",
      args,
      env,
      transport: { type: "stdio" },
      timeout: 60,
    };
    setMcpBusy(true);
    try {
      await putWorkspaceMcpServer(effectiveWsId, mcpServerId, def);
      setMcpTokenInput("");
      await refreshMcp();
      showToast(i18n.t("apps.mcpSaved", { id: `mcp_${mcpServerId}` }), "info");
    } catch (error) {
      showToast(error instanceof Error ? error.message : String(error), "error");
    } finally {
      setMcpBusy(false);
    }
  };

  const handleTestMcp = async () => {
    if (!mcpServerId || !effectiveWsId) return;
    setMcpBusy(true);
    try {
      const res = await startWorkspaceMcpServer(effectiveWsId, mcpServerId);
      await refreshMcp();
      if (res.ready) {
        showToast(
          i18n.t("apps.mcpConnected", { count: res.tools.length }),
          "info",
        );
      } else {
        showToast(res.error || i18n.t("apps.mcpConnectFailed"), "error");
      }
    } catch (error) {
      showToast(error instanceof Error ? error.message : String(error), "error");
    } finally {
      setMcpBusy(false);
    }
  };

  const action = async (task: () => Promise<void>) => {
    try {
      await task();
    } catch (error) {
      showToast(error instanceof Error ? error.message : String(error), "error");
    }
  };

  const open = () => {
    if (app.builtin_view) openBuiltinAppView(app.builtin_view);
    else openAppPanel(app);
    close();
  };

  const showTrust = !app.trusted && !!app.trust_preview;

  return (
    <div className="apps-detail" onPointerDown={(event) => event.stopPropagation()}>
      <div className="apps-detail-head">
        <AppIcon app={app} size={48} />
        <div className="min-w-0 flex-1">
          <div className="apps-detail-name">{builtinAppName(app)}</div>
          <div className="apps-detail-meta">
            <span>{categoryLabel(app.category)}</span>
            <span>·</span>
            <span>{sourceLabel(app.source)}</span>
            <span>·</span>
            <span className={`apps-status-text is-${app.status}`}>{statusLabel(app.status)}</span>
          </div>
        </div>
        <button
          type="button"
          className="apps-icon-button"
          aria-label={i18n.t("apps.close")}
          onClick={close}
        >
          <X size={14} />
        </button>
      </div>

      <p className="apps-detail-description">{appDescription(app)}</p>

      {app.repo || app.docs_url ? (
        <div className="apps-links">
          {app.repo ? (
            <a className="apps-link" href={app.repo} target="_blank" rel="noreferrer">
              <ArrowSquareOut size={12} />
              {i18n.t("apps.repo")}
            </a>
          ) : null}
          {app.docs_url ? (
            <a className="apps-link" href={app.docs_url} target="_blank" rel="noreferrer">
              <ArrowSquareOut size={12} />
              {i18n.t("apps.docs")}
            </a>
          ) : null}
        </div>
      ) : null}

      <div className="apps-detail-space">
        {app.builtin_view ? (
          <span>{i18n.t("apps.builtinHint")}</span>
        ) : isBuiltin ? (
          <span>{i18n.t("apps.managedHint")}</span>
        ) : (
          <span>{i18n.t("apps.externalHint")}</span>
        )}
        {app.single_instance ? <span>{i18n.t("apps.singleInstance")}</span> : null}
      </div>

      <div className="apps-detail-actions">
        {app.builtin_view ? (
          <button type="button" className="apps-action primary" onClick={open}>
            <ArrowSquareOut size={14} />
            {i18n.t("apps.open")}
          </button>
        ) : app.running ? (
          <>
            <button type="button" className="apps-action primary" onClick={open}>
              <ArrowSquareOut size={14} />
              {i18n.t("apps.open")}
            </button>
            <button
              type="button"
              className="apps-action"
              disabled={!!busy}
              onClick={() => void action(() => stop(app.id, wsScope))}
            >
              <Prohibit size={14} />
              {i18n.t("apps.stop")}
            </button>
          </>
        ) : isInstalled ? (
          <button
            type="button"
            className="apps-action primary"
            disabled={!!busy || !app.can_start}
            onClick={() => void action(() => start(app.id, wsScope))}
          >
            <Play size={14} />
            {i18n.t("apps.start")}
          </button>
        ) : (
          <button
            type="button"
            className="apps-action primary"
            disabled={!!busy || !managed?.can_install}
            onClick={() => void action(() => install(app.id, wsScope))}
          >
            <DownloadSimple size={14} />
            {installError ? i18n.t("apps.retry") : i18n.t("apps.install")}
          </button>
        )}
        {isBuiltin && isInstalled && managed?.can_uninstall ? (
          <button
            type="button"
            className="apps-action danger"
            disabled={!!busy}
            onClick={() => setConfirmUninstall(true)}
          >
            <Trash size={14} />
            {i18n.t("apps.uninstall")}
          </button>
        ) : null}
      </div>

      {confirmUninstall ? (
        <div className="apps-confirm">
          <span>{i18n.t("apps.uninstallConfirm", { name: builtinAppName(app) })}</span>
          <div>
            <button
              type="button"
              className="apps-action danger"
              disabled={!!busy}
              onClick={() => {
                setConfirmUninstall(false);
                void action(() => uninstall(app.id, wsScope));
              }}
            >
              {i18n.t("apps.uninstallConfirmAction")}
            </button>
            <button
              type="button"
              className="apps-action"
              onClick={() => setConfirmUninstall(false)}
            >
              {i18n.t("apps.cancel")}
            </button>
          </div>
        </div>
      ) : null}

      {progress ? (
        <div className="apps-progress">
          <div className="apps-progress-label">
            <span>{progress.phase}</span>
            {progress.percent !== null ? <span>{progress.percent}%</span> : null}
          </div>
          <div className="apps-progress-track">
            <div
              className="apps-progress-fill"
              style={{ width: `${progress.percent ?? 8}%` }}
            />
          </div>
          {progress.message ? (
            <div className="apps-progress-message">{progress.message}</div>
          ) : null}
        </div>
      ) : null}

      {installError ? (
        <div className="apps-error">
          <div>{installError.message}</div>
          {installError.tail ? <pre>{installError.tail}</pre> : null}
        </div>
      ) : app.runtime_error ? (
        <div className="apps-error">{app.runtime_error}</div>
      ) : null}

      {docsText ? (
        <div className="apps-docs">
          <div className="apps-section-title">{i18n.t("apps.builtinDocs")}</div>
          <AgentMarkdown text={docsText} />
        </div>
      ) : null}

      {mcpSpec && mcpServerId && effectiveWsId ? (
        <div className="apps-mcp-card">
          <div className="apps-mcp-head">
            <span className="apps-section-title">
              <Plug size={12} />
              {i18n.t("apps.mcpTitle")}
            </span>
            <span className={`apps-mcp-badge is-${mcpServer?.status ?? "none"}`}>
              {mcpServer
                ? mcpServer.status === "running"
                  ? i18n.t("apps.mcpRunning", { count: mcpServer.tools?.length ?? 0 })
                  : i18n.t("apps.mcpConfigured")
                : i18n.t("apps.mcpNotConfigured")}
            </span>
          </div>
          <p className="apps-hint">{i18n.t("apps.mcpHint", { id: `mcp_${mcpServerId}` })}</p>
          <input
            type="text"
            className="apps-input"
            value={mcpPathInput}
            onChange={(event) => setMcpPathInput(event.target.value)}
            placeholder={i18n.t("apps.mcpPathPlaceholder", { path: mcpSpec.path })}
          />
          {mcpSpec.token_header ? (
            <input
              type="password"
              className="apps-input"
              value={mcpTokenInput}
              onChange={(event) => setMcpTokenInput(event.target.value)}
              placeholder={
                mcpServer
                  ? i18n.t("apps.mcpTokenKeepPlaceholder", { header: mcpSpec.token_header })
                  : i18n.t("apps.mcpTokenPlaceholder", { header: mcpSpec.token_header })
              }
            />
          ) : null}
          <div className="apps-detail-actions">
            <button
              type="button"
              className="apps-action primary"
              disabled={mcpBusy}
              onClick={() => void handleSaveMcp()}
            >
              {i18n.t("apps.mcpSave")}
            </button>
            {mcpServer && app.running ? (
              <button
                type="button"
                className="apps-action"
                disabled={mcpBusy}
                onClick={() => void handleTestMcp()}
              >
                {i18n.t("apps.mcpTest")}
              </button>
            ) : null}
          </div>
          {mcpServer?.error ? <div className="apps-error">{mcpServer.error}</div> : null}
        </div>
      ) : null}

      {showTrust ? (
        <div className="apps-trust">
          <div className="apps-section-title">{i18n.t("apps.trustTitle")}</div>
          <p className="apps-hint">{i18n.t("apps.trustHint")}</p>
          <pre className="apps-pre">{app.trust_preview}</pre>
          <button
            type="button"
            className="apps-action"
            disabled={!!busy || !app.definition_hash}
            onClick={() =>
              void action(() =>
                app.definition_hash
                  ? trust(app.id, app.definition_hash, wsScope)
                  : Promise.resolve(),
              )
            }
          >
            {i18n.t("apps.trust")}
          </button>
        </div>
      ) : null}

      {app.data_dir || app.port ? (
        <div className="apps-meta-rows">
          {app.port ? (
            <div className="apps-meta-row">
              <span className="apps-path-label">{i18n.t("apps.port")}</span>
              <code>127.0.0.1:{app.port}</code>
            </div>
          ) : null}
          {app.data_dir ? (
            <div className="apps-meta-row">
              <span className="apps-path-label">{i18n.t("apps.dataDir")}</span>
              <code>{app.data_dir}</code>
            </div>
          ) : null}
        </div>
      ) : null}

      {!app.builtin_view && isInstalled ? (
        <div className="apps-logs">
          <div className="apps-logs-head">
            <button
              type="button"
              className="apps-action"
              onClick={() => {
                const next = !logsOpen;
                setLogsOpen(next);
                if (next) void loadLogs();
              }}
            >
              <TerminalWindow size={13} />
              {logsOpen ? i18n.t("apps.hideLogs") : i18n.t("apps.viewLogs")}
            </button>
            {logsOpen ? (
              <button
                type="button"
                className="apps-icon-button"
                aria-label={i18n.t("apps.refresh")}
                disabled={logsBusy}
                onClick={() => void loadLogs()}
              >
                <ArrowClockwise size={12} />
              </button>
            ) : null}
          </div>
          {logsOpen ? (
            <pre className="apps-pre apps-logs-pre">
              {logsBusy && logsText === null
                ? i18n.t("apps.loading")
                : logsText?.trim() || i18n.t("apps.noLogs")}
            </pre>
          ) : null}
        </div>
      ) : null}

      {app.permissions.length > 0 ? (
        <div className="apps-permissions">
          <span className="apps-path-label">{i18n.t("apps.permissions")}</span>
          <span>{app.permissions.join(", ")}</span>
        </div>
      ) : null}
    </div>
  );
}
