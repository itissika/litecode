import { FloppyDiskIcon } from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import type { IDockviewPanelProps } from "dockview-react";

import { getEditorBucket, useEditorStore } from "../../stores/editorStore";
import { useDockWorkspaceId } from "../../lib/panelVisibility";
import { fileNameFromPath } from "../../utils/language";
import { BaseTab, TabIcon, TabTitle } from "./BaseTab";
import { getPanelIcon } from "./icons";
import { usePanelTitle } from "./usePanelTitle";

export function EditorTab(
  props: IDockviewPanelProps<{ filePath: string; transient?: boolean }>,
) {
  const dockWsId = useDockWorkspaceId();
  const wsScope = dockWsId || undefined;
  const filePath = props.params.filePath;
  const [transient, setTransient] = useState(props.params.transient === true);
  useEffect(() => {
    const sub = props.api.onDidParametersChange?.((params) => {
      if (typeof params.transient === "boolean") setTransient(params.transient);
    });
    return () => sub?.dispose();
  }, [props.api]);
  const bucket = useEditorStore((s) => getEditorBucket(s, wsScope));
  const tab = bucket.tabs.find((t) => t.path === filePath);
  const saving = bucket.saving;
  const dirty = tab?.dirty ?? false;
  const canSave = dirty && !tab?.external && tab?.kind === "text";

  const title = usePanelTitle(props.api, fileNameFromPath(filePath));
  const Icon = getPanelIcon(props.api.component);

  return (
    <BaseTab
      onClose={() => props.api.close()}
      onDoubleClick={() => useEditorStore.getState().pinEditor(filePath, wsScope)}
    >
      <TabIcon>
        {dirty ? (
          <span className="text-(--_dk-amber-500) text-xs" aria-label="unsaved">
            ●
          </span>
        ) : (
          <Icon size={14} weight="regular" />
        )}
      </TabIcon>
      <TabTitle italic={transient}>{title}</TabTitle>
      {canSave && (
        <button
          type="button"
          title="Save (Ctrl+S)"
          aria-label="Save file"
          disabled={saving}
          onPointerDown={(event) => {
            // Keep the tab strip from activating or starting a drag before
            // the save click lands.
            event.preventDefault();
            event.stopPropagation();
          }}
          onClick={(event) => {
            event.stopPropagation();
            const store = useEditorStore.getState();
            void (wsScope ? store.save(filePath, wsScope) : store.save(filePath));
          }}
          className="rounded p-0.5 opacity-70 hover:opacity-100 hover:bg-(--_dk-ix-bg-hover) transition-colors flex-shrink-0 disabled:opacity-40"
        >
          <FloppyDiskIcon size={12} />
        </button>
      )}
    </BaseTab>
  );
}
