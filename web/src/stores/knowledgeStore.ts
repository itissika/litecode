import { create } from "zustand";

import {
  fetchKnowledgeSnapshot,
  type KnowledgeChanged,
  type WireKnowledgeNode,
  type WireKnowledgeSnapshot,
} from "../api/knowledge";
import {
  extractRefs,
  isKnowledgeKey,
  isValidNodeIdentity,
  logicalKnowledgePath,
  normalizeKey,
  normalizeRefPath,
  replaceCitationPath,
  replaceCitationPathPrefix,
} from "../lib/knowledge/markers";
import {
  createKnowledgeFolder,
  createKnowledgeNode,
  deleteKnowledgeEntry,
  KNOWLEDGE_PRIVATE_ROOT,
  KNOWLEDGE_PUBLIC_ROOT,
  knowledgeDiskPath,
  knowledgeFolderRel,
  knowledgeMoveDestination,
  knowledgeNodeRel,
  moveKnowledgeEntry,
  moveKnowledgeRoot,
  writeKnowledgeNode,
  type KnowledgeVisibility,
} from "../lib/knowledge/load";
import {
  acceptsKnowledgeVersion,
  knowledgeViewFromWire,
  reuseRefIndex,
  type KnowledgeRefIndex,
  type KnowledgeView,
} from "../lib/knowledge/snapshot";
import type {
  KnowledgeFolder,
  KnowledgeIssue,
  KnowledgeNode,
  KnowledgeRefState,
  KnowledgeUnknownFile,
} from "../lib/knowledge/types";
import { replaceOneRecord, reuseIssueGroups } from "../lib/knowledge/flowProjection";
import { groupIssues } from "../lib/knowledge/validate";
import { bucketId, readBucket, wireWorkspaceId } from "./workspaceScope";
import i18n from "../i18n";

const NO_REFS: ReadonlyMap<string, KnowledgeRefState> = new Map();

function indexNodes(nodes: KnowledgeNode[], issues: KnowledgeIssue[]) {
  const byId = new Map<string, KnowledgeNode>();
  const byKey = new Map<string, KnowledgeNode>();
  const byLogicalPath = new Map<string, KnowledgeNode>();
  for (const node of nodes) {
    if (!byId.has(node.id)) byId.set(node.id, node);
    const key = normalizeKey(node.key);
    if (key && !byKey.has(key)) byKey.set(key, node);
    if (isValidNodeIdentity(node.path, node.key)) {
      const logical = logicalKnowledgePath(node.path);
      if (!byLogicalPath.has(logical)) byLogicalPath.set(logical, node);
    }
  }
  return { nodes, byId, byKey, byLogicalPath, issues, issuesByNode: groupIssues(issues) };
}

function indexFolders(folders: KnowledgeFolder[]) {
  const folderById = new Map<string, KnowledgeFolder>();
  for (const folder of folders) {
    if (!folderById.has(folder.id)) folderById.set(folder.id, folder);
  }
  return { folders, folderById };
}

export function knowledgeSnapshot(
  nodes: KnowledgeNode[],
  folders: KnowledgeFolder[],
  issues: KnowledgeIssue[] = [],
  refsByNode: KnowledgeRefIndex = new Map(),
) {
  return {
    ...indexNodes(nodes, issues),
    ...indexFolders(folders),
    refsByNode,
    expandedFolders: new Set(folders.map((folder) => folder.id)),
  };
}

function localRefKeys(value: string): Set<string> {
  return new Set(extractRefs(value).map((ref) => ref.ref_key));
}

function pruneEditedIssues(
  issues: KnowledgeIssue[],
  node: KnowledgeNode,
  statusPatched: boolean,
): KnowledgeIssue[] {
  let keys: Set<string> | null = null;
  return issues.filter((issue) => {
    if (issue.nodeId !== node.id) return true;
    if (statusPatched && issue.code === "invalid_status") return false;
    if (!issue.refKey) return true;
    keys ??= localRefKeys(node.value);
    return keys.has(issue.refKey);
  });
}

export function projectListedNodes(
  previous: {
    nodes: KnowledgeNode[];
    issues: KnowledgeIssue[];
    issuesByNode: Map<string, KnowledgeIssue[]>;
    folders: KnowledgeFolder[];
  },
  listed: KnowledgeNode[],
  edited: { node: KnowledgeNode; statusPatched: boolean }[] = [],
) {
  let issues = previous.issues;
  for (const edit of edited) issues = pruneEditedIssues(issues, edit.node, edit.statusPatched);
  const indexed = indexNodes(listed, issues);
  return {
    ...indexed,
    issuesByNode: reuseIssueGroups(previous.issuesByNode, indexed.issuesByNode),
  };
}

type KnowledgeNodePatch = Partial<
  Pick<
    KnowledgeNode,
    "summary" | "value" | "relations" | "status" | "x" | "y" | "w" | "h"
  >
>;

type KnowledgeRenameResult = "ok" | "invalid" | "duplicate";
type KnowledgeCreateResult = KnowledgeRenameResult | "error";

function sameNode(a: KnowledgeNode, b: KnowledgeNode): boolean {
  return (
    a.key === b.key &&
    a.summary === b.summary &&
    a.value === b.value &&
    a.status === b.status &&
    (a.invalidStatus ?? null) === (b.invalidStatus ?? null) &&
    a.x === b.x &&
    a.y === b.y &&
    a.w === b.w &&
    a.h === b.h &&
    a.relations.join("\0") === b.relations.join("\0") &&
    a.id === b.id
  );
}

export interface KnowledgeBucket {
  nodes: KnowledgeNode[];
  byId: Map<string, KnowledgeNode>;
  byKey: Map<string, KnowledgeNode>;
  byLogicalPath: Map<string, KnowledgeNode>;
  folders: KnowledgeFolder[];
  folderById: Map<string, KnowledgeFolder>;
  issues: KnowledgeIssue[];
  issuesByNode: Map<string, KnowledgeIssue[]>;
  refsByNode: KnowledgeRefIndex;
  ready: boolean;
  version: number;
  epoch: string;
  unknown: KnowledgeUnknownFile[];
  expanded: Set<string>;
  expandedFolders: Set<string>;
  graphExpanded: Set<string>;
  focusedId: string | null;
  focusNonce: number;
  history: string[];
  historyIndex: number;
  flashId: string | null;
  flashNonce: number;
  structureNonce: number;
  root: string;
  visibility: KnowledgeVisibility;
  loading: boolean;
  error: string | null;
}

const emptyIndexed = knowledgeSnapshot([], []);

export function createEmptyKnowledgeBucket(): KnowledgeBucket {
  return {
    ...emptyIndexed,
    ready: false,
    version: 0,
    epoch: "",
    unknown: [],
    expanded: new Set<string>(),
    expandedFolders: new Set<string>(),
    graphExpanded: new Set<string>(),
    focusedId: null,
    focusNonce: 0,
    history: [],
    historyIndex: -1,
    flashId: null,
    flashNonce: 0,
    structureNonce: 0,
    root: KNOWLEDGE_PRIVATE_ROOT,
    visibility: "private",
    loading: false,
    error: null,
  };
}

export const EMPTY_KNOWLEDGE_BUCKET: KnowledgeBucket = Object.freeze(
  createEmptyKnowledgeBucket(),
) as KnowledgeBucket;

interface KnowledgeStore {
  byWorkspace: Record<string, KnowledgeBucket>;
  load: (wsId?: string) => Promise<void>;
  notePanelVisible: (
    panelId: string,
    visible: boolean,
    wsId?: string,
  ) => Promise<void>;
  refreshFromDisk: (wsId?: string) => Promise<void>;
  onKnowledgeChanged: (params: KnowledgeChanged, wsId?: string) => void;
  onReconnect: () => void;
  saveNode: (
    id: string,
    patch: KnowledgeNodePatch,
    wsId?: string,
  ) => Promise<boolean>;
  saveGeometry: (
    id: string,
    patch: Partial<Pick<KnowledgeNode, "x" | "y" | "w" | "h">>,
    wsId?: string,
  ) => Promise<boolean>;
  renameNode: (
    id: string,
    nextKey: string,
    wsId?: string,
  ) => Promise<KnowledgeRenameResult>;
  createFolder: (
    parentId: string | null,
    name: string,
    wsId?: string,
  ) => Promise<KnowledgeCreateResult>;
  createNode: (
    folderId: string | null,
    key: string,
    wsId?: string,
  ) => Promise<KnowledgeCreateResult>;
  deleteNode: (id: string, wsId?: string) => Promise<void>;
  deleteFolder: (id: string, wsId?: string) => Promise<void>;
  moveNode: (
    id: string,
    folderId: string | null,
    wsId?: string,
  ) => Promise<KnowledgeCreateResult>;
  moveFolder: (
    id: string,
    parentId: string | null,
    wsId?: string,
  ) => Promise<KnowledgeCreateResult>;
  setVisibility: (next: KnowledgeVisibility, wsId?: string) => Promise<void>;
  focusCanvas: (id: string, wsId?: string) => void;
  goBack: (wsId?: string) => void;
  goForward: (wsId?: string) => void;
  revealInList: (id: string, wsId?: string) => void;
  selectFromGraph: (id: string, wsId?: string) => void;
  clearCanvasFocus: (wsId?: string) => void;
  toggle: (id: string, wsId?: string) => void;
  toggleFolder: (id: string, wsId?: string) => void;
  toggleGraph: (id: string, wsId?: string) => void;
  expandAll: (wsId?: string) => void;
  collapseAll: (wsId?: string) => void;
  clearWorkspace: (wsId: string) => void;
}

export function getKnowledgeBucket(
  state: Pick<KnowledgeStore, "byWorkspace">,
  wsId?: string | null,
): KnowledgeBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_KNOWLEDGE_BUCKET);
}

function diskError(err: unknown): string {
  let msg = err instanceof Error ? err.message : String(err);
  try {
    const parsed = JSON.parse(msg) as { error?: string };
    if (parsed.error) msg = parsed.error;
  } catch {
    /* keep raw */
  }
  return msg;
}

function isConflict(err: unknown): boolean {
  return /already exists|HTTP 409/i.test(diskError(err));
}

function pathTaken(
  rel: string,
  nodes: KnowledgeNode[],
  folders: KnowledgeFolder[],
): boolean {
  const needle = rel.toLowerCase();
  return (
    folders.some((folder) => folder.id.toLowerCase() === needle) ||
    nodes.some((node) => node.path.toLowerCase() === needle)
  );
}

function aliveIds(ids: Iterable<string>, alive: Set<string>): Set<string> {
  return new Set([...ids].filter((id) => alive.has(id)));
}

function structureChanged(
  nodes: KnowledgeNode[],
  folders: KnowledgeFolder[],
  loaded: { nodes: KnowledgeNode[]; folders: KnowledgeFolder[] },
): boolean {
  if (nodes.length !== loaded.nodes.length) return true;
  if (folders.length !== loaded.folders.length) return true;
  for (let i = 0; i < folders.length; i++) {
    if (folders[i].id !== loaded.folders[i].id) return true;
    if (folders[i].parentId !== loaded.folders[i].parentId) return true;
  }
  for (let i = 0; i < nodes.length; i++) {
    if (nodes[i].id !== loaded.nodes[i].id) return true;
    if (nodes[i].path !== loaded.nodes[i].path) return true;
    if ((nodes[i].folderId ?? null) !== (loaded.nodes[i].folderId ?? null)) {
      return true;
    }
  }
  return false;
}

async function refreshExplorer(
  root: string,
  rel: string,
  wsId?: string,
): Promise<void> {
  const [{ getTreeBucket, useTreeStore }, { parentPath }] = await Promise.all([
    import("./treeStore"),
    import("../utils/path"),
  ]);
  const disk = knowledgeDiskPath(root, rel);
  const tree = useTreeStore.getState();
  const keys = new Set<string>(["", parentPath(disk), disk]);
  for (const key of keys) tree.invalidate(key, wsId);
  const reloads = [...keys].filter(
    (key) =>
      key === "" || getTreeBucket(useTreeStore.getState(), wsId).expanded.has(key),
  );
  await Promise.all(
    reloads.map((key) => useTreeStore.getState().loadChildren(key, wsId)),
  );
}

async function closeEditor(
  root: string,
  rel: string,
  wsId?: string,
): Promise<void> {
  const { useEditorStore } = await import("./editorStore");
  useEditorStore
    .getState()
    .closeDeleted(knowledgeDiskPath(root, rel), wsId);
}

interface PendingWrite {
  node: KnowledgeNode;
  at: number;
}

const PENDING_WRITE_MS = 5000;
const KNOWLEDGE_PUSH_DEBOUNCE_MS = 60;
const HISTORY_LIMIT = 100;

interface KnowledgeRuntime {
  generation: number;
  hydrated: boolean;
  loadInflight: Promise<void> | null;
  refreshInflight: Promise<void> | null;
  refreshAgain: boolean;
  changeTimer: ReturnType<typeof setTimeout> | null;
  changeWaiters: Array<() => void>;
  pendingWrites: Map<string, PendingWrite>;
  visiblePanels: Set<string>;
}

const runtimes = new Map<string, KnowledgeRuntime>();

function runtimeOf(key: string): KnowledgeRuntime {
  let rt = runtimes.get(key);
  if (!rt) {
    rt = {
      generation: 0,
      hydrated: false,
      loadInflight: null,
      refreshInflight: null,
      refreshAgain: false,
      changeTimer: null,
      changeWaiters: [],
      pendingWrites: new Map(),
      visiblePanels: new Set(),
    };
    runtimes.set(key, rt);
  }
  return rt;
}

function disposeRuntime(rt: KnowledgeRuntime): void {
  rt.generation += 1;
  rt.hydrated = false;
  rt.loadInflight = null;
  rt.refreshInflight = null;
  rt.refreshAgain = false;
  if (rt.changeTimer) {
    clearTimeout(rt.changeTimer);
    rt.changeTimer = null;
  }
  rt.pendingWrites.clear();
  rt.visiblePanels.clear();
  const waiters = rt.changeWaiters;
  rt.changeWaiters = [];
  for (const wake of waiters) wake();
}

function wakeChangeWaiters(rt: KnowledgeRuntime): void {
  const waiters = rt.changeWaiters;
  rt.changeWaiters = [];
  for (const wake of waiters) wake();
}

function nextChangeOr(rt: KnowledgeRuntime, ms: number): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      rt.changeWaiters = rt.changeWaiters.filter((wake) => wake !== done);
      resolve();
    }, ms);
    const done = () => {
      clearTimeout(timer);
      resolve();
    };
    rt.changeWaiters.push(done);
  });
}

function notePendingWrite(rt: KnowledgeRuntime, node: KnowledgeNode): void {
  rt.pendingWrites.set(node.path, { node, at: Date.now() });
}

function dropPendingWrite(
  rt: KnowledgeRuntime,
  path: string,
  node: KnowledgeNode,
): void {
  if (rt.pendingWrites.get(path)?.node === node) rt.pendingWrites.delete(path);
}

function round(value: number | null): number | null {
  return value == null || !Number.isFinite(value) ? null : Math.round(value);
}

function writtenMatches(wire: WireKnowledgeNode, node: KnowledgeNode): boolean {
  return (
    normalizeKey(wire.key) === normalizeKey(node.key) &&
    (wire.body ?? "").trimEnd() === node.value.trimEnd() &&
    (wire.summary ?? "").trim() === node.summary.trim() &&
    wire.status === node.status &&
    (wire.invalid_status ?? null) === (node.invalidStatus ?? null) &&
    round(wire.x) === round(node.x) &&
    round(wire.y) === round(node.y) &&
    round(wire.w) === round(node.w) &&
    round(wire.h) === round(node.h)
  );
}

function overlayPendingWrites(
  rt: KnowledgeRuntime,
  wire: WireKnowledgeSnapshot,
): WireKnowledgeSnapshot {
  if (rt.pendingWrites.size === 0) return wire;
  const now = Date.now();
  let changed = false;
  const nodes = (wire.nodes ?? []).map((node) => {
    const pending = rt.pendingWrites.get(node.path);
    if (!pending) return node;
    if (writtenMatches(node, pending.node) || now - pending.at > PENDING_WRITE_MS) {
      rt.pendingWrites.delete(node.path);
      return node;
    }
    changed = true;
    const keys = localRefKeys(pending.node.value);
    const statusChanged = node.status !== pending.node.status;
    return {
      ...node,
      issues: (node.issues ?? []).filter(
        (issue) =>
          !(statusChanged && issue.code === "invalid_status") &&
          (issue.ref_key == null || keys.has(issue.ref_key)),
      ),
      refs: (node.refs ?? []).filter((ref) => keys.has(ref.ref_key)),
      key: pending.node.key,
      body: pending.node.value,
      summary: pending.node.summary,
      status: pending.node.status,
      invalid_status: pending.node.invalidStatus ?? null,
      x: pending.node.x,
      y: pending.node.y,
      w: pending.node.w,
      h: pending.node.h,
    };
  });
  for (const [path, pending] of rt.pendingWrites) {
    if (now - pending.at > PENDING_WRITE_MS) rt.pendingWrites.delete(path);
  }
  return changed ? { ...wire, nodes } : wire;
}

function sameShape(a: KnowledgeNode, b: KnowledgeNode): boolean {
  return (
    sameNode(a, b) &&
    a.path === b.path &&
    (a.folderId ?? null) === (b.folderId ?? null) &&
    (a.extras ?? []).join("\n") === (b.extras ?? []).join("\n")
  );
}

function reuseNodes(
  previous: Map<string, KnowledgeNode>,
  next: KnowledgeNode[],
): KnowledgeNode[] {
  return next.map((node) => {
    const prior = previous.get(node.id);
    return prior && sameShape(prior, node) ? prior : node;
  });
}

function historyAt(
  state: Pick<KnowledgeBucket, "history" | "historyIndex">,
  id: string,
): Partial<KnowledgeBucket> {
  if (state.history[state.historyIndex] === id) return {};
  const grown = [...state.history.slice(0, state.historyIndex + 1), id];
  const history =
    grown.length > HISTORY_LIMIT ? grown.slice(grown.length - HISTORY_LIMIT) : grown;
  return { history, historyIndex: history.length - 1 };
}

function pruneHistory(
  history: string[],
  index: number,
  alive: Set<string>,
): { history: string[]; historyIndex: number } {
  if (history.every((id) => alive.has(id))) return { history, historyIndex: index };
  const kept: string[] = [];
  let next = -1;
  history.forEach((id, at) => {
    if (!alive.has(id)) return;
    kept.push(id);
    if (at <= index) next = kept.length - 1;
  });
  return { history: kept, historyIndex: next >= 0 ? next : kept.length - 1 };
}

export const useKnowledgeStore = create<KnowledgeStore>((set, get) => {
  function readScope(key: string): KnowledgeBucket {
    return get().byWorkspace[key] ?? EMPTY_KNOWLEDGE_BUCKET;
  }

  function writeScope(key: string, patch: Partial<KnowledgeBucket>): void {
    set((state) => {
      const prev = state.byWorkspace[key] ?? EMPTY_KNOWLEDGE_BUCKET;
      return {
        byWorkspace: {
          ...state.byWorkspace,
          [key]: { ...prev, ...patch },
        },
      };
    });
  }

  function updateScope(
    key: string,
    fn: (bucket: KnowledgeBucket) => Partial<KnowledgeBucket> | null,
  ): void {
    set((state) => {
      const prev = state.byWorkspace[key] ?? EMPTY_KNOWLEDGE_BUCKET;
      const patch = fn(prev);
      if (!patch) return state;
      return {
        byWorkspace: {
          ...state.byWorkspace,
          [key]: { ...prev, ...patch },
        },
      };
    });
  }

  function applyView(key: string, view: KnowledgeView): boolean {
    const rt = runtimeOf(key);
    const state = readScope(key);
    if (
      rt.hydrated &&
      view.epoch === state.epoch &&
      view.version < state.version
    ) {
      return false;
    }
    const first = !rt.hydrated;
    rt.hydrated = true;
    const nodes = reuseNodes(state.byId, view.nodes);
    const nodeIds = new Set(nodes.map((node) => node.id));
    const folderIds = new Set(view.folders.map((folder) => folder.id));
    const moved = first || structureChanged(state.nodes, state.folders, view);
    const indexed = indexNodes(nodes, view.issues);
    writeScope(key, {
      ...indexed,
      ...indexFolders(view.folders),
      issuesByNode: reuseIssueGroups(state.issuesByNode, indexed.issuesByNode),
      refsByNode: reuseRefIndex(state.refsByNode, view.refsByNode),
      ready: view.ready,
      version: view.version,
      epoch: view.epoch,
      unknown: view.unknown,
      root: view.root,
      visibility: view.visibility,
      expanded: aliveIds(state.expanded, nodeIds),
      expandedFolders: first
        ? new Set(view.folders.map((folder) => folder.id))
        : aliveIds(state.expandedFolders, folderIds),
      graphExpanded: aliveIds(state.graphExpanded, nodeIds),
      focusedId:
        state.focusedId != null && nodeIds.has(state.focusedId)
          ? state.focusedId
          : null,
      flashId:
        state.flashId != null && nodeIds.has(state.flashId)
          ? state.flashId
          : null,
      ...pruneHistory(state.history, state.historyIndex, nodeIds),
      structureNonce: moved ? state.structureNonce + 1 : state.structureNonce,
      loading: false,
      error: null,
    });
    return true;
  }

  async function pullSnapshot(key: string): Promise<void> {
    const rt = runtimeOf(key);
    const generation = rt.generation;
    const wire = await fetchKnowledgeSnapshot(wireWorkspaceId(key));
    if (generation !== rt.generation) return;
    applyView(key, knowledgeViewFromWire(overlayPendingWrites(rt, wire)));
  }

  function refresh(key: string): Promise<void> {
    const rt = runtimeOf(key);
    if (rt.refreshInflight) {
      rt.refreshAgain = true;
      return rt.refreshInflight;
    }
    rt.refreshInflight = (async () => {
      try {
        do {
          rt.refreshAgain = false;
          try {
            await pullSnapshot(key);
          } catch (err) {
            writeScope(key, { error: diskError(err) });
          }
        } while (rt.refreshAgain);
      } finally {
        rt.refreshInflight = null;
      }
    })();
    return rt.refreshInflight;
  }

  async function settle(
    key: string,
    done: (bucket: KnowledgeBucket) => boolean,
    timeoutMs = 3000,
  ): Promise<boolean> {
    const rt = runtimeOf(key);
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      await refresh(key);
      if (done(readScope(key))) return true;
      if (Date.now() >= deadline) return false;
      await nextChangeOr(rt, 150);
    }
  }

  function setLocalNodes(
    key: string,
    listed: KnowledgeNode[],
    edited: { node: KnowledgeNode; statusPatched: boolean }[],
    message: string | null,
  ) {
    const state = readScope(key);
    writeScope(key, { ...projectListedNodes(state, listed, edited), error: message });
  }

  return {
    byWorkspace: {},

    load: (wsId) => {
      const key = bucketId(wsId);
      const rt = runtimeOf(key);
      if (rt.hydrated) return rt.refreshInflight ?? Promise.resolve();
      if (rt.loadInflight) return rt.loadInflight;
      rt.loadInflight = (async () => {
        writeScope(key, { loading: true, error: null });
        try {
          await pullSnapshot(key);
        } catch (err) {
          const message =
            err instanceof Error ? err.message : i18n.t("knowledge.readFailed");
          writeScope(key, { loading: false, error: message });
        } finally {
          rt.loadInflight = null;
        }
      })();
      return rt.loadInflight;
    },

    refreshFromDisk: (wsId) => {
      const key = bucketId(wsId);
      const rt = runtimeOf(key);
      if (!rt.hydrated) return get().load(wsId);
      return refresh(key);
    },

    onKnowledgeChanged: (params, wsId) => {
      const key = bucketId(wsId);
      const rt = runtimeOf(key);
      wakeChangeWaiters(rt);
      if (!rt.hydrated) return;
      const state = readScope(key);
      if (
        !acceptsKnowledgeVersion(
          { version: state.version, epoch: state.epoch },
          params,
        )
      ) {
        return;
      }
      if (rt.changeTimer) clearTimeout(rt.changeTimer);
      rt.changeTimer = setTimeout(() => {
        rt.changeTimer = null;
        void refresh(key);
      }, KNOWLEDGE_PUSH_DEBOUNCE_MS);
    },

    onReconnect: () => {
      for (const [key, rt] of runtimes.entries()) {
        if (rt.hydrated) void refresh(key);
      }
    },

    saveNode: async (id, patch, wsId) => {
      const key = bucketId(wsId);
      const rt = runtimeOf(key);
      const current = readScope(key).byId.get(id);
      if (!current) return false;
      const statusPatched = patch.status !== undefined;
      const next = {
        ...current,
        ...patch,
        ...(statusPatched ? { invalidStatus: null } : {}),
      };
      if (sameNode(current, next)) return true;
      notePendingWrite(rt, next);
      const nodes = readScope(key).nodes.map((node) => (node.id === id ? next : node));
      setLocalNodes(key, nodes, [{ node: next, statusPatched }], null);
      try {
        await writeKnowledgeNode(next, readScope(key).root);
      } catch (err) {
        dropPendingWrite(rt, next.path, next);
        const message =
          err instanceof Error ? err.message : i18n.t("knowledge.writeFailed");
        const state = readScope(key);
        const restored = state.nodes.map((node) => (node.id === id ? current : node));
        setLocalNodes(key, restored, [], message);
        return false;
      }
      return true;
    },

    saveGeometry: async (id, patch, wsId) => {
      const key = bucketId(wsId);
      const rt = runtimeOf(key);
      const current = readScope(key).byId.get(id);
      if (!current) return false;
      const next = { ...current, ...patch };
      if (sameNode(current, next)) return true;
      notePendingWrite(rt, next);
      const state = readScope(key);
      const replaced = replaceOneRecord(state.nodes, state.byId, next);
      writeScope(key, { nodes: replaced.records, byId: replaced.index, error: null });
      try {
        await writeKnowledgeNode(next, readScope(key).root);
      } catch (err) {
        dropPendingWrite(rt, next.path, next);
        const message =
          err instanceof Error ? err.message : i18n.t("knowledge.writeFailed");
        const latest = readScope(key);
        if (latest.byId.get(id) === next) {
          const restored = replaceOneRecord(latest.nodes, latest.byId, current);
          writeScope(key, {
            nodes: restored.records,
            byId: restored.index,
            error: message,
          });
        } else {
          writeScope(key, { error: message });
        }
        return false;
      }
      return true;
    },

    renameNode: async (id, rawKey, wsId) => {
      const key = bucketId(wsId);
      const rt = runtimeOf(key);
      const state = readScope(key);
      const current = state.byId.get(id);
      if (!current) return "invalid";
      const nextKey = normalizeKey(rawKey);
      const from = normalizeKey(current.key);
      const nextPath = knowledgeNodeRel(current.folderId ?? null, nextKey);
      if (!isKnowledgeKey(nextKey) || !nextPath) return "invalid";
      if (nextKey === from && nextPath === current.path) return "ok";
      const others = state.nodes.filter((node) => node.id !== id);
      const taken =
        others.some((node) => normalizeKey(node.key) === nextKey) ||
        (nextPath !== current.path && pathTaken(nextPath, others, state.folders));
      if (taken) return "duplicate";

      const fromLogical = logicalKnowledgePath(current.path);
      const toLogical = logicalKnowledgePath(nextPath);
      const fromPrivate = `${KNOWLEDGE_PRIVATE_ROOT}/${current.path}`;
      const rewriteBody = (body: string) =>
        replaceCitationPath(
          replaceCitationPath(body, fromLogical, toLogical),
          fromPrivate,
          toLogical,
        );

      if (nextPath !== current.path) {
        try {
          await moveKnowledgeEntry(state.root, current.path, nextPath);
        } catch (err) {
          if (isConflict(err)) return "duplicate";
          writeScope(key, { error: diskError(err) });
          return "invalid";
        }
      }

      const nextId = current.id === from ? nextKey : current.id;
      const nodes = state.nodes.map((node) => {
        const renamed = node.id === id;
        const relations = node.relations.map((ref) => (ref === from ? nextKey : ref));
        const value = rewriteBody(node.value);
        if (
          !renamed &&
          relations.join("\0") === node.relations.join("\0") &&
          value === node.value
        ) {
          return node;
        }
        return {
          ...node,
          id: renamed ? nextId : node.id,
          key: renamed ? nextKey : node.key,
          path: renamed ? nextPath : node.path,
          relations,
          value,
        };
      });
      const changed = nodes.filter((node, index) => node !== state.nodes[index]);
      for (const node of changed) notePendingWrite(rt, node);
      const remap = (value: string) => (value === id ? nextId : value);
      const issues = state.issues.map((issue) =>
        issue.nodeId === id ? { ...issue, nodeId: nextId } : issue,
      );
      const refsByNode: KnowledgeRefIndex = new Map(
        [...state.refsByNode].map(([nodeId, refs]) => [remap(nodeId), refs]),
      );
      writeScope(key, {
        ...indexNodes(nodes, issues),
        refsByNode,
        expanded: new Set([...state.expanded].map(remap)),
        graphExpanded: new Set([...state.graphExpanded].map(remap)),
        focusedId: state.focusedId == null ? null : remap(state.focusedId),
        flashId: state.flashId == null ? null : remap(state.flashId),
        history: state.history.map(remap),
        error: null,
      });
      try {
        await Promise.all(
          changed.map((node) => writeKnowledgeNode(node, readScope(key).root)),
        );
        if (nextPath !== current.path) {
          const { useEditorStore } = await import("./editorStore");
          useEditorStore
            .getState()
            .remapTabs(
              knowledgeDiskPath(state.root, current.path),
              knowledgeDiskPath(state.root, nextPath),
              wireWorkspaceId(key),
            );
          await refreshExplorer(state.root, nextPath, wireWorkspaceId(key)).catch(
            () => undefined,
          );
        }
      } catch (err) {
        for (const node of changed) dropPendingWrite(rt, node.path, node);
        const message =
          err instanceof Error ? err.message : i18n.t("knowledge.writeFailed");
        writeScope(key, { error: message });
      }
      return "ok";
    },

    createFolder: async (parentId, name, wsId) => {
      const key = bucketId(wsId);
      const state = readScope(key);
      if (parentId != null && !state.folderById.has(parentId)) return "invalid";
      const rel = knowledgeFolderRel(parentId, name);
      if (!rel) return "invalid";
      if (pathTaken(rel, state.nodes, state.folders)) return "duplicate";
      try {
        await createKnowledgeFolder(state.root, rel);
        await refreshExplorer(state.root, rel, wireWorkspaceId(key)).catch(
          () => undefined,
        );
        await settle(key, (s) => s.folderById.has(rel));
        const expandedFolders = new Set(readScope(key).expandedFolders);
        if (parentId) expandedFolders.add(parentId);
        expandedFolders.add(rel);
        writeScope(key, { expandedFolders });
        return "ok";
      } catch (err) {
        if (isConflict(err)) return "duplicate";
        writeScope(key, { error: diskError(err) });
        return "error";
      }
    },

    createNode: async (folderId, rawKey, wsId) => {
      const key = bucketId(wsId);
      const state = readScope(key);
      if (folderId != null && !state.folderById.has(folderId)) return "invalid";
      const normKey = normalizeKey(rawKey);
      const rel = knowledgeNodeRel(folderId, normKey);
      if (!rel) return "invalid";
      if (state.byKey.has(normKey) || pathTaken(rel, state.nodes, state.folders)) {
        return "duplicate";
      }
      try {
        await createKnowledgeNode(state.root, rel, normKey);
        await refreshExplorer(state.root, rel, wireWorkspaceId(key)).catch(
          () => undefined,
        );
        await settle(key, (s) => s.nodes.some((node) => node.path === rel));
        const latest = readScope(key);
        const created = latest.nodes.find((node) => node.path === rel);
        const expandedFolders = new Set(latest.expandedFolders);
        if (folderId) expandedFolders.add(folderId);
        const focusedId = created ? created.id : null;
        writeScope(key, {
          expandedFolders,
          focusedId,
          focusNonce: focusedId ? latest.focusNonce + 1 : latest.focusNonce,
          ...(created ? historyAt(latest, created.id) : {}),
          flashId: focusedId,
          flashNonce: latest.flashNonce + 1,
        });
        return "ok";
      } catch (err) {
        if (isConflict(err)) return "duplicate";
        writeScope(key, { error: diskError(err) });
        return "error";
      }
    },

    deleteNode: async (id, wsId) => {
      const key = bucketId(wsId);
      const state = readScope(key);
      const current = state.byId.get(id);
      if (!current) return;
      try {
        await deleteKnowledgeEntry(state.root, current.path, false);
        await closeEditor(state.root, current.path, wireWorkspaceId(key));
        await refreshExplorer(state.root, current.path, wireWorkspaceId(key)).catch(
          () => undefined,
        );
        await settle(
          key,
          (s) => !s.nodes.some((node) => node.path === current.path),
        );
      } catch (err) {
        writeScope(key, { error: diskError(err) });
      }
    },

    deleteFolder: async (id, wsId) => {
      const key = bucketId(wsId);
      const state = readScope(key);
      if (!state.folderById.has(id)) return;
      try {
        await deleteKnowledgeEntry(state.root, id, true);
        await closeEditor(state.root, id, wireWorkspaceId(key));
        await refreshExplorer(state.root, id, wireWorkspaceId(key)).catch(
          () => undefined,
        );
        await settle(key, (s) => !s.folderById.has(id));
      } catch (err) {
        writeScope(key, { error: diskError(err) });
      }
    },

    moveNode: async (id, folderId, wsId) => {
      const key = bucketId(wsId);
      const state = readScope(key);
      const current = state.byId.get(id);
      if (!current) return "invalid";
      if ((current.folderId ?? null) === folderId) return "ok";
      if (folderId != null && !state.folderById.has(folderId)) return "invalid";
      const dest = knowledgeMoveDestination(current.path, folderId);
      if (dest === current.path) return "ok";
      if (pathTaken(dest, state.nodes, state.folders)) return "duplicate";
      const fromLogical = logicalKnowledgePath(current.path);
      const toLogical = logicalKnowledgePath(dest);
      const fromPrivate = `${KNOWLEDGE_PRIVATE_ROOT}/${current.path}`;
      const rewriteBody = (body: string) =>
        replaceCitationPath(
          replaceCitationPath(body, fromLogical, toLogical),
          fromPrivate,
          toLogical,
        );
      try {
        await moveKnowledgeEntry(state.root, current.path, dest);
        const movedNode: KnowledgeNode = {
          ...current,
          path: dest,
          folderId,
          x: null,
          y: null,
          value: rewriteBody(current.value),
        };
        const citingRewrites = state.nodes
          .filter((node) => node.id !== id)
          .map((node) => {
            const nextValue = rewriteBody(node.value);
            return nextValue !== node.value ? { ...node, value: nextValue } : null;
          })
          .filter((node): node is KnowledgeNode => node !== null);
        await Promise.all([
          writeKnowledgeNode(movedNode, state.root),
          ...citingRewrites.map((node) => writeKnowledgeNode(node, state.root)),
        ]);
        const { useEditorStore } = await import("./editorStore");
        useEditorStore
          .getState()
          .remapTabs(
            knowledgeDiskPath(state.root, current.path),
            knowledgeDiskPath(state.root, dest),
            wireWorkspaceId(key),
          );
        await refreshExplorer(state.root, dest, wireWorkspaceId(key)).catch(
          () => undefined,
        );
        await settle(key, (s) => s.nodes.some((node) => node.path === dest));
        return "ok";
      } catch (err) {
        if (isConflict(err)) return "duplicate";
        writeScope(key, { error: diskError(err) });
        return "error";
      }
    },

    moveFolder: async (id, parentId, wsId) => {
      const key = bucketId(wsId);
      const state = readScope(key);
      const folder = state.folderById.get(id);
      if (!folder) return "invalid";
      if ((folder.parentId ?? null) === parentId) return "ok";
      if (parentId != null && !state.folderById.has(parentId)) return "invalid";
      if (folderContains(id, parentId, state.folders)) return "invalid";
      const dest = knowledgeMoveDestination(id, parentId);
      if (dest === id) return "ok";
      if (pathTaken(dest, state.nodes, state.folders)) return "duplicate";
      const fromPrefix = logicalKnowledgePath(id);
      const toPrefix = logicalKnowledgePath(dest);
      const fromPrivatePrefix = `${KNOWLEDGE_PRIVATE_ROOT}/${id}`;
      const rewriteBody = (body: string) =>
        replaceCitationPathPrefix(
          replaceCitationPathPrefix(body, fromPrefix, toPrefix),
          fromPrivatePrefix,
          toPrefix,
        );
      try {
        await moveKnowledgeEntry(state.root, id, dest);
        const rewrittenNodes = state.nodes
          .map((node) => {
            const nextValue = rewriteBody(node.value);
            if (nextValue === node.value) return null;
            const nextPath = node.path.startsWith(`${id}/`)
              ? `${dest}${node.path.slice(id.length)}`
              : node.path;
            return { ...node, path: nextPath, value: nextValue };
          })
          .filter((node): node is KnowledgeNode => node !== null);
        if (rewrittenNodes.length > 0) {
          await Promise.all(
            rewrittenNodes.map((node) => writeKnowledgeNode(node, state.root)),
          );
        }
        const { useEditorStore } = await import("./editorStore");
        useEditorStore
          .getState()
          .remapTabs(
            knowledgeDiskPath(state.root, id),
            knowledgeDiskPath(state.root, dest),
            wireWorkspaceId(key),
          );
        await refreshExplorer(state.root, dest, wireWorkspaceId(key)).catch(
          () => undefined,
        );
        await settle(
          key,
          (s) => s.folderById.has(dest) && !s.folderById.has(id),
        );
        const latest = readScope(key);
        const folderIds = new Set(latest.folders.map((item) => item.id));
        const nodeIds = new Set(latest.nodes.map((node) => node.id));
        const remap = (value: string) =>
          value === id || value.startsWith(`${id}/`)
            ? `${dest}${value.slice(id.length)}`
            : value;
        const focusedId = state.focusedId == null ? null : remap(state.focusedId);
        const flashId = state.flashId == null ? null : remap(state.flashId);
        writeScope(key, {
          expanded: aliveIds([...state.expanded].map(remap), nodeIds),
          expandedFolders: aliveIds([...state.expandedFolders].map(remap), folderIds),
          graphExpanded: aliveIds([...state.graphExpanded].map(remap), nodeIds),
          focusedId: focusedId != null && nodeIds.has(focusedId) ? focusedId : null,
          flashId: flashId != null && nodeIds.has(flashId) ? flashId : null,
          history: state.history.map(remap),
        });
        return "ok";
      } catch (err) {
        if (isConflict(err)) return "duplicate";
        writeScope(key, { error: diskError(err) });
        return "error";
      }
    },

    setVisibility: async (next, wsId) => {
      const key = bucketId(wsId);
      const state = readScope(key);
      if (state.visibility === next) return;
      const to =
        next === "public" ? KNOWLEDGE_PUBLIC_ROOT : KNOWLEDGE_PRIVATE_ROOT;
      try {
        await moveKnowledgeRoot(state.root, to);
      } catch (err) {
        writeScope(key, {
          error: isConflict(err) ? i18n.t("knowledge.moveConflict") : diskError(err),
        });
        return;
      }
      try {
        const { useEditorStore } = await import("./editorStore");
        useEditorStore.getState().remapTabs(state.root, to, wireWorkspaceId(key));
        const { useTreeStore } = await import("./treeStore");
        useTreeStore.getState().invalidate(state.root, wireWorkspaceId(key));
        writeScope(key, { root: to, visibility: next });
        await refreshExplorer(to, "", wireWorkspaceId(key)).catch(() => undefined);
        await settle(key, (s) => s.root === to);
      } catch (err) {
        writeScope(key, { error: diskError(err) });
      }
    },

    focusCanvas: (id, wsId) =>
      updateScope(bucketId(wsId), (state) => {
        if (!state.byId.has(id)) return null;
        return {
          focusedId: id,
          focusNonce: state.focusNonce + 1,
          ...historyAt(state, id),
        };
      }),

    goBack: (wsId) =>
      updateScope(bucketId(wsId), (state) => {
        const id = state.history[state.historyIndex - 1];
        if (!id || !state.byId.has(id)) return null;
        return {
          focusedId: id,
          historyIndex: state.historyIndex - 1,
          focusNonce: state.focusNonce + 1,
        };
      }),

    goForward: (wsId) =>
      updateScope(bucketId(wsId), (state) => {
        const id = state.history[state.historyIndex + 1];
        if (!id || !state.byId.has(id)) return null;
        return {
          focusedId: id,
          historyIndex: state.historyIndex + 1,
          focusNonce: state.focusNonce + 1,
        };
      }),

    revealInList: (id, wsId) =>
      updateScope(bucketId(wsId), (state) => {
        const node = state.byId.get(id);
        if (!node) return null;
        const expandedFolders = new Set(state.expandedFolders);
        const seen = new Set<string>();
        let folderId = node.folderId;
        while (folderId != null && !seen.has(folderId)) {
          seen.add(folderId);
          expandedFolders.add(folderId);
          folderId = state.folderById.get(folderId)?.parentId ?? null;
        }
        return {
          expandedFolders,
          flashId: id,
          flashNonce: state.flashNonce + 1,
        };
      }),

    selectFromGraph: (id, wsId) =>
      updateScope(bucketId(wsId), (state) => {
        if (!state.byId.has(id)) return null;
        return {
          focusedId: id,
          flashId: id,
          flashNonce: state.flashNonce + 1,
          ...historyAt(state, id),
        };
      }),

    clearCanvasFocus: (wsId) =>
      updateScope(bucketId(wsId), (state) => {
        if (state.focusedId == null) return null;
        return { focusedId: null, flashId: null };
      }),

    toggle: (id, wsId) =>
      updateScope(bucketId(wsId), (state) => {
        const expanded = new Set(state.expanded);
        if (expanded.has(id)) expanded.delete(id);
        else expanded.add(id);
        return { expanded };
      }),

    toggleFolder: (id, wsId) =>
      updateScope(bucketId(wsId), (state) => {
        if (!state.folderById.has(id)) return null;
        const expandedFolders = new Set(state.expandedFolders);
        if (expandedFolders.has(id)) expandedFolders.delete(id);
        else expandedFolders.add(id);
        return { expandedFolders };
      }),

    toggleGraph: (id, wsId) =>
      updateScope(bucketId(wsId), (state) => {
        if (!state.byId.has(id)) return null;
        const graphExpanded = new Set(state.graphExpanded);
        if (graphExpanded.has(id)) graphExpanded.delete(id);
        else graphExpanded.add(id);
        return { graphExpanded };
      }),

    expandAll: (wsId) =>
      updateScope(bucketId(wsId), (state) => ({
        expanded: new Set(state.nodes.map((node) => node.id)),
      })),

    collapseAll: (wsId) => writeScope(bucketId(wsId), { expanded: new Set() }),

    notePanelVisible: (panelId, visible, wsId) => {
      const key = bucketId(wsId);
      const rt = runtimeOf(key);
      const wasOpen = rt.visiblePanels.size > 0;
      if (visible) rt.visiblePanels.add(panelId);
      else rt.visiblePanels.delete(panelId);
      const open = rt.visiblePanels.size > 0;
      if (open && !wasOpen) return get().refreshFromDisk(wsId);
      return Promise.resolve();
    },

    clearWorkspace: (wsId) => {
      if (!wsId) return;
      const rt = runtimes.get(wsId);
      if (rt) {
        disposeRuntime(rt);
        runtimes.delete(wsId);
      }
      set((state) => {
        if (!(wsId in state.byWorkspace)) return state;
        const next = { ...state.byWorkspace };
        delete next[wsId];
        return { byWorkspace: next };
      });
    },
  };
});

function folderContains(
  ancestorId: string,
  maybeChild: string | null,
  folders: KnowledgeFolder[],
): boolean {
  const byId = new Map(folders.map((folder) => [folder.id, folder]));
  let current = maybeChild;
  const seen = new Set<string>();
  while (current && !seen.has(current)) {
    if (current === ancestorId) return true;
    seen.add(current);
    current = byId.get(current)?.parentId ?? null;
  }
  return false;
}

export function knowledgeRefState(
  state: Pick<KnowledgeBucket, "refsByNode">,
  nodeId: string | undefined | null,
  refKey: string,
): KnowledgeRefState | undefined {
  if (!nodeId) return undefined;
  return (state.refsByNode.get(nodeId) ?? NO_REFS).get(refKey);
}

export function lookupKnowledgeNodeByPath(
  state: Pick<KnowledgeBucket, "byLogicalPath" | "visibility">,
  rawPath: string,
): KnowledgeNode | undefined {
  const norm = normalizeRefPath(rawPath);
  if (norm.startsWith(`${KNOWLEDGE_PUBLIC_ROOT}/`)) {
    return state.byLogicalPath.get(norm);
  }
  if (
    state.visibility === "private" &&
    norm.startsWith(`${KNOWLEDGE_PRIVATE_ROOT}/`)
  ) {
    const rest = norm.slice(`${KNOWLEDGE_PRIVATE_ROOT}/`.length);
    return state.byLogicalPath.get(`${KNOWLEDGE_PUBLIC_ROOT}/${rest}`);
  }
  return undefined;
}

export function resolveKnowledgeDiskPath(
  state: Pick<KnowledgeBucket, "visibility">,
  rawPath: string,
): string {
  const norm = normalizeRefPath(rawPath);
  if (
    state.visibility === "private" &&
    norm.startsWith(`${KNOWLEDGE_PUBLIC_ROOT}/`)
  ) {
    return `${KNOWLEDGE_PRIVATE_ROOT}/${norm.slice(`${KNOWLEDGE_PUBLIC_ROOT}/`.length)}`;
  }
  return norm;
}

export function ensureKnowledgeLoaded(wsId?: string): void {
  const key = bucketId(wsId);
  const rt = runtimeOf(key);
  if (!rt.hydrated && !rt.loadInflight) {
    void useKnowledgeStore.getState().load(wsId);
  }
}

export function resetKnowledgeSyncForTests(): void {
  for (const rt of runtimes.values()) {
    disposeRuntime(rt);
  }
  runtimes.clear();
}
