import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Plus, Trash } from "@phosphor-icons/react";

import { FoldCard } from "../../../components/FoldCard";
import { SettingsPageShell, SettingsSectionBlock } from "./shared";

interface DefinitionListEditorProps<T> {
  title: string;
  /** Label of the "+" button, e.g. "New MCP server". */
  newLabel: string;
  /** Page-level sentence explaining which layer this list writes. */
  hint: ReactNode;
  items: readonly T[];
  itemId: (item: T) => string;
  /** Muted right-hand summary on each row (command, status …). */
  itemSummary: (item: T) => ReactNode;
  /** Disables Create / New / Delete (save blocked or persist busy). */
  actionsDisabled: boolean;
  embedded?: boolean;
  isNew: boolean;
  selectedId: string | null;
  onCreate: () => void;
  onStartCreate: () => void;
  onCancelNew: () => void;
  onOpen: (id: string) => void;
  onClose: () => void;
  onDelete: (id: string) => void;
  /** Form shown inside the open (or new) definition card. */
  editorForm: ReactNode;
}

/**
 * One scope's definition list with a JSON editor card. The page decides the
 * scope (global or one workspace); this only owns rows and the open draft, so
 * there is no scope switcher to keep in sync.
 */
export function DefinitionListEditor<T>({
  title,
  newLabel,
  hint,
  items,
  itemId,
  itemSummary,
  actionsDisabled,
  embedded = false,
  isNew,
  selectedId,
  onCreate,
  onStartCreate,
  onCancelNew,
  onOpen,
  onClose,
  onDelete,
  editorForm,
}: DefinitionListEditorProps<T>) {
  const { t } = useTranslation();

  const content = (
    <div className="space-y-4">
      {hint}
      <div className="space-y-2">
        {items.length === 0 && !isNew ? (
          <p className="px-2 py-3 text-xs text-(--_dk-text-muted)">
            {t("common.none")}
          </p>
        ) : null}
        {items.map((item) => {
          const id = itemId(item);
          const selected = !isNew && selectedId === id;
          return (
            <FoldCard
              key={id}
              open={selected}
              onToggle={(open) => {
                if (open) onOpen(id);
                else if (selectedId === id) onClose();
              }}
              label={
                <span className="flex flex-1 items-center justify-between gap-2">
                  <span className="font-mono text-sm text-(--_dk-text-secondary)">
                    {id}
                  </span>
                  <span className="flex items-center gap-2">
                    <span className="truncate text-xs text-(--_dk-text-muted)">
                      {itemSummary(item)}
                    </span>
                    <button
                      type="button"
                      className="btn-danger btn-icon"
                      disabled={actionsDisabled}
                      onClick={(e) => {
                        e.stopPropagation();
                        onDelete(id);
                      }}
                      onKeyDown={(e) => e.stopPropagation()}
                      aria-label={t("common.deleteNamed", { id })}
                      title={t("common.deleteNamed", { id })}
                    >
                      <Trash size={16} />
                    </button>
                  </span>
                </span>
              }
              className="settings-foldcard"
            >
              {selected ? editorForm : null}
            </FoldCard>
          );
        })}
        {isNew ? (
          <FoldCard
            key="__new"
            open
            onToggle={(open) => {
              if (!open) onCancelNew();
            }}
            label={
              <span className="font-mono text-sm text-(--_dk-text-secondary)">
                {t("common.newParen")}
              </span>
            }
            className="settings-foldcard"
          >
            {editorForm}
          </FoldCard>
        ) : null}
      </div>
    </div>
  );

  const actions = (
    <>
      {isNew ? (
        <button
          type="button"
          className="btn-primary btn-sm"
          disabled={actionsDisabled}
          onClick={onCreate}
        >
          {t("common.create")}
        </button>
      ) : null}
      <button
        type="button"
        className="btn btn-icon"
        disabled={actionsDisabled}
        aria-label={newLabel}
        title={newLabel}
        onClick={onStartCreate}
      >
        <Plus size={16} />
      </button>
    </>
  );

  if (embedded) {
    return (
      <SettingsSectionBlock title={title} docs={["mcp"]} actions={actions}>
        {content}
      </SettingsSectionBlock>
    );
  }
  return (
    <SettingsPageShell title={title} actions={actions}>
      {content}
    </SettingsPageShell>
  );
}
