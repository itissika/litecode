import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { useSettingsStore } from "../../../stores/settingsStore";
import { useTreeStore } from "../../../stores/treeStore";
import { useWorkspaceStore } from "../../../stores/workspaceStore";
import type { WorkspaceExcludesLists } from "../../../api/settings";
import { globsFromText, textFromGlobs } from "../../../utils/excludeGlobs";
import { FoldCard } from "../../../components/FoldCard";
import {
  FieldLabel,
  SettingsPageShell,
  SettingsSectionBlock,
  TextArea,
  SectionHeader,
  useSettingsSaveBlocked,
} from "./shared";
import { useScopeData } from "./scope";
import {
  shouldHydrateDraftFromStore,
  useDocPersist,
  useSettingsPersist,
} from "./persist";

type FilesDraft = {
  filesText: string;
  searchText: string;
  extensionsText: string;
  watcherText: string;
  gitIgnore: boolean;
  explorerGitIgnore: boolean;
};

function draftFromExcludes(
  excludes: ReturnType<typeof useScopeData>["excludes"],
): FilesDraft {
  if (!excludes) {
    return {
      filesText: "",
      searchText: "",
      extensionsText: "",
      watcherText: "",
      gitIgnore: true,
      explorerGitIgnore: false,
    };
  }
  return {
    filesText: textFromGlobs(excludes.files_exclude),
    searchText: textFromGlobs(excludes.search_exclude),
    extensionsText: textFromGlobs(excludes.code_index_extensions),
    watcherText: textFromGlobs(excludes.watcher_exclude),
    gitIgnore: excludes.git_ignore,
    explorerGitIgnore: excludes.explorer_git_ignore,
  };
}

/** Files the explorer / search / index hide — one workspace's `excludes.json`. */
export function FilesSection({
  workspaceId,
  embedded = false,
}: {
  workspaceId: string;
  embedded?: boolean;
}) {
  const { t } = useTranslation();
  const excludes = useScopeData({ scope: "workspace", workspaceId }).excludes;
  const saveBlocked = useSettingsSaveBlocked(workspaceId);
  const { persistStatus, setPersistStatus } = useDocPersist("excludes");
  const saveExcludes = useSettingsStore((s) => s.saveExcludes);
  const [draft, setDraft] = useState<FilesDraft>(() => draftFromExcludes(excludes));

  useEffect(() => {
    if (!shouldHydrateDraftFromStore(persistStatus) || !excludes) return;
    setDraft(draftFromExcludes(excludes));
  }, [excludes, persistStatus]);

  useSettingsPersist<FilesDraft, WorkspaceExcludesLists>(draft, {
    workspaceId,
    debounceMs: 400,
    setStatus: setPersistStatus,
    serialize: (d) => ({
      ok: {
        files_exclude: globsFromText(d.filesText),
        search_exclude: globsFromText(d.searchText),
        watcher_exclude: globsFromText(d.watcherText),
        code_index_extensions: globsFromText(d.extensionsText),
        git_ignore: d.gitIgnore,
        explorer_git_ignore: d.explorerGitIgnore,
      },
    }),
    commit: async (p) => {
      await saveExcludes(p, workspaceId);
      // Only the live workspace owns a mounted explorer to refresh.
      if (useWorkspaceStore.getState().activeWorkspaceId === workspaceId) {
        await useTreeStore.getState().refreshAll(workspaceId);
      }
    },
    revert: () => setDraft(draftFromExcludes(excludes)),
  });

  const restoreDefaults = () => {
    const d = excludes?.defaults;
    if (!d) return;
    setDraft({
      filesText: textFromGlobs(d.files_exclude),
      searchText: textFromGlobs(d.search_exclude),
      extensionsText: textFromGlobs(d.code_index_extensions),
      watcherText: textFromGlobs(d.watcher_exclude),
      gitIgnore: d.git_ignore,
      explorerGitIgnore: d.explorer_git_ignore,
    });
  };

  const content = (
    <div className="space-y-3">
      <p className="text-dk-sm text-(--_dk-text-secondary)">
        {t("settings.files.savedHint")}
      </p>

      <div className="settings-card space-y-3 p-4">
        <SectionHeader title={t("settings.files.gitignore")} />
        <label className="flex cursor-pointer items-center gap-2 text-sm text-(--_dk-text-primary)">
          <input
            type="checkbox"
            className="accent-(--_dk-accent-hover)"
            checked={draft.gitIgnore}
            disabled={saveBlocked}
            onChange={(e) =>
              setDraft((d) => ({ ...d, gitIgnore: e.target.checked }))
            }
          />
          {t("settings.files.honorGitignoreSearch")}
        </label>
        <label className="flex cursor-pointer items-center gap-2 text-sm text-(--_dk-text-primary)">
          <input
            type="checkbox"
            className="accent-(--_dk-accent-hover)"
            checked={draft.explorerGitIgnore}
            disabled={saveBlocked}
            onChange={(e) =>
              setDraft((d) => ({ ...d, explorerGitIgnore: e.target.checked }))
            }
          />
          {t("settings.files.honorGitignoreExplorer")}
        </label>
      </div>

      <FoldCard
        label={<span className="settings-section-title">{t("settings.files.filesExclude")}</span>}
        className="settings-foldcard"
      >
        <FieldLabel>{t("settings.files.filesExcludeHint")}</FieldLabel>
        <TextArea
          rows={6}
          value={draft.filesText}
          onChange={(e) =>
            setDraft((d) => ({ ...d, filesText: e.target.value }))
          }
          placeholder={"**/.git\n**/.DS_Store"}
          disabled={saveBlocked}
          spellCheck={false}
        />
      </FoldCard>

      <FoldCard
        label={<span className="settings-section-title">{t("settings.files.searchExclude")}</span>}
        className="settings-foldcard"
      >
        <FieldLabel>{t("settings.files.searchExcludeHint")}</FieldLabel>
        <TextArea
          rows={6}
          value={draft.searchText}
          onChange={(e) =>
            setDraft((d) => ({ ...d, searchText: e.target.value }))
          }
          placeholder={"**/node_modules\n**/bower_components"}
          disabled={saveBlocked}
          spellCheck={false}
        />
      </FoldCard>

      <FoldCard
        label={
          <span className="settings-section-title">{t("settings.files.codeIndexExt")}</span>
        }
        className="settings-foldcard"
      >
        <FieldLabel>{t("settings.files.codeIndexExtHint")}</FieldLabel>
        <TextArea
          rows={6}
          value={draft.extensionsText}
          onChange={(e) =>
            setDraft((d) => ({ ...d, extensionsText: e.target.value }))
          }
          placeholder={"rs\nts\ntsx"}
          disabled={saveBlocked}
          spellCheck={false}
        />
      </FoldCard>

      <FoldCard
        label={
          <span className="settings-section-title">{t("settings.files.watcherExclude")}</span>
        }
        className="settings-foldcard"
      >
        <FieldLabel>{t("settings.files.watcherExcludeHint")}</FieldLabel>
        <TextArea
          rows={5}
          value={draft.watcherText}
          onChange={(e) =>
            setDraft((d) => ({ ...d, watcherText: e.target.value }))
          }
          disabled={saveBlocked}
          spellCheck={false}
        />
      </FoldCard>
    </div>
  );

  const actions = (
    <button
      type="button"
      className="text-dk-xs text-(--_dk-text-muted) hover:text-(--_dk-text-primary)"
      disabled={saveBlocked || !excludes}
      onClick={restoreDefaults}
    >
      {t("settings.files.restoreDefaults")}
    </button>
  );

  if (embedded) {
    return (
      <SettingsSectionBlock
        title={t("settings.files.title")}
        docs={["excludes"]}
        actions={actions}
      >
        {content}
      </SettingsSectionBlock>
    );
  }
  return (
    <SettingsPageShell title={t("settings.files.title")} actions={actions}>
      {content}
    </SettingsPageShell>
  );
}
