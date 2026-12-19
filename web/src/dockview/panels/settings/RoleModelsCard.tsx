import { ArrowCounterClockwise, Info } from "@phosphor-icons/react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import type { LayerAgentInfo } from "../../../api/settings";
import type { ModelInfo } from "../../../api/types";
import { BuiltinAgentIcon } from "../../../components/agent/BuiltinAgentIcon";
import { ModelSwitcher } from "../../../components/ModelSwitcher";
import { useSettingsStore } from "../../../stores/settingsStore";

interface RoleModelsCardProps {
  scope: "global" | "workspace";
  workspaceId?: string | null;
}

function displayAgentName(id: string): string {
  if (!id) return id;
  return id.charAt(0).toUpperCase() + id.slice(1);
}

export function RoleModelsCard({ scope, workspaceId }: RoleModelsCardProps) {
  const { t } = useTranslation();
  const wsScope = scope === "workspace" ? (workspaceId ?? undefined) : undefined;
  const llm = useSettingsStore((s) => s.llm);
  const layer = useSettingsStore((s) =>
    wsScope ? (s.byWorkspace[wsScope]?.layer ?? null) : s.layer,
  );
  const loadLayer = useSettingsStore((s) => s.loadLayer);
  const saveLayerModels = useSettingsStore((s) => s.saveLayerModels);
  const [savingId, setSavingId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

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

  const activeModels = useMemo<ModelInfo[] | undefined>(() => {
    if (!llm) return undefined;
    return llm.active_models.map((m) => ({
      id: m.ref,
      provider_id: m.provider_id,
      provider_name: m.provider_name || m.provider_id,
      api_model_id: m.id,
      label: m.label,
      context_window: m.context_window,
      modalities: m.modalities,
    }));
  }, [llm]);

  const saveModel = async (agentId: string, modelRef: string) => {
    if (!layer) return;
    setSavingId(agentId);
    setError(null);
    try {
      const next: Record<string, string> = { ...layer.models };
      const trimmed = modelRef.trim();
      if (trimmed) next[agentId] = trimmed;
      else delete next[agentId];
      await saveLayerModels(next, wsScope);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setSavingId(null);
    }
  };

  const agents: LayerAgentInfo[] = layer?.agents ?? [];

  return (
    <div className="space-y-2.5">
      <div className="flex items-center justify-between gap-2">
        <div>
          <h4 className="text-xs font-medium text-(--_dk-text-primary)">
            {t("settings.extensions.roleModelsTitle")}
          </h4>
          <p className="text-[11px] text-(--_dk-text-muted)">
            {scope === "workspace"
              ? t("settings.extensions.roleModelsHintWorkspace")
              : t("settings.extensions.roleModelsHintGlobal")}
          </p>
        </div>
      </div>

      {error ? (
        <p className="text-xs text-(--_dk-red-500)" role="alert">
          {error}
        </p>
      ) : null}

      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
        {agents.map((agent) => {
          const isOverridden = scope === "workspace" && Boolean(agent.model_ref);
          const roleLabel =
            agent.role === "primary"
              ? t("settings.extensions.rolePrimary")
              : t("settings.extensions.roleSubagent");
          return (
            <div
              key={agent.id}
              className="settings-card flex items-center gap-3 px-3 py-2.5"
            >
              <BuiltinAgentIcon id={agent.id} />
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <div className="flex items-center justify-between gap-1.5">
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span className="truncate text-xs font-medium text-(--_dk-text-primary)">
                      {displayAgentName(agent.id)}
                    </span>
                    <span className="tag tag-neutral tag-sm tag-soft shrink-0">
                      {roleLabel}
                    </span>
                    {agent.description ? (
                      <span
                        className="group relative inline-flex shrink-0 items-center text-(--_dk-text-disabled) hover:text-(--_dk-text-secondary)"
                        title={agent.description}
                        tabIndex={0}
                        aria-label={agent.description}
                      >
                        <Info size={13} aria-hidden />
                        <span
                          role="tooltip"
                          className="pointer-events-none invisible absolute bottom-full left-1/2 z-50 mb-1.5 w-56 -translate-x-1/2 rounded-md border border-(--_dk-line-visible) bg-(--_dk-overlay) px-2.5 py-1.5 text-[11px] leading-snug text-(--_dk-text-secondary) opacity-0 shadow-lg transition-opacity duration-150 group-hover:visible group-hover:opacity-100 group-focus:visible group-focus:opacity-100"
                        >
                          {agent.description}
                        </span>
                      </span>
                    ) : null}
                  </div>
                  {isOverridden ? (
                    <button
                      type="button"
                      className="btn-ghost p-1 text-(--_dk-text-muted) hover:text-(--_dk-text-primary)"
                      title={t("settings.extensions.resetToGlobal")}
                      aria-label={t("settings.extensions.resetToGlobal")}
                      disabled={savingId === agent.id}
                      onClick={() => void saveModel(agent.id, "")}
                    >
                      <ArrowCounterClockwise size={12} />
                    </button>
                  ) : null}
                </div>
                <div className="flex min-w-0 items-center gap-1.5">
                  <div className="min-w-0 flex-1">
                    <ModelSwitcher
                      variant="field"
                      modelId={agent.effective_model_ref || null}
                      models={activeModels}
                      disabled={savingId === agent.id}
                      onChange={(nextModel) => void saveModel(agent.id, nextModel)}
                    />
                  </div>
                  {agent.inherited ? (
                    <span className="shrink-0 text-[10px] text-(--_dk-text-disabled)">
                      {t("settings.extensions.inherited")}
                    </span>
                  ) : null}
                </div>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
