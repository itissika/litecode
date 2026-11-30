import {
  type MouseEvent,
  type ReactNode,
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  ArrowDown,
  ArrowUp,
  CaretDown,
  CaretRight,
  Check,
  Copy,
  GitBranch,
  GitCommit,
  Minus,
  Plus,
  ArrowCounterClockwise,
} from "@phosphor-icons/react";

import { GitCommitGraph } from "./GitCommitGraph";
import type { GitCommitInfo, GitFile } from "../api/workspace";
import { FoldCard } from "./FoldCard";
import { FOLDCARD_HEADER_TONE } from "./FoldCard";
import { ListRow } from "./ui/ListRow";
import { Popover } from "./ui/Popover";
import { useConfirmDialog } from "./ui/useConfirmDialog";
import { useEditorStore } from "../stores/editorStore";
import {
  actionTargetPaths,
  getGitBucket,
  gitRowId,
  useGitStore,
  type GitBucket,
  type GitSection,
} from "../stores/gitStore";
import {
  buildGitTree,
  descendantFiles,
  visibleFileIds,
  type GitTreeNode,
} from "../lib/gitTree";
import {
  GIT_GRAPH_ROW_HEIGHT,
  graphWidth,
  layoutGitGraph,
  maxLanesForWidth,
} from "../lib/gitGraph";
import { fileNameFromPath } from "../utils/language";
import { FolderIcon, getFileIcon } from "../utils/fileIcon";
import { gitStatusColor, gitStatusLabel } from "../lib/gitStatus";
import { useVerticalSplit } from "../lib/useVerticalSplit";

import { useDockWorkspaceId } from "../lib/panelVisibility";

const SPLIT_KEY = "litecode-git-split";
const SPLIT_DEFAULT = 0.55;

/**
 * The dock's own workspace. Every read and every RPC of this panel targets it:
 * a Source Control panel on a background workspace must never show or commit
 * the foreground repository.
 */
const GitScope = createContext<string | undefined>(undefined);

function useGitScope(): string | undefined {
  return useContext(GitScope);
}

function useScopedGit<T>(pick: (bucket: GitBucket) => T): T {
  const wsId = useGitScope();
  return useGitStore((state) => pick(getGitBucket(state, wsId)));
}

function IconBtn({
  title,
  disabled,
  onClick,
  children,
}: {
  title: string;
  disabled?: boolean;
  onClick: (e: MouseEvent) => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      title={title}
      disabled={disabled}
      onClick={onClick}
      className="rounded p-0.5 text-(--_dk-text-muted) hover:bg-(--_dk-ix-bg-selected) hover:text-(--_dk-text-secondary) disabled:opacity-40"
    >
      {children}
    </button>
  );
}

function FileActions({
  section,
  paths,
  mutating,
}: {
  section: GitSection;
  paths: string[];
  mutating: boolean;
}) {
  const stagePaths = useGitStore((s) => s.stagePaths);
  const unstagePaths = useGitStore((s) => s.unstagePaths);
  const restorePaths = useGitStore((s) => s.restorePaths);
  const wsId = useGitScope();
  const { confirm, dialog } = useConfirmDialog();

  const confirmDiscard = async (): Promise<boolean> => {
    if (paths.length === 0) return false;
    const preview = paths.slice(0, 8).join("\n");
    const extra = paths.length > 8 ? `\n…and ${paths.length - 8} more` : "";
    return confirm({
      title: "Discard changes",
      body: `Discard changes to:\n${preview}${extra}`,
      danger: true,
      confirmLabel: "Discard",
      cancelLabel: "Cancel",
    });
  };

  return (
    <>
      <span className="hidden shrink-0 gap-0.5 group-hover:flex">
      {section === "changes" ? (
        <IconBtn
          title="Stage"
          disabled={mutating || paths.length === 0}
          onClick={(e) => {
            e.stopPropagation();
            void stagePaths(paths, wsId);
          }}
        >
          <Plus size={12} />
        </IconBtn>
      ) : (
        <IconBtn
          title="Unstage"
          disabled={mutating || paths.length === 0}
          onClick={(e) => {
            e.stopPropagation();
            void unstagePaths(paths, wsId);
          }}
        >
          <Minus size={12} />
        </IconBtn>
      )}
      <IconBtn
        title="Discard"
        disabled={mutating || paths.length === 0}
        onClick={async (e) => {
          e.stopPropagation();
          if (!(await confirmDiscard())) return;
          void restorePaths(paths, wsId);
        }}
      >
        <ArrowCounterClockwise size={12} />
      </IconBtn>
      </span>
      {dialog}
    </>
  );
}

function TreeNodes({
  nodes,
  section,
  depth,
  collapsed,
  toggleCollapsed,
  visible,
}: {
  nodes: GitTreeNode[];
  section: GitSection;
  depth: number;
  collapsed: Set<string>;
  toggleCollapsed: (path: string) => void;
  visible: string[];
}) {
  return (
    <>
      {nodes.map((node) =>
        node.kind === "dir" ? (
          <DirRow
            key={`dir:${node.path}`}
            node={node}
            section={section}
            depth={depth}
            collapsed={collapsed}
            toggleCollapsed={toggleCollapsed}
            visible={visible}
          />
        ) : (
          <FileRow
            key={gitRowId(section, node.file.path)}
            file={node.file}
            section={section}
            depth={depth}
            visible={visible}
          />
        ),
      )}
    </>
  );
}

function DirRow({
  node,
  section,
  depth,
  collapsed,
  toggleCollapsed,
  visible,
}: {
  node: Extract<GitTreeNode, { kind: "dir" }>;
  section: GitSection;
  depth: number;
  collapsed: Set<string>;
  toggleCollapsed: (path: string) => void;
  visible: string[];
}) {
  const mutating = useScopedGit((bucket) => bucket.mutating);
  const open = !collapsed.has(node.path);
  const files = descendantFiles(node);
  const paths = files.map((f) => f.path);
  const Caret = open ? CaretDown : CaretRight;

  return (
    <div>
      <ListRow
        size="tree-compact"
        inset={8 + depth * 12}
        transition={false}
        className="group cursor-pointer text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-selected)/50"
        onClick={() => toggleCollapsed(node.path)}
      >
        <Caret size={10} className="shrink-0 text-(--_dk-text-muted)" />
        <FolderIcon size={14} className="shrink-0" />
        <span className="min-w-0 flex-1 truncate">{node.name}</span>
        <FileActions section={section} paths={paths} mutating={mutating} />
      </ListRow>
      {open && (
        <TreeNodes
          nodes={node.children}
          section={section}
          depth={depth + 1}
          collapsed={collapsed}
          toggleCollapsed={toggleCollapsed}
          visible={visible}
        />
      )}
    </div>
  );
}

function FileRow({
  section,
  file,
  depth,
  visible,
}: {
  section: GitSection;
  file: GitFile;
  depth: number;
  visible: string[];
}) {
  const id = gitRowId(section, file.path);
  const wsId = useGitScope();
  const selected = useScopedGit((bucket) => bucket.selected.has(id));
  const allSelected = useScopedGit((bucket) => bucket.selected);
  const select = useGitStore((s) => s.select);
  const mutating = useScopedGit((bucket) => bucket.mutating);
  const openFile = useEditorStore((s) => s.openFile);
  const Icon = getFileIcon(fileNameFromPath(file.path));
  const targets = actionTargetPaths(allSelected, section, file.path);
  const letter = gitStatusLabel(file);

  const onClick = (e: MouseEvent) => {
    select(id, {
      additive: e.ctrlKey || e.metaKey,
      range: e.shiftKey,
      visible,
      workspaceId: wsId,
    });
    if (e.ctrlKey || e.metaKey || e.shiftKey) return;
    void openFile(file.path, wsId);
  };

  return (
    <ListRow
      role="option"
      aria-selected={selected}
      size="tree-compact"
      inset={8 + depth * 12}
      transition={false}
      onClick={onClick}
      className={`group cursor-pointer ${
        selected
          ? "bg-(--_dk-ix-bg-selected) text-(--_dk-text-secondary)"
          : "text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-selected)/50"
      }`}
      title={file.orig_path ? `${file.orig_path} → ${file.path}` : file.path}
    >
      <span className={`w-3 shrink-0 font-mono ${gitStatusColor(letter)}`}>
        {letter}
      </span>
      <Icon size={14} className="shrink-0" />
      <span className="min-w-0 flex-1 truncate">
        {fileNameFromPath(file.path)}
      </span>
      <FileActions section={section} paths={targets} mutating={mutating} />
    </ListRow>
  );
}

function ChangeGroup({
  section,
  files,
  label,
  headerActionTitle,
  onHeaderAction,
  collapsed,
  toggleCollapsed,
}: {
  section: GitSection;
  files: GitFile[];
  label: string;
  headerActionTitle: string;
  onHeaderAction: () => void;
  collapsed: Set<string>;
  toggleCollapsed: (path: string) => void;
}) {
  const mutating = useScopedGit((bucket) => bucket.mutating);
  const tree = useMemo(() => buildGitTree(files), [files]);
  const visible = useMemo(
    () => visibleFileIds(tree, section, collapsed, gitRowId),
    [tree, section, collapsed],
  );

  return (
    <FoldCard
      id={`git-${section}`}
      defaultOpen
      className="git-foldcard"
      label={
        <span className="flex min-w-0 flex-1 items-center gap-1">
          <span className={`${FOLDCARD_HEADER_TONE} min-w-0 flex-1 truncate`}>
            {label} ({files.length})
          </span>
          <IconBtn
            title={headerActionTitle}
            disabled={mutating}
            onClick={(e) => {
              e.stopPropagation();
              onHeaderAction();
            }}
          >
            {section === "staged" ? <Minus size={12} /> : <Plus size={12} />}
          </IconBtn>
        </span>
      }
    >
      <TreeNodes
        nodes={tree}
        section={section}
        depth={0}
        collapsed={collapsed}
        toggleCollapsed={toggleCollapsed}
        visible={visible}
      />
    </FoldCard>
  );
}

function CommitRow({
  commit,
  branch,
  graphWidthPx,
  selected,
  onSelect,
}: {
  commit: GitCommitInfo;
  branch: string | null;
  graphWidthPx: number;
  selected: boolean;
  onSelect: () => void;
}) {
  const [copied, setCopied] = useState(false);

  const copySha = async () => {
    try {
      await navigator.clipboard.writeText(commit.sha);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      /* clipboard unavailable */
    }
  };

  return (
    <Popover
      triggerOn="click"
      width={320}
      placement="down-left"
      gap={4}
      className="block"
      panelClassName="rounded"
      trigger={({ toggle }) => (
        <div
          className={`flex cursor-pointer items-center pr-2 text-dk-xs text-(--_dk-text-secondary) transition-[transform,background-color] duration-150 hover:scale-[1.02] hover:bg-(--_dk-ix-bg-selected)/50 hover:text-(--_dk-text-primary) active:scale-[0.98] active:opacity-70 ${
            selected ? "bg-(--_dk-ix-bg-selected)/40" : ""
          }`}
          style={{ height: GIT_GRAPH_ROW_HEIGHT, paddingLeft: graphWidthPx }}
          onClick={() => {
            onSelect();
            toggle();
          }}
        >
          <div className="flex min-w-0 flex-1 gap-1.5">
            <span className="max-w-[45%] shrink-0 truncate text-(--_dk-text-muted)">
              {commit.author}
            </span>
            <span className="min-w-0 truncate">{commit.subject}</span>
          </div>
        </div>
      )}
    >
      <div className="p-2.5 text-dk-xs text-(--_dk-text-secondary)">
        {branch && (
          <div className="mb-1.5 flex items-center">
            <span className="inline-flex max-w-full items-center gap-1 rounded-full border border-(--_dk-line-visible) px-2 py-0.5 text-[10px] text-(--_dk-text-muted)">
              <GitBranch size={10} className="shrink-0" />
              <span className="truncate">{branch}</span>
            </span>
          </div>
        )}
        <div className="flex items-center gap-1.5">
          <span className="truncate font-mono text-(--_dk-text-primary)">
            {commit.sha.slice(0, 7)}
          </span>
          <button
            type="button"
            onClick={() => void copySha()}
            aria-label={copied ? "Copied" : "Copy commit sha"}
            title={copied ? "Copied" : "Copy full sha"}
            className="shrink-0 rounded p-0.5 text-(--_dk-text-muted) transition-colors hover:bg-(--_dk-ix-bg-selected) hover:text-(--_dk-text-secondary)"
          >
            {copied ? (
              <Check size={12} weight="bold" aria-hidden />
            ) : (
              <Copy size={12} aria-hidden />
            )}
          </button>
        </div>
        <div className="mt-1.5 font-medium leading-snug text-(--_dk-text-primary)">
          {commit.subject}
        </div>
        <div className="mt-1 text-(--_dk-text-muted)">
          {commit.author} · {commit.date}
        </div>
        {commit.body && (
          <div className="mt-1.5 max-h-48 overflow-auto whitespace-pre-wrap leading-relaxed text-(--_dk-text-secondary)">
            {commit.body}
          </div>
        )}
      </div>
    </Popover>
  );
}

function CommitsPane({
  commits,
  branch,
}: {
  commits: GitCommitInfo[];
  branch: string | null;
}) {
  const paneRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [selectedSha, setSelectedSha] = useState<string | null>(null);

  useEffect(() => {
    const el = paneRef.current;
    if (!el) return;
    const measure = () => setWidth(el.clientWidth);
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const layout = useMemo(
    () =>
      layoutGitGraph(
        commits.map((c) => ({ sha: c.sha, parents: c.parents ?? [] })),
      ),
    [commits],
  );
  const maxLanes = maxLanesForWidth(width);
  const graphWidthPx = graphWidth(layout.laneCount, maxLanes);

  return (
    <div ref={paneRef} className="h-full min-h-0">
      <div className="px-2 py-1 text-dk-xs uppercase tracking-wide text-(--_dk-text-muted)">
        Commits
      </div>
      {commits.length === 0 ? (
        <div className="px-2 py-2 text-(--_dk-text-muted)">No commits yet</div>
      ) : (
        <div className="relative">
          <GitCommitGraph layout={layout} maxLanes={maxLanes} />
          {commits.map((c) => (
            <CommitRow
              key={c.sha}
              commit={c}
              branch={branch}
              graphWidthPx={graphWidthPx}
              selected={c.sha === selectedSha}
              onSelect={() => setSelectedSha(c.sha)}
            />
          ))}
        </div>
      )}
    </div>
  );
}

export function GitPanel() {
  const workspaceId = useDockWorkspaceId();
  const wsId = workspaceId === "" ? undefined : workspaceId;
  return (
    <GitScope.Provider value={wsId}>
      <GitPanelScoped wsId={wsId} />
    </GitScope.Provider>
  );
}

function GitPanelScoped({ wsId }: { wsId: string | undefined }) {
  const status = useScopedGit((bucket) => bucket.status);
  const commits = useScopedGit((bucket) => bucket.commits);
  const message = useScopedGit((bucket) => bucket.message);
  const loading = useScopedGit((bucket) => bucket.loading);
  const mutating = useScopedGit((bucket) => bucket.mutating);
  const error = useScopedGit((bucket) => bucket.error);
  const refresh = useGitStore((s) => s.refresh);

  useEffect(() => {
    // Scoped: a background panel refreshes its own worktree, never the front one.
    void refresh({ silent: false }, wsId);
  }, [refresh, wsId]);

  return (
    <GitPanelView
      status={status}
      commits={commits}
      message={message}
      loading={loading}
      mutating={mutating}
      error={error}
    />
  );
}

/** Pure view: the values above already belong to this dock's workspace. */
function GitPanelView({
  status,
  commits,
  message,
  loading,
  mutating,
  error,
}: {
  status: GitBucket["status"];
  commits: GitCommitInfo[];
  message: string;
  loading: boolean;
  mutating: boolean;
  error: string | null;
}) {
  const wsId = useGitScope();
  const setMessage = useGitStore((s) => s.setMessage);
  const stagePaths = useGitStore((s) => s.stagePaths);
  const unstagePaths = useGitStore((s) => s.unstagePaths);
  const commit = useGitStore((s) => s.commit);
  const pull = useGitStore((s) => s.pull);
  const push = useGitStore((s) => s.push);
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());
  const { split, paneRef, onSplitterDown } = useVerticalSplit(
    SPLIT_KEY,
    SPLIT_DEFAULT,
  );

  const toggleCollapsed = useCallback((path: string) => {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  }, []);

  const busy = mutating;
  const hasChanges = status.staged.length > 0 || status.changes.length > 0;
  const canCommit = !busy && hasChanges && message.trim().length > 0;
  const commitTitle = !message.trim()
    ? "Write a commit message first"
    : status.staged.length === 0
      ? hasChanges
        ? "Stage all changes and commit"
        : "Nothing to commit"
      : "Commit (Ctrl+Enter)";
  const upstream =
    status.upstream_ahead || status.upstream_behind
      ? ` ↑${status.upstream_ahead} ↓${status.upstream_behind}`
      : "";

  if (!status.is_repo && !loading) {
    return (
      <div className="flex h-full flex-col text-dk-xs text-(--_dk-text-muted)">
        <div className="px-3 py-3">This workspace is not a git repository.</div>
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col text-dk-xs">
      <div className="panel-head">
        <GitBranch size={12} className="shrink-0 text-(--_dk-text-muted)" />
        <span className="panel-head-title">
          {status.branch ?? "HEAD"}
          {upstream}
        </span>
        <span className="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            title="Pull"
            disabled={busy}
            onClick={() => void pull(wsId)}
            className="panel-head-button"
          >
            <ArrowDown size={12} />
          </button>
          <button
            type="button"
            title="Push"
            disabled={busy}
            onClick={() => void push(wsId)}
            className="panel-head-button"
          >
            <ArrowUp size={12} />
          </button>
        </span>
      </div>

      {error && (
        <div className="border-b border-(--_dk-red-500) px-2 py-1 text-(--_dk-red-500)">
          {error}
        </div>
      )}

      <div className="shrink-0 border-b border-(--_dk-line) p-2">
        <div className="relative">
          <textarea
            value={message}
            onChange={(e) => setMessage(e.target.value, wsId)}
            placeholder="Message (Ctrl+Enter to commit)"
            rows={3}
            className="block w-full resize-none rounded border border-(--_dk-line-visible) bg-transparent px-2 py-1 pr-8 text-(--_dk-text-secondary) outline-none"
            onKeyDown={(e) => {
              if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
                e.preventDefault();
                if (canCommit) void commit(wsId);
              }
            }}
          />
          <button
            type="button"
            title={commitTitle}
            aria-label="Commit"
            disabled={!canCommit}
            onClick={() => void commit(wsId)}
            className="absolute right-1.5 bottom-1.5 flex h-6 w-6 items-center justify-center rounded-md bg-(--_dk-ix-bg-selected) text-(--_dk-text-muted) transition-[background-color,color,transform] hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-primary) active:scale-90 disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-(--_dk-ix-bg-selected) disabled:hover:text-(--_dk-text-muted) disabled:active:scale-100"
          >
            <GitCommit size={14} />
          </button>
        </div>
      </div>

      <div ref={paneRef} className="flex min-h-0 flex-1 flex-col">
        <div className="min-h-0 overflow-auto" style={{ flex: split }}>
          <div className="px-1 py-1">
            {!hasChanges ? (
              <div className="px-2 py-3 text-(--_dk-text-muted)">
                No changes
              </div>
            ) : (
              <>
                {status.staged.length > 0 && (
                  <ChangeGroup
                    section="staged"
                    files={status.staged}
                    label="Staged Changes"
                    headerActionTitle="Unstage All Changes"
                    onHeaderAction={() =>
                      void unstagePaths(status.staged.map((f) => f.path), wsId)
                    }
                    collapsed={collapsed}
                    toggleCollapsed={toggleCollapsed}
                  />
                )}
                {status.changes.length > 0 && (
                  <ChangeGroup
                    section="changes"
                    files={status.changes}
                    label="Changes"
                    headerActionTitle="Stage All Changes"
                    onHeaderAction={() =>
                      void stagePaths(status.changes.map((f) => f.path), wsId)
                    }
                    collapsed={collapsed}
                    toggleCollapsed={toggleCollapsed}
                  />
                )}
              </>
            )}
          </div>
        </div>

        <div
          role="separator"
          aria-orientation="horizontal"
          className="h-1 shrink-0 cursor-ns-resize bg-(--_dk-line) hover:bg-(--_dk-text-muted)"
          onMouseDown={onSplitterDown}
        />

        <div className="min-h-0 overflow-auto" style={{ flex: 1 - split }}>
          <CommitsPane commits={commits} branch={status.branch} />
        </div>
      </div>
    </div>
  );
}
