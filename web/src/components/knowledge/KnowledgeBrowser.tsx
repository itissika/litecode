import { useEffect, useMemo, useRef, useState } from "react";
import { FileText } from "@phosphor-icons/react";

import i18n from "../../i18n";
import { ContextMenu, type ContextMenuItem } from "../ui/ContextMenu";
import { useConfirmDialog } from "../ui/useConfirmDialog";
import { ListRow } from "../ui/ListRow";
import { normalizeKey } from "../../lib/knowledge/markers";
import { revealKnowledgeNode } from "../../lib/knowledge/panel";
import {
  isVisibleInScrollParent,
  nearestScrollDelta,
} from "../../lib/knowledge/scrollVisible";
import {
  knowledgeAttentionWarnings,
  knowledgeTitleTone,
} from "../../lib/knowledge/validate";
import type {
  KnowledgeIssue,
  KnowledgeNode,
  KnowledgeUnknownFile,
} from "../../lib/knowledge/types";
import {
  getKnowledgeBucket,
  useKnowledgeStore,
} from "../../stores/knowledgeStore";
import { useDockWorkspaceId } from "../../lib/panelVisibility";
import { getFileIcon, FolderIcon } from "../../utils/fileIcon";
import { KnowledgeAttentionIcon } from "./KnowledgeAttentionIcon";

const NO_ISSUES: KnowledgeIssue[] = [];

type CreateDraft = { kind: "folder" | "node"; parentId: string | null };

type MenuTarget =
  | { kind: "root" }
  | { kind: "folder"; id: string; name: string }
  | { kind: "node"; id: string; name: string };

type DragPayload = { kind: "node" | "folder"; id: string };

const DRAG_MIME = "application/x-litecode-knowledge";

function readDrag(event: React.DragEvent): DragPayload | null {
  const raw = event.dataTransfer.getData(DRAG_MIME);
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as DragPayload;
    if (parsed.kind !== "node" && parsed.kind !== "folder") return null;
    if (!parsed.id) return null;
    return parsed;
  } catch {
    return null;
  }
}

function writeDrag(event: React.DragEvent, payload: DragPayload) {
  event.dataTransfer.effectAllowed = "move";
  event.dataTransfer.setData(DRAG_MIME, JSON.stringify(payload));
}

function carriesDrag(event: React.DragEvent): boolean {
  return Array.from(event.dataTransfer.types).includes(DRAG_MIME);
}

function createError(result: string): string {
  if (result === "duplicate") return "Already exists";
  if (result === "invalid") return "Invalid";
  return "Couldn't write";
}

function KnowledgeCard({
  node,
  depth,
  sideFlashPulse,
  onMenu,
  onDragHover,
  onDrop,
}: {
  node: KnowledgeNode;
  depth: number;
  sideFlashPulse: number;
  onMenu: (event: React.MouseEvent, target: MenuTarget) => void;
  onDragHover: (folderId: string | null) => void;
  onDrop: (event: React.DragEvent, folderId: string | null) => void;
}) {
  const wsScope = useDockWorkspaceId() || undefined;
  const focused = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).focusedId === node.id,
  );
  const flashId = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).flashId,
  );
  const flashing = flashId === node.id && sideFlashPulse > 0;
  const issues = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).issuesByNode.get(node.id) ?? NO_ISSUES,
  );
  const titleTone = knowledgeTitleTone(issues, node.status);
  const warnings = knowledgeAttentionWarnings(issues);
  const key = normalizeKey(node.key);

  return (
    <ListRow
      data-knowledge-id={node.id}
      size="tree"
      depth={depth}
      guides
      className={[
        "knowledge-card cursor-default text-(--_dk-text-secondary) truncate",
        focused ? "is-focused" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      title={key}
      onClick={() => revealKnowledgeNode(node.id)}
      draggable
      onDragStart={(event) => {
        event.stopPropagation();
        writeDrag(event, { kind: "node", id: node.id });
      }}
      onDragOver={(event) => {
        if (!carriesDrag(event)) return;
        event.preventDefault();
        event.stopPropagation();
        event.dataTransfer.dropEffect = "move";
        onDragHover(node.folderId ?? null);
      }}
      onDrop={(event) => onDrop(event, node.folderId ?? null)}
      onContextMenu={(event) =>
        onMenu(event, { kind: "node", id: node.id, name: key })
      }
    >
      {flashing ? (
        <span key={sideFlashPulse} className="knowledge-flash" aria-hidden />
      ) : null}
      <span className="w-4 shrink-0" aria-hidden />
      <FileText
        size={16}
        weight="regular"
        aria-hidden
        className="h-4 w-4 shrink-0 select-none text-(--_dk-text-muted)"
      />
      <span className="knowledge-card-label min-w-0 flex-1">
        <span
          className={[
            "knowledge-card-title knowledge-node-title truncate",
            titleTone ? `is-${titleTone}` : "text-(--_dk-text-primary)",
          ]
            .filter(Boolean)
            .join(" ")}
          title={
            titleTone === "error"
              ? "Reference problem"
              : titleTone === "pending"
                ? "Pending review"
                : undefined
          }
        >
          {key}
        </span>
        <span className="ml-auto flex shrink-0 items-center">
          <KnowledgeAttentionIcon warnings={warnings} />
        </span>
      </span>
    </ListRow>
  );
}

function KnowledgeUnknownRow({
  file,
  depth,
}: {
  file: KnowledgeUnknownFile;
  depth: number;
}) {
  const Glyph = getFileIcon(file.name);
  return (
    <ListRow
      size="tree"
      depth={depth}
      guides
      className="text-(--_dk-text-muted)"
      title="Unrecognized"
    >
      <span className="w-4 shrink-0" aria-hidden />
      <Glyph
        size={16}
        weight="regular"
        aria-hidden
        className="h-4 w-4 shrink-0 select-none text-(--_dk-text-muted)"
      />
      <span className="truncate">?{file.name}</span>
    </ListRow>
  );
}

function belongsToFolder(
  folderId: string | null | undefined,
  parentId: string | null,
  known: Set<string>,
): boolean {
  const resolved =
    folderId != null && known.has(folderId) ? folderId : null;
  return resolved === parentId;
}

function KnowledgeCreateRow({
  draft,
  depth,
  onDone,
}: {
  draft: CreateDraft;
  depth: number;
  onDone: (source: CreateDraft) => void;
}) {
  const createFolder = useKnowledgeStore((s) => s.createFolder);
  const createNode = useKnowledgeStore((s) => s.createNode);
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const finished = useRef(false);

  async function submit(raw: string) {
    if (finished.current) return;
    const value = raw.trim();
    if (!value) {
      finished.current = true;
      onDone(draft);
      return;
    }
    const result =
      draft.kind === "folder"
        ? await createFolder(draft.parentId, value)
        : await createNode(draft.parentId, value);
    if (finished.current) return;
    if (result === "ok") {
      finished.current = true;
      onDone(draft);
      return;
    }
    setError(createError(result));
  }

  const Glyph = draft.kind === "folder" ? FolderIcon : getFileIcon("untitled");

  return (
    <ListRow
      size="tree"
      depth={depth}
      guides
      className="knowledge-create-row text-(--_dk-text-muted)"
    >
      <span className="w-4 shrink-0" aria-hidden />
      <Glyph
        size={16}
        weight="regular"
        aria-hidden
        className="h-4 w-4 shrink-0 select-none text-(--_dk-text-muted)"
      />
      <input
        autoFocus
        className="knowledge-create-input min-w-0 flex-1 rounded border border-(--_dk-accent-hover) bg-(--_dk-root) px-1 py-0 text-sm text-(--_dk-text-primary) outline-none"
        aria-label={draft.kind === "folder" ? "Folder name" : "Node key"}
        aria-invalid={error != null}
        title={error ?? undefined}
        placeholder={draft.kind === "folder" ? "folder" : "node"}
        value={name}
        onChange={(event) => {
          setName(event.target.value);
          setError(null);
        }}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            void submit(name);
          } else if (event.key === "Escape") {
            event.preventDefault();
            finished.current = true;
            onDone(draft);
          }
        }}
        onBlur={() => {
          void submit(name);
        }}
      />
    </ListRow>
  );
}

function KnowledgeFolderBranch({
  parentId,
  depth,
  flashId,
  sideFlashPulse,
  draft,
  dropId,
  onCreate,
  onCancelCreate,
  onMenu,
  onDragHover,
  onDrop,
}: {
  parentId: string | null;
  depth: number;
  flashId: string | null;
  sideFlashPulse: number;
  draft: CreateDraft | null;
  dropId: string | null;
  onCreate: (kind: CreateDraft["kind"], parentId: string | null) => void;
  onCancelCreate: (source: CreateDraft) => void;
  onMenu: (event: React.MouseEvent, target: MenuTarget) => void;
  onDragHover: (folderId: string | null) => void;
  onDrop: (event: React.DragEvent, folderId: string | null) => void;
}) {
  const wsScope = useDockWorkspaceId() || undefined;
  const folders = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).folders,
  );
  const nodes = useKnowledgeStore((s) => getKnowledgeBucket(s, wsScope).nodes);
  const unknown = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).unknown,
  );
  const expandedFolders = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).expandedFolders,
  );
  const toggleFolder = useKnowledgeStore((s) => s.toggleFolder);
  const known = useMemo(
    () => new Set(folders.map((folder) => folder.id)),
    [folders],
  );
  const childFolders = folders.filter((folder) =>
    belongsToFolder(folder.parentId, parentId, known),
  );
  const childNodes = nodes.filter((node) =>
    belongsToFolder(node.folderId, parentId, known),
  );
  const childUnknown = unknown.filter((file) =>
    belongsToFolder(file.folderId, parentId, known),
  );

  return (
    <>
      {draft?.parentId === parentId ? (
        <KnowledgeCreateRow
          draft={draft}
          depth={depth}
          onDone={onCancelCreate}
        />
      ) : null}
      {childFolders.map((folder) => {
        const open = expandedFolders.has(folder.id);
        return (
          <div key={folder.id} className="knowledge-folder">
            <ListRow
              as="button"
              size="tree"
              depth={depth}
              guides
              drop={dropId === folder.id ? "inside" : null}
              dropTone="outline"
              aria-expanded={open}
              draggable
              onClick={() => toggleFolder(folder.id)}
              onDragStart={(event) => {
                event.stopPropagation();
                writeDrag(event, { kind: "folder", id: folder.id });
              }}
              onDragOver={(event) => {
                if (!carriesDrag(event)) return;
                event.preventDefault();
                event.stopPropagation();
                event.dataTransfer.dropEffect = "move";
                onDragHover(folder.id);
              }}
              onDrop={(event) => onDrop(event, folder.id)}
              onContextMenu={(event) =>
                onMenu(event, {
                  kind: "folder",
                  id: folder.id,
                  name: folder.name,
                })
              }
              className="knowledge-folder-row flex-1 cursor-default text-left text-(--_dk-text-secondary) truncate"
            >
              <span
                className="w-4 shrink-0 text-center text-[10px] text-(--_dk-text-disabled)"
                aria-hidden
              >
                {open ? "▼" : "▶"}
              </span>
              <FolderIcon
                size={16}
                weight="regular"
                aria-hidden
                className="h-4 w-4 shrink-0 select-none text-(--_dk-text-muted)"
              />
              <span className="truncate">{folder.name}</span>
            </ListRow>
            {open ? (
              <KnowledgeFolderBranch
                parentId={folder.id}
                depth={depth + 1}
                flashId={flashId}
                sideFlashPulse={sideFlashPulse}
                draft={draft}
                dropId={dropId}
                onCreate={onCreate}
                onCancelCreate={onCancelCreate}
                onMenu={onMenu}
                onDragHover={onDragHover}
                onDrop={onDrop}
              />
            ) : null}
          </div>
        );
      })}
      {childNodes.map((node) => (
        <KnowledgeCard
          key={node.id}
          node={node}
          depth={depth}
          sideFlashPulse={flashId === node.id ? sideFlashPulse : 0}
          onMenu={onMenu}
          onDragHover={onDragHover}
          onDrop={onDrop}
        />
      ))}
      {childUnknown.map((file) => (
        <KnowledgeUnknownRow key={file.path} file={file} depth={depth} />
      ))}
    </>
  );
}

export function KnowledgeBrowser() {
  const wsScope = useDockWorkspaceId() || undefined;
  const { confirm, dialog } = useConfirmDialog();
  const load = useKnowledgeStore((s) => s.load);
  const loading = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).loading,
  );
  const error = useKnowledgeStore((s) => getKnowledgeBucket(s, wsScope).error);
  const nodeCount = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).nodes.length,
  );
  const flashId = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).flashId,
  );
  const flashNonce = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).flashNonce,
  );
  useEffect(() => {
    void load(wsScope);
  }, [load, wsScope]);
  useEffect(() => {
    const clear = () => setDropId(null);
    window.addEventListener("dragend", clear);
    return () => window.removeEventListener("dragend", clear);
  }, []);
  const listRef = useRef<HTMLDivElement>(null);
  const [sideFlashPulse, setSideFlashPulse] = useState(0);
  const [draft, setDraft] = useState<CreateDraft | null>(null);
  const [menu, setMenu] = useState<
    (MenuTarget & { x: number; y: number }) | null
  >(null);
  const [dropId, setDropId] = useState<string | null>(null);
  const toggleFolder = useKnowledgeStore((s) => s.toggleFolder);
  const expandedFolders = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).expandedFolders,
  );
  const deleteNode = useKnowledgeStore((s) => s.deleteNode);
  const deleteFolder = useKnowledgeStore((s) => s.deleteFolder);
  const moveNode = useKnowledgeStore((s) => s.moveNode);
  const moveFolder = useKnowledgeStore((s) => s.moveFolder);
  const visibility = useKnowledgeStore(
    (s) => getKnowledgeBucket(s, wsScope).visibility,
  );
  const setVisibility = useKnowledgeStore((s) => s.setVisibility);

  function startCreate(kind: CreateDraft["kind"], parentId: string | null) {
    if (parentId && !expandedFolders.has(parentId)) toggleFolder(parentId);
    setDraft({ kind, parentId });
  }

  function openMenu(event: React.MouseEvent, target: MenuTarget) {
    event.preventDefault();
    event.stopPropagation();
    setMenu({ ...target, x: event.clientX, y: event.clientY });
  }

  async function dropOn(event: React.DragEvent, folderId: string | null) {
    event.preventDefault();
    event.stopPropagation();
    setDropId(null);
    const payload = readDrag(event);
    if (!payload) return;
    if (payload.kind === "node") await moveNode(payload.id, folderId);
    else await moveFolder(payload.id, folderId);
  }

  useEffect(() => {
    if (flashId == null) return;
    const container = listRef.current;
    if (!container) return;
    const el = container.querySelector(`[data-knowledge-id="${flashId}"]`);
    if (!el) return;
    const pulse = () => setSideFlashPulse((n) => n + 1);
    if (!isVisibleInScrollParent(container, el)) {
      const delta = nearestScrollDelta(
        container.getBoundingClientRect(),
        el.getBoundingClientRect(),
      );
      if (delta !== 0) {
        container.scrollTo({
          top: container.scrollTop + delta,
          behavior: "smooth",
        });
        const timer = window.setTimeout(pulse, 320);
        return () => window.clearTimeout(timer);
      }
    }
    pulse();
  }, [flashId, flashNonce]);

  return (
    <>
      <div className="flex shrink-0 items-center gap-1 border-b border-(--_dk-line) px-2 py-1.5">
        <span className="min-w-0 flex-1 text-dk-2xs uppercase tracking-wide text-(--_dk-text-muted)">
          Knowledge
        </span>
      </div>
      {error ? (
        <p className="shrink-0 px-2 py-1 text-dk-2xs text-(--_dk-text-muted)">
          {error}
        </p>
      ) : null}
      {loading && nodeCount === 0 ? (
        <p className="shrink-0 px-2 py-1 text-dk-2xs text-(--_dk-text-muted)">
          Reading knowledge…
        </p>
      ) : null}
      <div
        ref={listRef}
        className={[
          "knowledge-browser-list min-h-0 flex-1 overflow-y-auto py-1",
          dropId === ""
            ? "outline outline-1 outline-(--_dk-accent-hover)"
            : "",
        ]
          .filter(Boolean)
          .join(" ")}
        onDragOver={(event) => {
          if (!carriesDrag(event)) return;
          event.preventDefault();
          event.dataTransfer.dropEffect = "move";
          setDropId("");
        }}
        onDrop={(event) => void dropOn(event, null)}
        onContextMenu={(event) => {
          if (event.target !== event.currentTarget) return;
          openMenu(event, { kind: "root" });
        }}
      >
        <KnowledgeFolderBranch
          parentId={null}
          depth={0}
          flashId={flashId}
          sideFlashPulse={sideFlashPulse}
          draft={draft}
          dropId={dropId}
          onCreate={startCreate}
          onCancelCreate={(source) => {
            setDraft((current) => (current === source ? null : current));
          }}
          onMenu={openMenu}
          onDragHover={(folderId) => setDropId(folderId ?? "")}
          onDrop={(event, folderId) => void dropOn(event, folderId)}
        />
      </div>
      <div className="knowledge-visibility-bar">
        <button
          type="button"
          role="switch"
          aria-checked={visibility === "public"}
          className={visibility === "public" ? "btn-primary btn-xs" : "btn btn-xs"}
          title={
            visibility === "public"
              ? "knowledge/ at the workspace root, tracked by git"
              : ".litecode/knowledge, not in git"
          }
          onClick={() => {
            void setVisibility(visibility === "public" ? "private" : "public");
          }}
        >
          {visibility}
        </button>
      </div>
      {menu ? (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          onClose={() => setMenu(null)}
          items={menuItems(menu, {
            create: (kind, parentId) => {
              setMenu(null);
              startCreate(kind, parentId);
            },
            remove: () => {
              const target = menu;
              setMenu(null);
              if (target.kind === "node") {
                void confirm({
                  title: "Delete node",
                  body: `"${target.name}"? Its markdown file will be removed.`,
                  danger: true,
                  confirmLabel: i18n.t("common.delete"),
                  cancelLabel: i18n.t("common.cancel"),
                }).then((ok) => {
                  if (ok) void deleteNode(target.id);
                });
              } else if (target.kind === "folder") {
                void confirm({
                  title: "Delete folder",
                  body: `"${target.name}"? Nodes inside it will be removed too.`,
                  danger: true,
                  confirmLabel: i18n.t("common.delete"),
                  cancelLabel: i18n.t("common.cancel"),
                }).then((ok) => {
                  if (ok) void deleteFolder(target.id);
                });
              }
            },
          })}
        />
      ) : null}
      {dialog}
    </>
  );
}

function menuItems(
  target: MenuTarget,
  actions: {
    create: (kind: CreateDraft["kind"], parentId: string | null) => void;
    remove: () => void;
  },
): ContextMenuItem[] {
  if (target.kind === "node") {
    return [
      {
        id: "delete",
        label: "Delete Node",
        danger: true,
        restoreFocus: false,
        onClick: actions.remove,
      },
    ];
  }
  const parentId = target.kind === "folder" ? target.id : null;
  const items: ContextMenuItem[] = [
    {
      id: "folder",
      label: "New Folder",
      restoreFocus: false,
      onClick: () => actions.create("folder", parentId),
    },
    {
      id: "node",
      label: "New Node",
      restoreFocus: false,
      onClick: () => actions.create("node", parentId),
    },
  ];
  if (target.kind === "folder") {
    items.push(
      { id: "sep", separator: true },
      {
        id: "delete",
        label: "Delete Folder",
        danger: true,
        restoreFocus: false,
        onClick: actions.remove,
      },
    );
  }
  return items;
}
