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
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  fetchLayer,
  setLayerPluginEnabled,
  type LayerExtensionGroup,
  type LayerExtensionItem,
  type LayerResponse,
  type LayerSource,
} from "../../../api/settings";
import { Switch } from "../../../components/ui/Switch";
import { useSessionStore } from "../../../stores/sessionStore";
import { useSettingsStore } from "../../../stores/settingsStore";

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
      return <PlugsConnected size={14} className="shrink-0 text-sky-400" aria-hidden />;
    case "app":
      return <AppWindow size={14} className="shrink-0 text-emerald-400" aria-hidden />;
    case "rule":
      return <Scroll size={14} className="shrink-0 text-amber-400" aria-hidden />;
    case "skill":
      return <Sparkle size={14} className="shrink-0 text-violet-400" aria-hidden />;
  }
}

function ExtensionItemCard({ item }: { item: LayerExtensionItem }) {
  const [open, setOpen] = useState(false);

  return (
    <div className="rounded-md border border-(--_dk-border) bg-(--_dk-bg-surface)/50">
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
      </button>
      {open ? (
        <div className="border-t border-(--_dk-border) px-3 py-2.5 space-y-1.5">
          <pre className="max-h-72 overflow-auto rounded bg-(--_dk-bg-panel) p-2.5 font-mono text-[11px] leading-relaxed text-(--_dk-text-secondary) whitespace-pre-wrap break-words">
            {item.config || "(empty)"}
          </pre>
          <p className="truncate font-mono text-[10px] text-(--_dk-text-disabled)" title={item.path}>
            {item.path}
          </p>
        </div>
      ) : null}
    </div>
  );
}

function ExtensionCard({
  ext,
  scope,
  busy,
  onToggle,
}: {
  ext: LayerExtensionGroup;
  scope: "global" | "workspace";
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
          <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-(--_dk-border) bg-(--_dk-bg-surface) text-(--_dk-text-secondary)">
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
        <div className="space-y-2.5 border-t border-(--_dk-border) px-3 py-2.5">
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
                <ExtensionItemCard key={`${item.kind}:${item.id}:${item.path}`} item={item} />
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
  const revision = useSettingsStore((s) => s.revision);
  const [layer, setLayer] = useState<LayerResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    setError(null);
    try {
      const data = await fetchLayer(scope === "workspace" ? workspaceId : undefined);
      setLayer(data);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }, [scope, workspaceId]);

  useEffect(() => {
    void load();
  }, [load, revision]);

  const handleTogglePlugin = async (ext: LayerExtensionGroup, next: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await setLayerPluginEnabled(
        ext.id,
        next,
        scope === "workspace" ? workspaceId : undefined,
      );
      await load();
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
            ? t("settings.extensions.subtitleWorkspace")
            : t("settings.extensions.subtitleGlobal")}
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

      {layer && layer.errors.length > 0 ? (
        <div
          className="settings-card space-y-1 border-(--_dk-red-500) p-3"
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
      <section className="space-y-2">
        <h3 className="text-sm font-medium text-(--_dk-text-primary)">
          {t("settings.nav.extensions")}
        </h3>
        {body}
      </section>
    );
  }

  return (
    <section className="space-y-4">
      <h2 className="text-sm font-semibold text-(--_dk-text-primary)">
        {t("settings.nav.extensions")}
      </h2>
      {body}
    </section>
  );
}
