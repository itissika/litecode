import { createPortal } from "react-dom";
import {
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import { useTranslation } from "react-i18next";
import { Plus, Trash } from "@phosphor-icons/react";

import {
  CUSTOM_PROVIDER_PREFIX,
  SettingsApiError,
  type CatalogProviderDto,
  type CustomModelInput,
  type CustomProviderInput,
  type CustomProviderUpdate,
  type EndpointType,
} from "../../../api/settings";
import { Select } from "../../../components/ui/Select";
import { Switch } from "../../../components/ui/Switch";
import { usePortalTarget } from "../../../components/ui/usePortalTarget";
import { useSettingsStore } from "../../../stores/settingsStore";
import { FieldLabel, TextInput } from "./shared";

interface ModelDraft {
  key: number;
  id: string;
  contextWindow: string;
  maxOutput: string;
  reasoning: boolean;
  low: string;
  medium: string;
  high: string;
}

const ID_SUFFIX = /^[a-z0-9][a-z0-9_-]*$/;
const FORBIDDEN_PATH_SUFFIXES = ["/responses", "/chat/completions", "/messages"];

function slug(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

function newModel(key: number): ModelDraft {
  return {
    key,
    id: "",
    contextWindow: "128000",
    maxOutput: "8192",
    reasoning: false,
    low: "low",
    medium: "medium",
    high: "high",
  };
}

function draftsFromProvider(provider?: CatalogProviderDto): ModelDraft[] {
  if (!provider || provider.models.length === 0) return [newModel(0)];
  return provider.models.map((model, index) => ({
    key: index,
    id: model.id,
    contextWindow: String(model.context_window),
    maxOutput: String(model.max_output ?? 8192),
    reasoning: model.reasoning != null,
    low: model.reasoning?.low ?? "low",
    medium: model.reasoning?.medium ?? "medium",
    high: model.reasoning?.high ?? "high",
  }));
}

function positiveInt(value: string): number | null {
  const n = Number(value.trim());
  return Number.isInteger(n) && n > 0 ? n : null;
}

function checkEndpoint(value: string): "endpoint" | "endpointBase" | null {
  try {
    const url = new URL(value.trim());
    if (url.protocol !== "https:" || url.hostname === "") return "endpoint";
    if (url.search || url.hash) return "endpointBase";
    const path = url.pathname.replace(/\/+$/, "");
    if (FORBIDDEN_PATH_SUFFIXES.some((suffix) => path.endsWith(suffix))) {
      return "endpointBase";
    }
    return null;
  } catch {
    return "endpoint";
  }
}

type ValidatedForm =
  | { kind: "add"; input: CustomProviderInput }
  | { kind: "edit"; providerId: string; input: CustomProviderUpdate };

/** Form for adding or editing one custom provider; the backend has the final word. */
export function CustomProviderDialog({
  existingIds,
  editing,
  onClose,
}: {
  existingIds: readonly string[];
  editing?: CatalogProviderDto;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const addCustomProvider = useSettingsStore((s) => s.addCustomProvider);
  const updateCustomProvider = useSettingsStore((s) => s.updateCustomProvider);
  const { anchorRef, target } = usePortalTarget<HTMLSpanElement>();
  const panelRef = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const fieldId = useId();

  const initialModels = useRef<ModelDraft[]>(draftsFromProvider(editing));
  const [name, setName] = useState(editing?.name ?? "");
  const [suffix, setSuffix] = useState(
    editing ? editing.id.slice(CUSTOM_PROVIDER_PREFIX.length) : "",
  );
  const [suffixEdited, setSuffixEdited] = useState(Boolean(editing));
  const [endpoint, setEndpoint] = useState(editing?.endpoint ?? "");
  const [endpointType, setEndpointType] = useState<EndpointType>(
    editing?.endpoint_type ?? "chat_completions",
  );
  const [apiKey, setApiKey] = useState("");
  const nextKey = useRef(initialModels.current.length);
  const [models, setModels] = useState<ModelDraft[]>(initialModels.current);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const isEditing = Boolean(editing);
  const idSuffix = suffixEdited ? suffix : slug(name);

  useLayoutEffect(() => {
    if (!target) return;
    panelRef.current?.querySelector<HTMLElement>("input")?.focus();
  }, [target]);

  const patchModel = (key: number, patch: Partial<ModelDraft>) =>
    setModels((prev) => prev.map((m) => (m.key === key ? { ...m, ...patch } : m)));

  const validate = (): ValidatedForm | string => {
    if (!name.trim()) return t("settings.customProvider.errors.name");
    if (!isEditing) {
      if (!ID_SUFFIX.test(idSuffix)) return t("settings.customProvider.errors.id");
      if (existingIds.includes(CUSTOM_PROVIDER_PREFIX + idSuffix)) {
        return t("settings.customProvider.errors.idTaken", {
          id: CUSTOM_PROVIDER_PREFIX + idSuffix,
        });
      }
    }
    const endpointIssue = checkEndpoint(endpoint);
    if (endpointIssue) return t(`settings.customProvider.errors.${endpointIssue}`);
    if (!isEditing && !apiKey.trim()) return t("settings.customProvider.errors.apiKey");
    if (models.length === 0) return t("settings.customProvider.errors.noModels");
    const seen = new Set<string>();
    const out: CustomModelInput[] = [];
    for (const model of models) {
      const id = model.id.trim();
      if (!id) return t("settings.customProvider.errors.modelId");
      if (seen.has(id)) return t("settings.customProvider.errors.modelDuplicate", { id });
      seen.add(id);
      const contextWindow = positiveInt(model.contextWindow);
      const maxOutput = positiveInt(model.maxOutput);
      if (contextWindow === null || maxOutput === null) {
        return t("settings.customProvider.errors.limits", { id });
      }
      if (maxOutput >= contextWindow) {
        return t("settings.customProvider.errors.outputLimit", { id });
      }
      if (
        model.reasoning &&
        ![model.low, model.medium, model.high].every((v) => v.trim())
      ) {
        return t("settings.customProvider.errors.reasoning", { id });
      }
      out.push({
        id,
        context_window: contextWindow,
        max_output: maxOutput,
        ...(model.reasoning
          ? {
              reasoning: {
                low: model.low.trim(),
                medium: model.medium.trim(),
                high: model.high.trim(),
              },
            }
          : {}),
      });
    }
    if (editing) {
      const trimmedKey = apiKey.trim();
      return {
        kind: "edit",
        providerId: editing.id,
        input: {
          name: name.trim(),
          endpoint: endpoint.trim(),
          endpoint_type: endpointType,
          ...(trimmedKey ? { api_key: trimmedKey } : {}),
          models: out,
        },
      };
    }
    return {
      kind: "add",
      input: {
        id_suffix: idSuffix,
        name: name.trim(),
        endpoint: endpoint.trim(),
        endpoint_type: endpointType,
        api_key: apiKey.trim(),
        models: out,
      },
    };
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    event.stopPropagation();
    if (saving) return;
    const validated = validate();
    if (typeof validated === "string") {
      setError(validated);
      return;
    }
    setError(null);
    setSaving(true);
    try {
      if (validated.kind === "edit") {
        await updateCustomProvider(validated.providerId, validated.input);
      } else {
        await addCustomProvider(validated.input);
      }
      onClose();
    } catch (reason) {
      const message =
        reason instanceof SettingsApiError && reason.isTurnBlocked
          ? t("settings.toasts.cannotSaveWhileTurn")
          : reason instanceof Error
            ? reason.message
            : String(reason);
      setError(message);
      setSaving(false);
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Escape" || saving) return;
    // An open dropdown owns Escape.
    const doc = panelRef.current?.ownerDocument ?? document;
    if (doc.querySelector("[data-dropdown-panel]")) return;
    event.preventDefault();
    onClose();
  };

  const protocolOptions: { value: EndpointType; label: string }[] = [
    { value: "chat_completions", label: "OpenAI Chat Completions" },
    { value: "responses", label: "OpenAI Responses" },
    { value: "messages", label: "Anthropic Messages" },
  ];

  const keyPlaceholder = editing
    ? editing.masked_api_key
      ? t("settings.customProvider.keepApiKey", { key: editing.masked_api_key })
      : t("settings.customProvider.keepApiKeyEmpty")
    : undefined;

  return (
    <>
      <span ref={anchorRef} hidden aria-hidden />
      {target
        ? createPortal(
            <div
              data-litecode-overlay="custom-provider-dialog"
              className="fixed inset-0 z-(--_dk-z-dialog) flex items-center justify-center bg-(--_dk-root)/60 p-4"
              onMouseDown={(event) => {
                if (event.target === event.currentTarget && !saving) onClose();
              }}
            >
              <div
                ref={panelRef}
                role="dialog"
                aria-modal="true"
                aria-labelledby={titleId}
                onKeyDown={onKeyDown}
                className="flex max-h-[85vh] w-full max-w-2xl flex-col rounded-lg border border-(--_dk-line-visible) bg-(--_dk-overlay) text-(--_dk-text-secondary) shadow-(--_dk-elevation)"
              >
                <div className="border-b border-(--_dk-line) px-5 py-3">
                  <h2 id={titleId} className="settings-section-title">
                    {t(
                      isEditing
                        ? "settings.customProvider.editTitle"
                        : "settings.customProvider.title",
                    )}
                  </h2>
                </div>
                <form
                  onSubmit={submit}
                  noValidate
                  className="flex min-h-0 flex-1 flex-col"
                >
                  <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4">
                    {error ? (
                      <p
                        role="alert"
                        className="rounded-md border border-(--_dk-ix-danger-border) bg-(--_dk-ix-danger-bg) px-3 py-2 text-xs text-(--_dk-ix-danger-fg)"
                      >
                        {error}
                      </p>
                    ) : null}
                    <div className="grid grid-cols-2 gap-3">
                      <div>
                        <FieldLabel htmlFor={`${fieldId}-name`} required>
                          {t("settings.customProvider.name")}
                        </FieldLabel>
                        <TextInput
                          id={`${fieldId}-name`}
                          value={name}
                          maxLength={64}
                          onChange={(e) => setName(e.target.value)}
                        />
                      </div>
                      <div>
                        <FieldLabel htmlFor={`${fieldId}-id`} required={!isEditing}>
                          {t("settings.customProvider.id")}
                        </FieldLabel>
                        <div className="flex items-baseline gap-1">
                          <span className="text-sm text-(--_dk-text-disabled)">
                            {CUSTOM_PROVIDER_PREFIX}
                          </span>
                          <TextInput
                            id={`${fieldId}-id`}
                            value={idSuffix}
                            placeholder={isEditing ? undefined : "my-gateway"}
                            disabled={isEditing}
                            maxLength={48}
                            onChange={(e) => {
                              setSuffixEdited(true);
                              setSuffix(e.target.value);
                            }}
                          />
                        </div>
                      </div>
                      <div className="col-span-2">
                        <FieldLabel htmlFor={`${fieldId}-endpoint`} required>
                          {t("settings.customProvider.endpoint")}
                        </FieldLabel>
                        <TextInput
                          id={`${fieldId}-endpoint`}
                          value={endpoint}
                          placeholder="https://api.example.com/v1"
                          onChange={(e) => setEndpoint(e.target.value)}
                        />
                      </div>
                      <div>
                        <FieldLabel htmlFor={`${fieldId}-protocol`}>
                          {t("settings.customProvider.protocol")}
                        </FieldLabel>
                        <Select
                          id={`${fieldId}-protocol`}
                          value={endpointType}
                          onChange={(v) => setEndpointType(v as EndpointType)}
                          options={protocolOptions}
                        />
                      </div>
                      <div>
                        <FieldLabel htmlFor={`${fieldId}-key`} required={!isEditing}>
                          {t("settings.customProvider.apiKey")}
                        </FieldLabel>
                        <TextInput
                          id={`${fieldId}-key`}
                          type="password"
                          autoComplete="new-password"
                          placeholder={keyPlaceholder}
                          value={apiKey}
                          onChange={(e) => setApiKey(e.target.value)}
                        />
                      </div>
                    </div>

                    <section className="space-y-2">
                      <h3 className="text-sm font-medium text-(--_dk-text-secondary)">
                        {t("settings.customProvider.models")}
                      </h3>
                      {models.map((model, index) => (
                        <div
                          key={model.key}
                          data-testid="custom-model-row"
                          className="settings-card space-y-2 p-3"
                        >
                          <div className="flex items-end gap-3">
                            <div className="min-w-0 flex-[2]">
                              <FieldLabel required>
                                {t("settings.customProvider.modelId")}
                              </FieldLabel>
                              <TextInput
                                value={model.id}
                                aria-label={t("settings.customProvider.modelIdN", { n: index + 1 })}
                                onChange={(e) => patchModel(model.key, { id: e.target.value })}
                              />
                            </div>
                            <div className="min-w-0 flex-1">
                              <FieldLabel>{t("settings.customProvider.contextWindow")}</FieldLabel>
                              <TextInput
                                inputMode="numeric"
                                value={model.contextWindow}
                                aria-label={t("settings.customProvider.contextWindowN", { n: index + 1 })}
                                onChange={(e) =>
                                  patchModel(model.key, { contextWindow: e.target.value })
                                }
                              />
                            </div>
                            <div className="min-w-0 flex-1">
                              <FieldLabel>{t("settings.customProvider.maxOutput")}</FieldLabel>
                              <TextInput
                                inputMode="numeric"
                                value={model.maxOutput}
                                aria-label={t("settings.customProvider.maxOutputN", { n: index + 1 })}
                                onChange={(e) =>
                                  patchModel(model.key, { maxOutput: e.target.value })
                                }
                              />
                            </div>
                            <button
                              type="button"
                              className="btn-ghost btn-icon shrink-0"
                              disabled={models.length === 1}
                              aria-label={t("settings.customProvider.removeModel", { n: index + 1 })}
                              title={t("settings.customProvider.removeModel", { n: index + 1 })}
                              onClick={() =>
                                setModels((prev) => prev.filter((m) => m.key !== model.key))
                              }
                            >
                              <Trash size={14} />
                            </button>
                          </div>
                          <div className="flex items-center gap-2 text-xs">
                            <Switch
                              checked={model.reasoning}
                              aria-label={t("settings.customProvider.reasoningN", { n: index + 1 })}
                              onChange={(reasoning) => patchModel(model.key, { reasoning })}
                            />
                            <span>{t("settings.customProvider.reasoning")}</span>
                          </div>
                          {model.reasoning ? (
                            <div className="grid grid-cols-3 gap-3">
                              {(["low", "medium", "high"] as const).map((tier) => (
                                <div key={tier}>
                                  <FieldLabel>{t(`settings.customProvider.tier.${tier}`)}</FieldLabel>
                                  <TextInput
                                    value={model[tier]}
                                    aria-label={`${t(`settings.customProvider.tier.${tier}`)} ${index + 1}`}
                                    onChange={(e) =>
                                      patchModel(model.key, { [tier]: e.target.value })
                                    }
                                  />
                                </div>
                              ))}
                            </div>
                          ) : null}
                        </div>
                      ))}
                      <button
                        type="button"
                        className="btn btn-sm btn-ghost"
                        onClick={() => {
                          const key = nextKey.current++;
                          setModels((prev) => [...prev, newModel(key)]);
                        }}
                      >
                        <Plus size={14} />
                        {t("settings.customProvider.addModel")}
                      </button>
                    </section>
                  </div>
                  <div className="flex justify-end gap-2 border-t border-(--_dk-line) px-5 py-3">
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      onClick={onClose}
                      disabled={saving}
                    >
                      {t("common.cancel")}
                    </button>
                    <button type="submit" className="btn btn-sm btn-primary" disabled={saving}>
                      {t(
                        isEditing
                          ? "settings.customProvider.save"
                          : "settings.customProvider.submit",
                      )}
                    </button>
                  </div>
                </form>
              </div>
            </div>,
            target,
          )
        : null}
    </>
  );
}
