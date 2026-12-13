import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import { type McpProbeResult, type McpServerItem } from "../../../api/settings";
import { useSettingsStore } from "../../../stores/settingsStore";
import { FieldLabel, TextArea, useSettingsSaveBlocked } from "./shared";
import { parseMcpJson } from "./jsonDefinitions";
import { mergeMcpServers, readScopeMcpDefs, scopeId, useScopeData, type ScopeProps } from "./scope";
import { DefinitionListEditor } from "./DefinitionListEditor";
import {
  flushRegisteredSettings,
  isPersistBusy,
  shouldHydrateDraftFromStore,
  useDocPersist,
  useSettingsPersist,
} from "./persist";

const EMPTY_MCP_JSON = `{
  "id": "filesystem",
  "enabled": true,
  "command": "npx",
  "args": ["-y", "@modelcontextprotocol/server-filesystem", "/path/to/folder"],
  "env": {},
  "transport": { "type": "stdio" },
  "timeout": 60
}`;

function prettyServer(item: McpServerItem): string {
  return JSON.stringify(
    {
      id: item.id,
      enabled: item.enabled !== false,
      command: item.command,
      args: item.args ?? [],
      env: item.env ?? {},
      transport: item.transport ?? { type: "stdio" },
      timeout: item.timeout && item.timeout > 0 ? item.timeout : 60,
    },
    null,
    2,
  );
}

/**
 * MCP servers of one layer. The page is the scope: the global page edits the
 * daemon document, a workspace page edits that workspace's `.litecode/mcp.json`
 * (which shadows global ids of the same name).
 */
export function McpServersSection(
  props: ScopeProps & { embedded?: boolean },
) {
  const { t } = useTranslation();
  const workspaceId = scopeId(props);
  const data = useScopeData(props);
  const servers = useMemo(
    () => mergeMcpServers(data.mcpDefs, data.mcpRuntime),
    [data.mcpDefs, data.mcpRuntime],
  );
  const saveBlocked = useSettingsSaveBlocked(workspaceId);
  const { persistStatus, setPersistStatus } = useDocPersist("mcp");
  const saveMcpServer = useSettingsStore((s) => s.saveMcpServer);
  const removeMcpServer = useSettingsStore((s) => s.removeMcpServer);
  const startMcp = useSettingsStore((s) => s.startMcpServer);
  const restartMcp = useSettingsStore((s) => s.restartMcpServer);
  const stopMcp = useSettingsStore((s) => s.stopMcpServer);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [jsonText, setJsonText] = useState(EMPTY_MCP_JSON);
  const [formError, setFormError] = useState<string | null>(null);
  const [isNew, setIsNew] = useState(false);
  const [probe, setProbe] = useState<McpProbeResult | null>(null);
  const [busy, setBusy] = useState<"start" | "restart" | "stop" | null>(null);

  useEffect(() => {
    if (isNew) return;
    if (!shouldHydrateDraftFromStore(persistStatus)) return;
    if (selectedId) {
      const found = servers.find((s) => s.id === selectedId);
      if (found) {
        setJsonText(prettyServer(found));
        setFormError(null);
        return;
      }
    }
    if (servers.length === 0) {
      setSelectedId(null);
      setJsonText(EMPTY_MCP_JSON);
    }
  }, [servers, selectedId, isNew, persistStatus]);

  useSettingsPersist(jsonText, {
    workspaceId,
    enabled: !isNew && !!selectedId,
    debounceMs: 400,
    setStatus: setPersistStatus,
    serialize: (text) => parseMcpJson(text, selectedId),
    commit: (p) => saveMcpServer(p.id, p.def, workspaceId),
    revert: () => {
      const defs = readScopeMcpDefs(workspaceId) ?? [];
      const found = defs.find((s) => s.id === selectedId);
      if (found) setJsonText(prettyServer(found));
    },
  });

  const startCreate = () => {
    setIsNew(true);
    setSelectedId(null);
    setJsonText(EMPTY_MCP_JSON);
    setFormError(null);
    setProbe(null);
  };

  const onCreate = () => {
    setFormError(null);
    const parsed = parseMcpJson(jsonText);
    if ("skip" in parsed) {
      setFormError(t("settings.mcp.jsonRequired"));
      return;
    }
    void (async () => {
      try {
        await saveMcpServer(parsed.ok.id, parsed.ok.def, workspaceId);
        setIsNew(false);
        setSelectedId(parsed.ok.id);
        setPersistStatus("saved");
      } catch {
        // toast already shown
      }
    })();
  };

  const onDelete = (id: string) => {
    if (!id || isNew || saveBlocked) return;
    void (async () => {
      try {
        await removeMcpServer(id, workspaceId);
        setIsNew(false);
        setSelectedId(null);
        setProbe(null);
      } catch {
        // toast already shown
      }
    })();
  };

  const runLifecycle = (
    action: "start" | "restart" | "stop",
    fn: () => Promise<McpProbeResult>,
  ) => {
    if (action !== "stop") {
      const parsed = parseMcpJson(jsonText, isNew ? null : selectedId);
      if ("skip" in parsed) {
        setFormError(t("settings.mcp.fixJsonStart"));
        return;
      }
    }
    setBusy(action);
    setProbe(null);
    void (async () => {
      try {
        if (action !== "stop") {
          await flushRegisteredSettings();
        }
        const result = await fn();
        setProbe(result);
      } catch (err) {
        setProbe({
          ready: false,
          tools: [],
          error: err instanceof Error ? err.message : t("settings.mcp.actionFailed"),
        });
      } finally {
        setBusy(null);
      }
    })();
  };

  const onStart = () => {
    const parsed = parseMcpJson(jsonText, isNew ? null : selectedId);
    if ("skip" in parsed) {
      setFormError(t("settings.mcp.fixJsonStart"));
      return;
    }
    runLifecycle("start", () => startMcp(parsed.ok.id, workspaceId));
  };

  const onRestart = () => {
    const parsed = parseMcpJson(jsonText, isNew ? null : selectedId);
    if ("skip" in parsed) {
      setFormError(t("settings.mcp.fixJsonRestart"));
      return;
    }
    runLifecycle("restart", () => restartMcp(parsed.ok.id, workspaceId));
  };

  const onStop = () => {
    if (!selectedId) return;
    runLifecycle("stop", () => stopMcp(selectedId, workspaceId));
  };

  const editorForm = (
    <div className="settings-card space-y-3 p-4">
      <div>
        <FieldLabel required>{t("settings.mcp.definitionJson")}</FieldLabel>
        <TextArea
          rows={14}
          value={jsonText}
          disabled={saveBlocked}
          onChange={(e) => setJsonText(e.target.value)}
          className="font-mono text-xs"
          spellCheck={false}
        />
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          className="btn-primary btn-sm"
          disabled={saveBlocked || busy !== null || isNew}
          onClick={onStart}
        >
          {busy === "start" ? t("settings.mcp.starting") : t("settings.mcp.start")}
        </button>
        <button
          type="button"
          className="btn btn-sm"
          disabled={saveBlocked || busy !== null || isNew || !selectedId}
          onClick={onRestart}
        >
          {busy === "restart" ? t("settings.mcp.restarting") : t("settings.mcp.restart")}
        </button>
        <button
          type="button"
          className="btn btn-sm"
          disabled={saveBlocked || busy !== null || isNew || !selectedId}
          onClick={onStop}
        >
          {busy === "stop" ? t("settings.mcp.stopping") : t("settings.mcp.stop")}
        </button>
        <span className="text-xs text-(--_dk-text-muted)">
          {t("settings.mcp.startHint")}
        </span>
      </div>
      {probe ? (
        probe.ready ? (
          <p className="text-xs text-(--_dk-text-secondary)">
            {t("settings.mcp.readyTools", {
              tools: probe.tools.length
                ? probe.tools.map((tool) => tool.name).join(", ")
                : t("settings.mcp.noneListed"),
            })}
          </p>
        ) : (
          <p className="text-sm text-(--_dk-red-500)">
            {probe.error || t("settings.mcp.probeFailed")}
          </p>
        )
      ) : null}
      {formError ? (
        <p className="text-sm text-(--_dk-red-500)">{formError}</p>
      ) : null}
    </div>
  );

  return (
    <DefinitionListEditor
      title={t("settings.mcp.title")}
      newLabel={t("settings.mcp.newServer")}
      hint={
        <p className="text-xs text-(--_dk-text-muted)">
          {workspaceId
            ? t("settings.mcp.workspaceHint")
            : t("settings.mcp.globalHint")}
        </p>
      }
      items={servers}
      itemId={(server) => server.id}
      itemSummary={(server) =>
        `${server.enabled === false ? `${t("common.off")} · ` : ""}${server.status ?? t("settings.mcp.stopped")}${server.command ? ` · ${server.command}` : ""}`
      }
      actionsDisabled={saveBlocked || isPersistBusy(persistStatus)}
      embedded={props.embedded}
      isNew={isNew}
      selectedId={selectedId}
      onCreate={onCreate}
      onStartCreate={startCreate}
      onCancelNew={() => setIsNew(false)}
      onOpen={(id) => {
        void flushRegisteredSettings().then(() => {
          setIsNew(false);
          setSelectedId(id);
          setProbe(null);
        });
      }}
      onClose={() => {
        void flushRegisteredSettings().then(() => setSelectedId(null));
      }}
      onDelete={onDelete}
      editorForm={editorForm}
    />
  );
}
