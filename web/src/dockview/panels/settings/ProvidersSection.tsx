import { useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { PencilSimple, Plus, Trash, X } from "@phosphor-icons/react";

import { type CatalogProviderDto } from "../../../api/settings";
import { useConfirmDialog } from "../../../components/ui/useConfirmDialog";
import { useSettingsStore } from "../../../stores/settingsStore";
import { ProviderLogo } from "../../../components/ProviderLogos";
import { SettingsPageShell, TextInput, useSettingsSaveBlocked } from "./shared";
import {
  isPersistBusy,
  useDocPersist,
  useSettingsPersist,
  type SerializeResult,
} from "./persist";
import { CustomProviderDialog } from "./CustomProviderDialog";
import { partitionProviders } from "./providerBilling";

/** One key field; clear-key sits in the field, edit/delete only on custom cards. */
function ProviderCard({
  provider,
  draftKey,
  saveBlocked,
  removeDisabled,
  onKeyChange,
  onRemoveKey,
  onEditProvider,
  onDeleteProvider,
}: {
  provider: CatalogProviderDto;
  draftKey: string;
  saveBlocked: boolean;
  removeDisabled: boolean;
  onKeyChange: (key: string) => void;
  onRemoveKey: () => void;
  onEditProvider?: () => void;
  onDeleteProvider?: () => void;
}) {
  const { t } = useTranslation();
  const clearLabel = t("settings.providers.clearKey", { name: provider.name });
  const editLabel = t("settings.providers.editProvider", { name: provider.name });
  const deleteLabel = t("settings.providers.deleteProvider", { name: provider.name });
  return (
    <div
      className="settings-provider-card"
      data-configured={provider.configured ? "true" : "false"}
    >
      <div className="flex min-w-0 items-center gap-1.5">
        <ProviderLogo providerId={provider.id} />
        <span className="truncate text-dk-lg text-(--_dk-text-primary)">
          {provider.name}
        </span>
        {onEditProvider || onDeleteProvider ? (
          <div className="ml-auto flex shrink-0 items-center gap-0.5">
            {onEditProvider ? (
              <button
                type="button"
                className="btn-ghost btn-icon shrink-0"
                disabled={removeDisabled}
                onClick={onEditProvider}
                aria-label={editLabel}
                title={editLabel}
              >
                <PencilSimple size={15} />
              </button>
            ) : null}
            {onDeleteProvider ? (
              <button
                type="button"
                className="btn-danger btn-icon shrink-0"
                disabled={removeDisabled}
                onClick={onDeleteProvider}
                aria-label={deleteLabel}
                title={deleteLabel}
              >
                <Trash size={16} />
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
      {provider.source === "custom" && provider.endpoint ? (
        <span
          className="truncate text-xs text-(--_dk-text-disabled)"
          title={provider.endpoint}
        >
          {provider.endpoint}
        </span>
      ) : null}
      <div className="relative">
        <TextInput
          type="password"
          value={draftKey}
          onChange={(e) => onKeyChange(e.target.value)}
          placeholder={
            provider.masked_api_key
              ? t("settings.providers.currentKey", { key: provider.masked_api_key })
              : t("settings.providers.emptyKey")
          }
          disabled={saveBlocked}
          autoComplete="new-password"
          aria-label={t("settings.providers.apiKey", { name: provider.name })}
          className={provider.configured ? "pr-7" : ""}
        />
        {provider.configured ? (
          <button
            type="button"
            className="btn-ghost btn-icon absolute top-1/2 right-0 -translate-y-1/2"
            disabled={removeDisabled}
            onClick={onRemoveKey}
            aria-label={clearLabel}
            title={clearLabel}
          >
            <X size={14} />
          </button>
        ) : null}
      </div>
    </div>
  );
}

/**
 * Provider page: credentials only, every catalog provider always listed.
 *
 * Models are not shown here — they belong to the Models page, which reads the
 * same document.
 */
export function ProvidersSection() {
  const { t } = useTranslation();
  const llm = useSettingsStore((s) => s.llm);
  const saveProviderKey = useSettingsStore((s) => s.saveProviderKey);
  const removeProviderKey = useSettingsStore((s) => s.removeProviderKey);
  const removeCustomProvider = useSettingsStore((s) => s.removeCustomProvider);
  const { confirm, dialog: confirmDialog } = useConfirmDialog();
  const [customDialog, setCustomDialog] = useState<
    null | { kind: "add" } | { kind: "edit"; provider: CatalogProviderDto }
  >(null);
  const saveBlocked = useSettingsSaveBlocked();
  const { persistStatus, setPersistStatus } = useDocPersist("llm");

  /** provider id → key typed in the field but not yet stored. */
  const [draftKeys, setDraftKeys] = useState<Record<string, string>>({});
  /** Bumped by every removal; part of the autosave fingerprint. */
  const keyEpochRef = useRef(0);
  const [removingId, setRemovingId] = useState<string | null>(null);
  const removeDisabled =
    saveBlocked || isPersistBusy(persistStatus) || removingId !== null;

  // `visible: false` is the catalog's way of saying "not offered in the UI", so
  // the page lists exactly the providers the user may hold a key for.
  const providers = useMemo(
    () => (llm?.providers ?? []).filter((provider) => provider.visible),
    [llm],
  );

  // Clearing a field never deletes a stored key.
  useSettingsPersist(draftKeys, {
    debounceMs: 400,
    setStatus: setPersistStatus,
    // Re-typing a removed key must not look unchanged.
    fingerprint: (keys: Record<string, string>) =>
      `${keyEpochRef.current}:${JSON.stringify(keys)}`,
    serialize: (keys): SerializeResult<Record<string, string>> => {
      const payload: Record<string, string> = {};
      for (const provider of providers) {
        const key = (keys[provider.id] ?? "").trim();
        if (key) payload[provider.id] = key;
      }
      if (Object.keys(payload).length === 0) return { skip: "unchanged" };
      return { ok: payload };
    },
    commit: async (payload) => {
      for (const [id, key] of Object.entries(payload)) {
        await saveProviderKey(id, key);
        // Stored now: drop the plaintext from local state so the field falls
        // back to the masked echo of the credential the server just accepted.
        setDraftKeys((prev) => {
          if (!(id in prev)) return prev;
          const next = { ...prev };
          delete next[id];
          return next;
        });
      }
    },
    revert: () => {
      // Keep what was typed — the store already toasted the reason.
    },
  });

  const removeKey = async (providerId: string) => {
    keyEpochRef.current += 1;
    // Drop a stale draft, or the next save re-stores it.
    setDraftKeys((prev) => {
      if (!(providerId in prev)) return prev;
      const next = { ...prev };
      delete next[providerId];
      return next;
    });
    setRemovingId(providerId);
    try {
      await removeProviderKey(providerId);
    } catch {
      // The store already toasted the reason.
    } finally {
      setRemovingId(null);
    }
  };

  const deleteProvider = async (provider: CatalogProviderDto) => {
    const ok = await confirm({
      title: t("settings.providers.deleteProviderTitle", { name: provider.name }),
      body: t("settings.providers.deleteProviderBody"),
      confirmLabel: t("common.delete"),
      cancelLabel: t("common.cancel"),
      danger: true,
    });
    if (!ok) return;
    keyEpochRef.current += 1;
    setDraftKeys((prev) => {
      if (!(provider.id in prev)) return prev;
      const next = { ...prev };
      delete next[provider.id];
      return next;
    });
    setRemovingId(provider.id);
    try {
      await removeCustomProvider(provider.id);
    } catch {
      // The store already toasted the reason.
    } finally {
      setRemovingId(null);
    }
  };

  const { plan, api, custom } = useMemo(
    () => partitionProviders(providers),
    [providers],
  );
  const customError = llm?.custom_catalog?.error ?? null;

  const renderGrid = (
    group: CatalogProviderDto[],
    label: string,
    groupKey: "plan" | "api" | "custom",
  ) => {
    if (group.length === 0 && groupKey !== "custom") return null;
    const headingId = `providers-group-${groupKey}`;
    return (
      <section
        key={label}
        aria-labelledby={headingId}
        className="flex flex-col gap-3"
        data-testid={headingId}
      >
        <h3
          id={headingId}
          className="text-sm font-medium text-(--_dk-text-secondary)"
        >
          {label}
        </h3>
        <div className="grid grid-cols-2 gap-4">
          {group.map((provider) => (
            <ProviderCard
              key={provider.id}
              provider={provider}
              draftKey={draftKeys[provider.id] ?? ""}
              saveBlocked={saveBlocked}
              removeDisabled={removeDisabled}
              onKeyChange={(key) =>
                setDraftKeys((prev) => ({ ...prev, [provider.id]: key }))
              }
              onRemoveKey={() => void removeKey(provider.id)}
              onEditProvider={
                provider.source === "custom"
                  ? () => setCustomDialog({ kind: "edit", provider })
                  : undefined
              }
              onDeleteProvider={
                provider.source === "custom"
                  ? () => void deleteProvider(provider)
                  : undefined
              }
            />
          ))}
          {groupKey === "custom" ? (
            <button
              type="button"
              className="settings-provider-card items-start text-left text-(--_dk-text-muted) hover:text-(--_dk-text-primary)"
              disabled={saveBlocked}
              onClick={() => setCustomDialog({ kind: "add" })}
            >
              <span className="flex items-center gap-1.5 text-dk-lg">
                <Plus size={14} />
                {t("settings.providers.addCustom")}
              </span>
              <span className="text-xs text-(--_dk-text-disabled)">
                {t("settings.providers.addCustomHint")}
              </span>
            </button>
          ) : null}
        </div>
      </section>
    );
  };

  return (
    <SettingsPageShell title={t("settings.providers.title")}>
      <div className="settings-content-indent flex flex-col gap-6">
        {providers.length === 0 ? (
          <p className="text-sm text-(--_dk-text-disabled)">
            {t("settings.providers.empty")}
          </p>
        ) : (
          <>
            {renderGrid(plan, t("settings.providers.plan"), "plan")}
            {renderGrid(api, t("settings.providers.api"), "api")}
          </>
        )}
        {customError ? (
          <p
            role="alert"
            className="rounded-md border border-(--_dk-ix-danger-border) bg-(--_dk-ix-danger-bg) px-3 py-2 text-xs whitespace-pre-wrap text-(--_dk-ix-danger-fg)"
          >
            {t("settings.providers.customLoadError", {
              path: llm?.custom_catalog.path ?? "",
              error: customError,
            })}
          </p>
        ) : null}
        {renderGrid(custom, t("settings.providers.custom"), "custom")}
      </div>
      {customDialog ? (
        <CustomProviderDialog
          existingIds={(llm?.providers ?? []).map((p) => p.id)}
          editing={customDialog.kind === "edit" ? customDialog.provider : undefined}
          onClose={() => setCustomDialog(null)}
        />
      ) : null}
      {confirmDialog}
    </SettingsPageShell>
  );
}
