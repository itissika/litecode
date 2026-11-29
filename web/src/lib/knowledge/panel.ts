import { openPanel, revealPanel } from "../../dockview/workbench/commands";
import { activePanelComponent, activePanelId, hasPanel } from "../../dockview/workbench/queries";
import { isWorkspaceFileRef, normalizeRefPath } from "./markers";
import { citationRefKey, resolveCitation, type Citation } from "./refDisplay";
import {
  externalPreviewId,
  getEditorBucket,
  useEditorStore,
} from "../../stores/editorStore";
import {
  getKnowledgeBucket,
  knowledgeRefState,
  lookupKnowledgeNodeByPath,
  resolveKnowledgeDiskPath,
  useKnowledgeStore,
} from "../../stores/knowledgeStore";

const KNOWLEDGE_GRAPH_PANEL_ID = "knowledge-graph";

export function openKnowledgeGraphPanel(workspaceId?: string): void {
  openPanel(
    {
      id: KNOWLEDGE_GRAPH_PANEL_ID,
      component: "knowledgeGraph",
      title: "Knowledge",
      tabComponent: "knowledgeGraph",
    },
    undefined,
    workspaceId,
  );
}

export function revealKnowledgeNode(id: string, workspaceId?: string): void {
  useKnowledgeStore.getState().focusCanvas(id, workspaceId);
  openKnowledgeGraphPanel(workspaceId);
}

function viewingKnowledgeGraph(): boolean {
  return (
    activePanelId() === KNOWLEDGE_GRAPH_PANEL_ID ||
    activePanelComponent() === "knowledgeGraph"
  );
}

function citationInput(
  citation: Citation,
  sourceId?: string,
  workspaceId?: string,
) {
  const knowledge = getKnowledgeBucket(
    useKnowledgeStore.getState(),
    workspaceId,
  );
  const source = sourceId ? (knowledge.byId.get(sourceId) ?? null) : null;
  const isBare =
    !citation.symbol?.trim() &&
    !citation.lines?.trim() &&
    !citation.badLines?.trim() &&
    citation.line == null;
  const target = isBare
    ? (lookupKnowledgeNodeByPath(knowledge, citation.path) ?? null)
    : null;
  const ref =
    knowledgeRefState(knowledge, sourceId, citationRefKey(citation)) ?? null;
  const externalOpen = getEditorBucket(
    useEditorStore.getState(),
    workspaceId,
  ).tabs.some(
    (tab) => tab.external && tab.path === externalPreviewId(citation.path),
  );
  return { source, target, ref, ready: knowledge.ready, externalOpen };
}

export function followCitation(
  citation: Citation,
  sourceId?: string,
  workspaceId?: string,
): void {
  const model = resolveCitation(
    citation,
    citationInput(citation, sourceId, workspaceId),
  );
  if (!model.resolvable) return;
  if (!model.file && model.targetId) {
    if (!viewingKnowledgeGraph()) openKnowledgeGraphPanel(workspaceId);
    useKnowledgeStore.getState().focusCanvas(model.targetId, workspaceId);
    return;
  }
  const previewId = externalPreviewId(citation.path);
  if (hasPanel(previewId, workspaceId)) {
    revealPanel(previewId, workspaceId);
    return;
  }
  const norm = normalizeRefPath(citation.path);
  if (!isWorkspaceFileRef(norm)) return;
  const diskPath = resolveKnowledgeDiskPath(
    getKnowledgeBucket(useKnowledgeStore.getState(), workspaceId),
    norm,
  );
  const editor = useEditorStore.getState();
  if (citation.line != null) {
    void (workspaceId
      ? editor.openFileAt(diskPath, citation.line, undefined, workspaceId)
      : editor.openFileAt(diskPath, citation.line));
  } else {
    void (workspaceId
      ? editor.openFile(diskPath, workspaceId)
      : editor.openFile(diskPath));
  }
}
