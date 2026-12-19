import {
  AppWindow,
  CaretDown,
  CaretRight,
  PlugsConnected,
  PuzzlePiece,
  Scroll,
  Sparkle,
  WarningCircle,
} from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import type {
  LayerExtensionGroup,
  LayerExtensionItem,
  LayerSource,
  McpProbeResult,
} from "../../../api/settings";
import type { McpRuntimeItem, McpRuntimeMap } from "../../../stores/settingsDocuments";

const EMPTY_MCP_RUNTIME: McpRuntimeMap = {};
import { Switch } from "../../../components/ui/Switch";
import { useSessionStore } from "../../../stores/sessionStore";
import { useSettingsStore } from "../../../stores/settingsStore";
import { SettingsPageShell, SettingsSectionBlock, useSettingsSaveBlocked } from "./shared";

interface ExtensionsSectionProps {
  scope: "global" | "workspace";
  workspaceId?: string | null;
  embedded?: boolean;
}

function sourceLabel(source: LayerSource, t: (key: string) => string): string {
  switch (source) {
    case "workspace":
      return t("settings.extensions.sourceWorkspace");
    case "global":
      return t("settings.extensions.sourceGlobal");
    default:
      return t("settings.extensions.sourceBuiltin");
  }
}

function ItemKindIcon({ kind }: { kind: LayerExtensionItem["kind"] }) {
  switch (kind) {
    case "mcp":
      return <PlugsConnected size={14} className="shrink-0 text-(--_dk-cat-cyan)" aria-hidden />;
    case "app":
      return <AppWindow size={14} className="shrink-0 text-(--_dk-cat-green)" aria-hidden />;
    case "rule":
      return <Scroll size={14} className="shrink-0 text-(--_dk-cat-orange)" aria-hidden />;
    case "skill":
      return <Sparkle size={14} className="shrink-0 text-(--_dk-cat-purple)" aria-hidden />;
    default:
      return <PuzzlePiece size={14} className="shrink-0 text-(--_dk-text-muted)" aria-hidden />;
  }
}

function McpItemRuntimePanel({
  serverId,
  workspaceId,
  runtime,
  saveBlocked,
}: {
  serverId: string;
  workspaceId?: string;
  runtime?: McpRuntimeItem;
  saveBlocked: boolean;
}) {
  const { t } = useTranslation();
  const startMcp = useSettingsStore((s) => s.startMcpServer);
  const restartMcp = useSettingsStore((s) => s.restartMcpServer);
  const stopMcp = useSettingsStore((s) => s.stopMcpServer);
  const [busy, setBusy] = useState<"start" | "restart" | "stop" | null>(null);
  const [probe, setProbe] = useState<McpProbeResult | null>(null);

  const runAction = (
    action: "start" | "restart" | "stop",
    fn: () => Promise<McpProbeResult>,
  ) => {
    setBusy(action);
    setProbe(null);
    void (async () => {
      try {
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

  const status = runtime?.status;
  const tools = probe?.tools?.length ? probe.tools : runtime?.tools;
  const errorMsg = probe?.error ?? runtime?.error ?? null;

  return (
    <div className="space-y-1.5 pt-1">
      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          className="btn-outline btn-xs"
          disabled={saveBlocked || busy !== null}
          onClick={() => runAction("start", () => startMcp(serverId, workspaceId))}
        >
          {busy === "start" ? t("settings.mcp.starting") : t("settings.mcp.start")}
        </button>
        <button
          type="button"
          className="btn-outline btn-xs"
          disabled={saveBlocked || busy !== null}
          onClick={() => runAction("restart", () => restartMcp(serverId, workspaceId))}
        >
          {busy === "restart" ? t("settings.mcp.restarting") : t("settings.mcp.restart")}
        </button>
        <button
          type="button"
          className="btn-outline btn-xs"
          disabled={saveBlocked || busy !== null || status === "stopped"}
          onClick={() => runAction("stop", () => stopMcp(serverId, workspaceId))}
        >
          {busy === "stop" ? t("settings.mcp.stopping") : t("settings.mcp.stop")}
        </button>
        {status ? (
          <span className="font-mono text-[11px] text-(--_dk-text-muted)">
            {status}
          </span>
        ) : null}
      </div>
      {tools && tools.length > 0 ? (
        <p className="text-[11px] text-(--_dk-cat-green)">
          {t("settings.mcp.readyTools", {
            tools: tools.map((tool) => tool.name).join(", "),
          })}
        </p>
      ) : null}
      {errorMsg ? (
        <p className="text-[11px] text-(--_dk-red-500)">{errorMsg}</p>
      ) : null}
    </div>
  );
}

function ExtensionItemCard({
  item,
  workspaceId,
  mcpRuntime,
  saveBlocked,
}: {
  item: LayerExtensionItem;
  workspaceId?: string;
  mcpRuntime?: McpRuntimeItem;
  saveBlocked: boolean;
}) {
  const [open, setOpen] = useState(false);

  return (
    <div className="rounded-md border border-(--_dk-line-visible) bg-(--_dk-surface-raised)/50">
      <button
        type="button"
        className="flex w-full items-center gap-2 px-2.5 py-2 text-left transition-colors hover:bg-(--_dk-ix-bg-hover)"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        {open ? (
          <CaretDown size={12} className="shrink-0 text-(--_dk-text-disabled)" aria-hidden />
        ) : (
          <CaretRight size={12} className="shrink-0 text-(--_dk-text-disabled)" aria-hidden />
        )}
        <ItemKindIcon kind={item.kind} />
        <span className="min-w-0 flex-1 truncate font-mono text-xs text-(--_dk-text-primary)">
          {item.summary}
        </span>
        {item.kind === "mcp" && mcpRuntime?.status ? (
          <span className="tag tag-neutral tag-sm tag-soft shrink-0 font-mono">
            {mcpRuntime.status}
          </span>
        ) : null}
      </button>
      {open ? (
        <div className="border-t border-(--_dk-line) px-3 py-2.5 space-y-1.5">
          <pre className="max-h-72 overflow-auto rounded bg-(--_dk-surface-header) p-2.5 font-mono text-[11px] leading-relaxed text-(--_dk-text-secondary) whitespace-pre-wrap break-words">
            {item.config || "(empty)"}
          </pre>
          <p className="truncate font-mono text-[10px] text-(--_dk-text-disabled)" title={item.path}>
            {item.path}
          </p>
          {item.kind === "mcp" ? (
            <McpItemRuntimePanel
              serverId={item.id}
              workspaceId={workspaceId}
              runtime={mcpRuntime}
              saveBlocked={saveBlocked}
            />
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

function ExtensionCard({
  ext,
  scope,
  workspaceId,
  mcpRuntimeMap,
  saveBlocked,
  busy,
  onToggle,
}: {
  ext: LayerExtensionGroup;
  scope: "global" | "workspace";
  workspaceId?: string;
  mcpRuntimeMap: Record<string, McpRuntimeItem>;
  saveBlocked: boolean;
  busy: boolean;
  onToggle: (ext: LayerExtensionGroup, next: boolean) => void;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const canToggle = ext.toggleable && ext.source === scope;

  return (
    <div className="settings-card overflow-hidden">
      <div className="flex items-center gap-2.5 px-3 py-2.5">
        <button
          type="button"
          className="flex min-w-0 flex-1 items-center gap-2.5 text-left"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
        >
          {open ? (
            <CaretDown size={13} className="shrink-0 text-(--_dk-text-disabled)" aria-hidden />
          ) : (
            <CaretRight size={13} className="shrink-0 text-(--_dk-text-disabled)" aria-hidden />
          )}
          <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-(--_dk-line-visible) bg-(--_dk-surface-raised) text-(--_dk-text-secondary)">
            <PuzzlePiece size={15} aria-hidden />
          </span>
          <span className="truncate text-xs font-medium text-(--_dk-text-primary)">
            {ext.name}
          </span>
          <span className="tag tag-neutral tag-sm tag-soft shrink-0">
            {sourceLabel(ext.source, t)}
          </span>
          <span className="shrink-0 text-[11px] text-(--_dk-text-disabled)">
            {ext.items.length}
          </span>
        </button>

        {canToggle ? (
          <Switch
            checked={ext.enabled}
            disabled={busy}
            aria-label={ext.name}
            onClick={(e) => e.stopPropagation()}
            onChange={(next) => onToggle(ext, next)}
          />
        ) : null}
      </div>

      {open ? (
        <div className="space-y-2.5 border-t border-(--_dk-line) px-3 py-2.5">
          {ext.description ? (
            <p className="text-xs leading-relaxed text-(--_dk-text-muted)">
              {ext.description}
            </p>
          ) : null}
          {ext.items.length === 0 ? (
            <p className="text-xs text-(--_dk-text-disabled)">
              {t("settings.extensions.emptyItems")}
            </p>
          ) : (
            <div className="space-y-1.5">
              {ext.items.map((item) => (
                <ExtensionItemCard
                  key={`${item.kind}:${item.id}:${item.path}`}
                  item={item}
                  workspaceId={workspaceId}
                  mcpRuntime={item.kind === "mcp" ? mcpRuntimeMap[item.id] : undefined}
                  saveBlocked={saveBlocked}
                />
              ))}
            </div>
          )}
        </div>
      ) : null}
    </div>
  );
}

export function ExtensionsSection({
  scope,
  workspaceId,
  embedded = false,
}: ExtensionsSectionProps) {
  const { t } = useTranslation();
  const wsScope = scope === "workspace" ? (workspaceId ?? undefined) : undefined;
  const layer = useSettingsStore((s) =>
    wsScope ? (s.byWorkspace[wsScope]?.layer ?? null) : s.layer,
  );
  const mcpRuntimeMap = useSettingsStore((s) =>
    wsScope
      ? (s.byWorkspace[wsScope]?.mcpRuntime ?? EMPTY_MCP_RUNTIME)
      : s.globalMcpRuntime,
  );
  const saveBlocked = useSettingsSaveBlocked(wsScope);
  const loadLayer = useSettingsStore((s) => s.loadLayer);
  const toggleLayerPlugin = useSettingsStore((s) => s.toggleLayerPlugin);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (layer !== null) return;
    let cancelled = false;
    void loadLayer(wsScope)
      .then(() => {
        if (!cancelled) setError(null);
      })
      .catch((e) => {
        if (!cancelled) setError(e instanceof Error ? e.message : String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [layer, loadLayer, wsScope]);

  const handleTogglePlugin = async (ext: LayerExtensionGroup, next: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await toggleLayerPlugin(ext.id, next, wsScope);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleAskAgent = () => {
    const label =
      scope === "workspace"
        ? "customize-litecode (workspace)"
        : "customize-litecode (global)";
    const chipDraft = `[${label}](skill:customize-litecode) `;
    useSettingsStore.getState().closeSettings();
    useSessionStore
      .getState()
      .newSession(scope === "workspace" ? (workspaceId ?? undefined) : undefined, chipDraft);
  };

  const extensions = layer?.extensions ?? [];

  const body = (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-xs text-(--_dk-text-muted)">
          {scope === "workspace"
            ? t("settings.extensions.workspaceHint")
            : t("settings.extensions.globalHint")}
        </p>
        <button
          type="button"
          className="btn-primary btn-sm inline-flex items-center gap-1.5"
          onClick={handleAskAgent}
        >
          <Sparkle size={13} weight="fill" aria-hidden />
          <span>
            {scope === "workspace"
              ? t("settings.extensions.askAgentWorkspace")
              : t("settings.extensions.askAgentGlobal")}
          </span>
        </button>
      </div>

      {error ? (
        <p className="text-xs text-(--_dk-red-500)" role="alert">
          {error}
        </p>
      ) : null}

      {layer && (layer.errors?.length ?? 0) > 0 ? (
        <div
          className="space-y-1 rounded-md border border-(--_dk-red-500) p-3"
          role="alert"
        >
          <p className="flex items-center gap-1.5 text-xs font-medium text-(--_dk-red-500)">
            <WarningCircle size={14} weight="fill" aria-hidden />
            <span>
              {t("settings.extensions.configErrors")} ({layer.errors.length})
            </span>
          </p>
          {layer.errors.map((err, idx) => (
            <p
              key={`${err.path}-${idx}`}
              className="font-mono text-[11px] text-(--_dk-text-secondary)"
            >
              [{err.source}] {err.path}: {err.message}
            </p>
          ))}
        </div>
      ) : null}

      {extensions.length === 0 ? (
        <p className="text-xs text-(--_dk-text-disabled)">
          {t("settings.extensions.emptyExtensions")}
        </p>
      ) : (
        <div className="space-y-2">
          {extensions.map((ext) => (
            <ExtensionCard
              key={`${ext.source}:${ext.id}`}
              ext={ext}
              scope={scope}
              workspaceId={wsScope}
              mcpRuntimeMap={mcpRuntimeMap}
              saveBlocked={saveBlocked}
              busy={busy}
              onToggle={(e, next) => void handleTogglePlugin(e, next)}
            />
          ))}
        </div>
      )}
    </div>
  );

  if (embedded) {
    return (
      <SettingsSectionBlock title={t("settings.extensions.title")}>
        {body}
      </SettingsSectionBlock>
    );
  }

  return (
    <SettingsPageShell title={t("settings.extensions.title")}>
      {body}
    </SettingsPageShell>
  );
}
