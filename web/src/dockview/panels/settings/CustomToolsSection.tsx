import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Plus, Trash } from "@phosphor-icons/react";

import type { CustomSuiteDefinition, CustomToolDefinition } from "../../../api/settings";
import { FoldCard } from "../../../components/FoldCard";
import { Dropdown, dropdownItemClass } from "../../../components/ui/Dropdown";
import { useSettingsStore } from "../../../stores/settingsStore";
import { parseCustomToolJson } from "./jsonDefinitions";
import {
  flushRegisteredSettings,
  isPersistBusy,
  shouldHydrateDraftFromStore,
  useDocPersist,
  useSettingsPersist,
} from "./persist";
import {
  FieldLabel,
  SettingsPageShell,
  SettingsSectionBlock,
  TextArea,
  useSettingsSaveBlocked,
} from "./shared";
import { readScopeCustomTools, scopeId, useScopeData, type ScopeProps } from "./scope";

const EMPTY_CUSTOM_JSON = `{
  "name": "echo_py",
  "description": "Shown to the model when selecting tools",
  "command": "python",
  "args": ["examples/tools/echo_py.py"],
  "timeout": 120,
  "schema": {
    "type": "object",
    "properties": {
      "message": { "type": "string", "description": "Text to echo" }
    },
    "required": ["message"]
  }
}`;

function prettyTool(def: CustomToolDefinition): string {
  const body: Record<string, unknown> = {
    name: def.name,
    description: def.description ?? "",
    command: def.command,
    args: def.args ?? [],
    timeout: def.timeout ?? 120,
    schema: {
      type: def.schema?.type ?? "object",
      properties: def.schema?.properties ?? {},
      required: def.schema?.required ?? [],
    },
  };
  if (def.suite) body.suite = def.suite;
  if (def.rules && def.rules.length > 0) body.rules = def.rules;
  return JSON.stringify(body, null, 2);
}

function prettySuite(def: CustomSuiteDefinition): string {
  const body: Record<string, unknown> = {
    label: def.label ?? "",
    rules: def.rules ?? [],
  };
  return JSON.stringify(body, null, 2);
}

const EMPTY_SUITE_JSON = `{
  "label": "Deck",
  "rules": []
}`;

function parseSuiteJson(text: string): CustomSuiteDefinition {
  const parsed = JSON.parse(text) as Partial<CustomSuiteDefinition>;
  return {
    label: parsed.label ?? "",
    rules: Array.isArray(parsed.rules) ? parsed.rules : [],
  };
}

type SuitePayload = { id: string; def: CustomSuiteDefinition };

type Selection =
  | { kind: "tool"; id: string }
  | { kind: "new-tool" }
  | { kind: "suite"; id: string }
  | { kind: "new-suite" };

/**
 * Custom tools + suites of one layer. The page is the scope: the global page
 * edits the daemon document, a workspace page edits that workspace's
 * `.litecode/custom_tools.json`.
 */
export function CustomToolsSection(props: ScopeProps & { embedded?: boolean }) {
  const { t } = useTranslation();
  const workspaceId = scopeId(props);
  const data = useScopeData(props);
  const customTools = data.customTools;
  const saveBlocked = useSettingsSaveBlocked(workspaceId);
  const { persistStatus, setPersistStatus } = useDocPersist("customTools");
  const saveCustomTool = useSettingsStore((s) => s.saveCustomTool);
  const removeCustomTool = useSettingsStore((s) => s.removeCustomTool);
  const saveCustomSuite = useSettingsStore((s) => s.saveCustomSuite);
  const removeCustomSuite = useSettingsStore((s) => s.removeCustomSuite);

  const [selection, setSelection] = useState<Selection | null>(null);
  const [toolDraft, setToolDraft] = useState(EMPTY_CUSTOM_JSON);
  const [toolError, setToolError] = useState<string | null>(null);
  const [suiteDraftId, setSuiteDraftId] = useState("");
  const [suiteDraft, setSuiteDraft] = useState(EMPTY_SUITE_JSON);
  const [suiteError, setSuiteError] = useState<string | null>(null);

  const tools = customTools?.tools ?? [];
  const suites = data.suites;
  const diagnostics = customTools?.diagnostics ?? [];
  const codeRejections = customTools?.code_rejections ?? [];

  const editingToolId = selection?.kind === "tool" ? selection.id : null;
  const isNewTool = selection?.kind === "new-tool";
  const editingSuiteId = selection?.kind === "suite" ? selection.id : null;
  const isNewSuite = selection?.kind === "new-suite";
  const actionsDisabled = saveBlocked || isPersistBusy(persistStatus);

  useEffect(() => {
    if (!editingToolId) return;
    if (!shouldHydrateDraftFromStore(persistStatus)) return;
    const found = tools.find((tool) => tool.name === editingToolId);
    if (!found) return;
    setToolDraft(prettyTool(found));
    setToolError(null);
  }, [editingToolId, tools, persistStatus]);

  useSettingsPersist(toolDraft, {
    workspaceId,
    enabled: editingToolId !== null,
    debounceMs: 400,
    setStatus: setPersistStatus,
    serialize: (text) => parseCustomToolJson(text, editingToolId),
    commit: (payload) => {
      if (!editingToolId) return Promise.resolve();
      return saveCustomTool(payload.name, payload, workspaceId);
    },
    revert: () => {
      if (!editingToolId) return;
      const list = readScopeCustomTools(workspaceId)?.tools ?? [];
      const found = list.find((tool) => tool.name === editingToolId);
      if (found) setToolDraft(prettyTool(found));
    },
  });

  useEffect(() => {
    if (!editingSuiteId) return;
    if (!shouldHydrateDraftFromStore(persistStatus)) return;
    const suite = suites[editingSuiteId];
    if (!suite) return;
    setSuiteDraft(prettySuite(suite));
  }, [editingSuiteId, suites, persistStatus]);

  useSettingsPersist<string, SuitePayload>(suiteDraft, {
    workspaceId,
    enabled: editingSuiteId !== null,
    debounceMs: 400,
    setStatus: setPersistStatus,
    serialize: (text) => {
      if (!editingSuiteId) return { skip: "invalid" };
      try {
        return { ok: { id: editingSuiteId, def: parseSuiteJson(text) } };
      } catch {
        return { skip: "invalid" };
      }
    },
    commit: (payload) => {
      if (!editingSuiteId) return Promise.resolve();
      return saveCustomSuite(payload.id, payload.def, workspaceId);
    },
    revert: () => {
      if (!editingSuiteId) return;
      const list = readScopeCustomTools(workspaceId).suites[editingSuiteId];
      if (list) setSuiteDraft(prettySuite(list));
    },
  });

  const closeEditor = () => {
    void flushRegisteredSettings().then(() => setSelection(null));
  };

  const openTool = (id: string) => {
    void flushRegisteredSettings().then(() => {
      const list = readScopeCustomTools(workspaceId)?.tools ?? [];
      const found = list.find((tool) => tool.name === id);
      if (!found) return;
      setSelection({ kind: "tool", id });
      setToolDraft(prettyTool(found));
      setToolError(null);
    });
  };

  const startNewTool = () => {
    void flushRegisteredSettings().then(() => {
      setSelection({ kind: "new-tool" });
      setToolDraft(EMPTY_CUSTOM_JSON);
      setToolError(null);
    });
  };

  const onCreate = () => {
    if (selection?.kind !== "new-tool") return;
    setToolError(null);
    const parsed = parseCustomToolJson(toolDraft);
    if ("skip" in parsed) {
      setToolError(t("settings.customTools.jsonRequired"));
      return;
    }
    void (async () => {
      try {
        await saveCustomTool(parsed.ok.name, parsed.ok, workspaceId);
        setSelection({ kind: "tool", id: parsed.ok.name });
        setPersistStatus("saved");
      } catch {
        // toast already shown
      }
    })();
  };

  const deleteTool = (id: string) => {
    if (actionsDisabled) return;
    void (async () => {
      try {
        await removeCustomTool(id, workspaceId);
        setSelection((current) =>
          current?.kind === "tool" && current.id === id ? null : current,
        );
      } catch {
        // toast already shown
      }
    })();
  };

  const openSuite = (id: string) => {
    void flushRegisteredSettings().then(() => {
      const suite = readScopeCustomTools(workspaceId).suites[id];
      setSelection({ kind: "suite", id });
      setSuiteDraftId(id);
      setSuiteDraft(suite ? prettySuite(suite) : EMPTY_SUITE_JSON);
      setSuiteError(null);
    });
  };

  const startNewSuite = () => {
    void flushRegisteredSettings().then(() => {
      setSelection({ kind: "new-suite" });
      setSuiteDraftId("");
      setSuiteDraft(EMPTY_SUITE_JSON);
      setSuiteError(null);
    });
  };

  const onSaveSuite = () => {
    if (selection?.kind !== "suite" && selection?.kind !== "new-suite") return;
    setSuiteError(null);
    const id = suiteDraftId.trim();
    if (!/^[a-z][a-z0-9_]*$/.test(id)) {
      setSuiteError(t("settings.customTools.suiteIdInvalid"));
      return;
    }
    let parsed: CustomSuiteDefinition;
    try {
      parsed = parseSuiteJson(suiteDraft);
    } catch (error) {
      setSuiteError(
        error instanceof Error
          ? error.message
          : t("settings.customTools.invalidSuiteJson"),
      );
      return;
    }
    void (async () => {
      try {
        await saveCustomSuite(id, parsed, workspaceId);
        setSelection({ kind: "suite", id });
        setSuiteDraftId(id);
      } catch (error) {
        setSuiteError(
          error instanceof Error
            ? error.message
            : t("settings.customTools.saveFailed"),
        );
      }
    })();
  };

  const deleteSuite = (id: string) => {
    if (actionsDisabled) return;
    void (async () => {
      try {
        await removeCustomSuite(id, workspaceId);
        setSelection((current) =>
          current?.kind === "suite" && current.id === id ? null : current,
        );
      } catch {
        // toast already shown
      }
    })();
  };

  const toolSummary = (tool: CustomToolDefinition) =>
    tool.suite
      ? `${t("settings.customTools.memberOf", { suite: tool.suite })} · ${tool.command}`
      : tool.command;

  const suiteSummary = (id: string, suite: CustomSuiteDefinition) => {
    const parts = [t("settings.customTools.suiteTag")];
    if (suite.label && suite.label !== id) parts.push(suite.label);
    const rules = suite.rules?.length ?? 0;
    if (rules > 0) {
      parts.push(t("settings.customTools.rulesCount", { count: rules }));
    }
    return parts.join(" · ");
  };

  const textEditor = (
    value: string,
    onChange: (next: string) => void,
    rows: number,
    error: string | null,
    isNew: boolean,
  ) => (
    <div className="settings-card space-y-3 p-4">
      {isNew && selection?.kind === "new-suite" ? (
        <input
          className="settings-input max-w-56 font-mono text-xs"
          value={suiteDraftId}
          placeholder={t("settings.customTools.suiteIdPlaceholder")}
          disabled={saveBlocked}
          onChange={(event) => setSuiteDraftId(event.target.value)}
          aria-label={t("settings.customTools.suiteIdPlaceholder")}
        />
      ) : null}
      <TextArea
        rows={rows}
        value={value}
        disabled={saveBlocked}
        onChange={(event) => onChange(event.target.value)}
        className="font-mono text-xs"
        spellCheck={false}
        aria-label={t("settings.mcp.definitionJson")}
      />
      {error ? <p className="text-sm text-(--_dk-red-500)">{error}</p> : null}
      {isNew ? (
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            className="btn-ghost"
            disabled={saveBlocked}
            onClick={() => setSelection(null)}
          >
            {t("common.cancel")}
          </button>
        </div>
      ) : null}
    </div>
  );

  const sortedSuites = Object.entries(suites).sort(([a], [b]) =>
    a.localeCompare(b),
  );
  const sortedTools = [...tools].sort((a, b) => a.name.localeCompare(b.name));

  const content = (
    <div className="space-y-3">
      {codeRejections.length > 0 ? (
        <div className="settings-card space-y-1 p-4">
          <FieldLabel>{t("settings.customTools.codeWarnings")}</FieldLabel>
          {codeRejections.map((rejection, index) => (
            <p
              key={`code:${rejection.name}:${index}`}
              className="text-xs text-(--_dk-amber-500)"
            >
              <span className="font-mono">{rejection.name}</span>:{" "}
              {rejection.reason}
            </p>
          ))}
        </div>
      ) : null}

      {diagnostics.length > 0 ? (
        <div className="settings-card space-y-1 p-4">
          <FieldLabel>{t("settings.customTools.definitionErrors")}</FieldLabel>
          {diagnostics.map((diagnostic, index) => (
            <p
              key={`${diagnostic.source}:${diagnostic.tool ?? diagnostic.suite ?? ""}:${diagnostic.field}:${index}`}
              className="text-xs text-(--_dk-red-500)"
            >
              {diagnostic.message}
              <span className="text-(--_dk-text-muted)">
                {" "}
                {t("common.fix", { fix: diagnostic.fix })}
              </span>
            </p>
          ))}
        </div>
      ) : null}

      <div className="space-y-2">
        {sortedSuites.length === 0 &&
        sortedTools.length === 0 &&
        !isNewTool &&
        !isNewSuite ? (
          <p className="px-2 py-1 text-xs text-(--_dk-text-muted)">
            {t("common.none")}
          </p>
        ) : null}

        {sortedSuites.map(([id, suite]) => {
          const isOpen = editingSuiteId === id;
          return (
            <FoldSection
              key={`suite:${id}`}
              id={id}
              summary={suiteSummary(id, suite)}
              open={isOpen}
              onOpen={() => openSuite(id)}
              onClose={closeEditor}
              onDelete={() => deleteSuite(id)}
              deleteDisabled={actionsDisabled}
            >
              {isOpen
                ? textEditor(suiteDraft, setSuiteDraft, 10, suiteError, false)
                : null}
            </FoldSection>
          );
        })}

        {sortedTools.map((tool) => {
          const isOpen = editingToolId === tool.name;
          return (
            <FoldSection
              key={`tool:${tool.name}`}
              id={tool.name}
              summary={toolSummary(tool)}
              open={isOpen}
              onOpen={() => openTool(tool.name)}
              onClose={closeEditor}
              onDelete={() => deleteTool(tool.name)}
              deleteDisabled={actionsDisabled}
            >
              {isOpen
                ? textEditor(toolDraft, setToolDraft, 16, toolError, false)
                : null}
            </FoldSection>
          );
        })}

        {isNewSuite ? (
          <FoldSection
            id={t("settings.customTools.newSuite")}
            summary={null}
            open
            onOpen={() => undefined}
            onClose={() => setSelection(null)}
            onDelete={() => setSelection(null)}
            deleteDisabled={actionsDisabled}
            hideDelete
          >
            {textEditor(suiteDraft, setSuiteDraft, 10, suiteError, true)}
          </FoldSection>
        ) : null}

        {isNewTool ? (
          <FoldSection
            id={t("settings.customTools.newTool")}
            summary={null}
            open
            onOpen={() => undefined}
            onClose={() => setSelection(null)}
            onDelete={() => setSelection(null)}
            deleteDisabled={actionsDisabled}
            hideDelete
          >
            {textEditor(toolDraft, setToolDraft, 16, toolError, true)}
          </FoldSection>
        ) : null}
      </div>
    </div>
  );

  const actions = (
    <>
      {isNewTool ? (
        <button
          type="button"
          className="btn-primary btn-sm"
          disabled={actionsDisabled}
          onClick={onCreate}
        >
          {t("common.create")}
        </button>
      ) : null}
      {isNewSuite ? (
        <button
          type="button"
          className="btn-primary btn-sm"
          disabled={actionsDisabled}
          onClick={onSaveSuite}
        >
          {t("settings.customTools.saveSuite")}
        </button>
      ) : null}
      <Dropdown
        variant="menu"
        align="right"
        panelClassName="min-w-[170px] rounded-md py-1"
        trigger={({ open, toggle }) => (
          <button
            type="button"
            className="btn btn-icon"
            disabled={actionsDisabled}
            aria-label={t("common.new")}
            aria-haspopup="menu"
            aria-expanded={open}
            title={t("common.new")}
            onClick={toggle}
          >
            <Plus size={16} />
          </button>
        )}
      >
        <button
          type="button"
          className={dropdownItemClass}
          onClick={startNewTool}
        >
          {t("settings.customTools.newTool")}
        </button>
        <button
          type="button"
          className={dropdownItemClass}
          onClick={startNewSuite}
        >
          {t("settings.customTools.newSuite")}
        </button>
      </Dropdown>
    </>
  );

  if (props.embedded) {
    return (
      <SettingsSectionBlock
        title={t("settings.customTools.title")}
        docs={["customTools"]}
        actions={actions}
      >
        {content}
      </SettingsSectionBlock>
    );
  }
  return (
    <SettingsPageShell title={t("settings.customTools.title")} actions={actions}>
      {content}
    </SettingsPageShell>
  );
}

/** One row of the list: name, muted summary, delete, and the draft body. */
function FoldSection({
  id,
  summary,
  open,
  onOpen,
  onClose,
  onDelete,
  deleteDisabled,
  hideDelete = false,
  children,
}: {
  id: string;
  summary: string | null;
  open: boolean;
  onOpen: () => void;
  onClose: () => void;
  onDelete: () => void;
  deleteDisabled: boolean;
  hideDelete?: boolean;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  return (
    <FoldCard
      open={open}
      onToggle={(next) => {
        if (next) onOpen();
        else if (open) onClose();
      }}
      label={
        <span className="flex min-w-0 flex-1 items-center justify-between gap-2">
          <span className="truncate font-mono text-sm text-(--_dk-text-secondary)">
            {id}
          </span>
          <span className="flex items-center gap-2">
            {summary ? (
              <span className="truncate text-xs text-(--_dk-text-muted)">
                {summary}
              </span>
            ) : null}
            {hideDelete ? null : (
              <button
                type="button"
                className="btn-danger btn-icon"
                disabled={deleteDisabled}
                onClick={(event) => {
                  event.stopPropagation();
                  onDelete();
                }}
                onKeyDown={(event) => event.stopPropagation()}
                aria-label={t("common.deleteNamed", { id })}
                title={t("common.deleteNamed", { id })}
              >
                <Trash size={16} />
              </button>
            )}
          </span>
        </span>
      }
      className="settings-foldcard"
    >
      {children}
    </FoldCard>
  );
}
