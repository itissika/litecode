import { useEffect } from "react";
import type { IDockviewPanelProps } from "dockview-react";

import { KnowledgeBrowser } from "../../components/knowledge/KnowledgeBrowser";
import { useDockWorkspaceId } from "../../lib/panelVisibility";
import { useKnowledgeStore } from "../../stores/knowledgeStore";

export function KnowledgePanel({ api }: IDockviewPanelProps) {
  const dockWsId = useDockWorkspaceId();
  const wsScope = dockWsId || undefined;
  useEffect(() => {
    const note = (visible: boolean) => {
      useKnowledgeStore.getState().notePanelVisible(api.id, visible, wsScope);
    };
    note(api.isVisible);
    const sub = api.onDidVisibilityChange((event) => {
      note(event.isVisible);
    });
    return () => {
      sub.dispose();
      note(false);
    };
  }, [api, wsScope]);

  return (
    <div className="flex h-full min-h-0 flex-col bg-(--_dk-sidepanel)">
      <KnowledgeBrowser />
    </div>
  );
}
