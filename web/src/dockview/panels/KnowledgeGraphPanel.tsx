import { useEffect, useRef } from "react";
import type { IDockviewPanelProps } from "dockview-react";

import { KnowledgeDocument } from "../../components/knowledge/KnowledgeDocument";
import { useDockWorkspaceId } from "../../lib/panelVisibility";
import {
  getKnowledgeBucket,
  useKnowledgeStore,
} from "../../stores/knowledgeStore";

function storedNodeId(params: Record<string, unknown>): string | null {
  const value = params.nodeId;
  return typeof value === "string" && value.length > 0 ? value : null;
}

export function KnowledgeGraphPanel({ api, params }: IDockviewPanelProps) {
  const dockWsId = useDockWorkspaceId();
  const wsScope = dockWsId || undefined;
  const focusedId = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).focusedId,
  );
  const nodesLoaded = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).nodes.length > 0,
  );

  const restoredId = useRef<string | null>(
    getKnowledgeBucket(useKnowledgeStore.getState(), wsScope).focusedId == null
      ? storedNodeId(params)
      : null,
  );
  const lastPersistedId = useRef<string | null>(storedNodeId(params));

  useEffect(() => {
    const id = restoredId.current;
    if (id == null || !nodesLoaded) return;
    restoredId.current = null;
    const store = useKnowledgeStore.getState();
    if (getKnowledgeBucket(store, wsScope).byId.has(id)) {
      store.focusCanvas(id, wsScope);
    }
  }, [nodesLoaded, wsScope]);

  useEffect(() => {
    if (!nodesLoaded || restoredId.current != null) return;
    const current = getKnowledgeBucket(
      useKnowledgeStore.getState(),
      wsScope,
    ).focusedId;
    if (lastPersistedId.current === current) return;
    lastPersistedId.current = current;
    api.updateParameters?.({ nodeId: current ?? undefined });
  }, [api, focusedId, nodesLoaded, wsScope]);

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
    <div className="relative flex h-full min-h-0 w-full flex-col bg-(--_dk-editor)">
      {/* Keyed by node: switching documents resets the draft/editor state and
          runs the outgoing document's save-on-unmount. */}
      <KnowledgeDocument key={focusedId ?? "empty"} />
    </div>
  );
}
