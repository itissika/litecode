import { useCallback, useEffect, useState } from "react";
import { Plug } from "@phosphor-icons/react";

import { saveAppMcp, type AppMcpSpec, type AppView } from "../../api/apps";
import {
  getWorkspaceMcpServers,
  startWorkspaceMcpServer,
  type McpServerItem,
} from "../../api/settings";
import i18n from "../../i18n";
import { useToastStore } from "../../stores/toastStore";

function extractMcpPath(raw: string, template: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return template.includes("{") ? null : template;
  if (/^https?:\/\//i.test(trimmed)) {
    try {
      const parsed = new URL(trimmed);
      return `${parsed.pathname}${parsed.search}`;
    } catch {
      return null;
    }
  }
  if (trimmed.startsWith("/")) return trimmed;
  if (template.includes("{endpoint}")) return template.replace("{endpoint}", trimmed);
  return `/${trimmed}`;
}

function existingAppPath(item: McpServerItem | null): string {
  return item?.transport?.type === "app" ? item.transport.path : "";
}

export function AppMcpSection({
  app,
  spec,
  workspaceId,
}: {
  app: AppView;
  spec: AppMcpSpec;
  workspaceId: string;
}) {
  const showToast = useToastStore((s) => s.showToast);
  const serverId = spec.server_id || app.id.replace(/[^a-z0-9_]/gi, "_").toLowerCase();
  const [server, setServer] = useState<McpServerItem | null>(null);
  const [pathInput, setPathInput] = useState(() => (spec.path.includes("{") ? "" : spec.path));
  const [tokenInput, setTokenInput] = useState("");
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(async () => {
    try {
      const list = await getWorkspaceMcpServers(workspaceId);
      const found = list.find((item) => item.id === serverId) ?? null;
      setServer(found);
      const existing = existingAppPath(found);
      if (existing) setPathInput((prev) => prev || existing);
    } catch {
      // Allow fresh configuration even if workspace mcp.json is empty or unreadable.
    }
  }, [serverId, workspaceId]);

  useEffect(() => {
    setServer(null);
    setPathInput(spec.path.includes("{") ? "" : spec.path);
    setTokenInput("");
    void refresh();
  }, [app.id, refresh, spec.path]);

  const handleSave = async () => {
    const resolvedPath = extractMcpPath(pathInput, spec.path);
    if (!resolvedPath) {
      showToast(i18n.t("apps.mcpPathRequired"), "error");
      return;
    }
    if (spec.token_header && !tokenInput.trim() && !server) {
      showToast(i18n.t("apps.mcpTokenRequired"), "error");
      return;
    }
    setBusy(true);
    try {
      await saveAppMcp(
        app.id,
        { path: resolvedPath, token: tokenInput.trim() || undefined },
        workspaceId,
      );
      setTokenInput("");
      await refresh();
      showToast(i18n.t("apps.mcpSaved", { id: `mcp_${serverId}` }), "info");
    } catch (error) {
      showToast(error instanceof Error ? error.message : String(error), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleTest = async () => {
    setBusy(true);
    try {
      const res = await startWorkspaceMcpServer(workspaceId, serverId);
      await refresh();
      if (res.ready) {
        showToast(i18n.t("apps.mcpConnected", { count: res.tools.length }), "info");
      } else {
        showToast(res.error || i18n.t("apps.mcpConnectFailed"), "error");
      }
    } catch (error) {
      showToast(error instanceof Error ? error.message : String(error), "error");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="apps-mcp-card">
      <div className="apps-mcp-head">
        <span className="apps-section-title">
          <Plug size={12} />
          {i18n.t("apps.mcpTitle")}
        </span>
        <span className={`apps-mcp-badge is-${server?.status ?? "none"}`}>
          {server
            ? server.status === "running"
              ? i18n.t("apps.mcpRunning", { count: server.tools?.length ?? 0 })
              : i18n.t("apps.mcpConfigured")
            : i18n.t("apps.mcpNotConfigured")}
        </span>
      </div>
      <p className="apps-hint">{i18n.t("apps.mcpHint", { id: `mcp_${serverId}` })}</p>
      <input
        type="text"
        className="apps-input"
        value={pathInput}
        onChange={(event) => setPathInput(event.target.value)}
        placeholder={i18n.t("apps.mcpPathPlaceholder", { path: spec.path })}
      />
      {spec.token_header ? (
        <input
          type="password"
          className="apps-input"
          value={tokenInput}
          onChange={(event) => setTokenInput(event.target.value)}
          placeholder={
            server
              ? i18n.t("apps.mcpTokenKeepPlaceholder", { header: spec.token_header })
              : i18n.t("apps.mcpTokenPlaceholder", { header: spec.token_header })
          }
        />
      ) : null}
      <div className="apps-detail-actions">
        <button
          type="button"
          className="apps-action primary"
          disabled={busy}
          onClick={() => void handleSave()}
        >
          {i18n.t("apps.mcpSave")}
        </button>
        {server && app.running ? (
          <button
            type="button"
            className="apps-action"
            disabled={busy}
            onClick={() => void handleTest()}
          >
            {i18n.t("apps.mcpTest")}
          </button>
        ) : null}
      </div>
      {server?.error ? <div className="apps-error">{server.error}</div> : null}
    </div>
  );
}
