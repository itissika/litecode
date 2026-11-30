import { create } from "zustand";

import {
  readFile,
  writeFile,
  type WorkspaceChangeKind,
} from "../api/workspace";
import {
  BINARY_FILE_MESSAGE,
  fileKindFromPath,
  isTextKind,
  type FileKind,
} from "../lib/fileKind";
import {
  WorkspaceRequestError,
  undisplayableStatus,
} from "../lib/workspaceError";
import { languageFromPath, fileNameFromPath } from "../utils/language";
import {
  isPreviewMarkdownPath,
  type MdEditorView,
} from "../utils/markdownView";
import { remapPathPrefix } from "../utils/path";
import {
  closePanel,
  openPanel,
  pinPanel,
  revealPanel,
} from "../dockview/workbench/commands";
import { activeDockviewWorkspace } from "../dockview/workbench/host";
import { onPanelRemoved } from "../dockview/workbench/events";
import { hasPanel, isTransientPanel } from "../dockview/workbench/queries";
import {
  FALLBACK_WORKSPACE_BUCKET,
  bucketId,
  readBucket,
} from "./workspaceScope";

export function externalPreviewId(path: string): string {
  return `external:${path}`;
}

export interface EditorTab {
  path: string;
  content: string;
  savedContent: string;
  dirty: boolean;
  language: string;
  loading: boolean;
  error: string | null;
  errorRetryable: boolean;
  kind: FileKind;
  diskRevision: number;
  external?: boolean;
  previewUrl?: string;
}

export interface EditorConflict {
  path: string;
  source: string;
}

export interface JumpLocation {
  path: string;
  line: number;
  column: number;
}

export interface OpenFileOptions {
  /** Keep the tab; default is a transient preview. */
  pin?: boolean;
}

export interface EditorWorkspaceBucket {
  tabs: EditorTab[];
  conflicts: Record<string, EditorConflict>;
  activePath: string | null;
  saving: boolean;
  pendingReveal: { path: string; line: number; column?: number } | null;
  mdViewByPath: Record<string, MdEditorView>;
  jumpBack: JumpLocation[];
  jumpForward: JumpLocation[];
}

const emptyEditorBucket = (): EditorWorkspaceBucket => ({
  tabs: [],
  conflicts: {},
  activePath: null,
  saving: false,
  pendingReveal: null,
  mdViewByPath: {},
  jumpBack: [],
  jumpForward: [],
});

export const EMPTY_EDITOR_BUCKET: EditorWorkspaceBucket = Object.freeze(
  emptyEditorBucket(),
) as EditorWorkspaceBucket;

interface EditorStore {
  byWorkspace: Record<string, EditorWorkspaceBucket>;

  openFile: (
    path: string,
    workspaceId?: string,
    options?: OpenFileOptions,
  ) => Promise<void>;
  ensureReadable: (path: string, workspaceId?: string) => Promise<void>;
  openFileAt: (
    path: string,
    line: number,
    column?: number,
    workspaceId?: string,
    options?: OpenFileOptions,
  ) => Promise<void>;
  consumePendingReveal: (workspaceId?: string) => {
    path: string;
    line: number;
    column?: number;
  } | null;
  pushJump: (from: JumpLocation, workspaceId?: string) => void;
  goJumpBack: (
    current?: JumpLocation,
    workspaceId?: string,
  ) => JumpLocation | null;
  goJumpForward: (
    current?: JumpLocation,
    workspaceId?: string,
  ) => JumpLocation | null;
  closeTab: (path: string, workspaceId?: string) => void;
  setActive: (path: string, workspaceId?: string) => void;
  setActivePath: (path: string | null, workspaceId?: string) => void;
  setContent: (path: string, content: string, workspaceId?: string) => void;
  pinEditor: (path: string, workspaceId?: string) => void;
  save: (path?: string, workspaceId?: string) => Promise<void>;
  reloadFromDisk: (path: string, workspaceId?: string) => Promise<void>;
  handleWorkspaceChange: (
    paths: string[],
    kind: WorkspaceChangeKind,
    workspaceId?: string,
  ) => Promise<void>;
  remapTabs: (from: string, to: string, workspaceId?: string) => void;
  closeDeleted: (path: string, workspaceId?: string) => void;
  clearConflict: (path: string, workspaceId?: string) => void;
  setMdView: (path: string, view: MdEditorView, workspaceId?: string) => void;
  openExternalPreview: (
    file: File,
    chip: string,
    workspaceId?: string,
  ) => Promise<void>;
  clearWorkspace: (workspaceId: string) => void;
}

export function getEditorBucket(
  state: Pick<EditorStore, "byWorkspace">,
  wsId?: string | null,
): EditorWorkspaceBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_EDITOR_BUCKET);
}

function makeTab(path: string, content: string, diskRevision = 0): EditorTab {
  return {
    path,
    content,
    savedContent: content,
    dirty: false,
    language: languageFromPath(path),
    loading: false,
    error: null,
    errorRetryable: false,
    kind: "text",
    diskRevision,
  };
}

function shellTab(path: string, kind: FileKind, diskRevision = 0): EditorTab {
  return {
    path,
    content: "",
    savedContent: "",
    dirty: false,
    language: languageFromPath(path),
    loading: kind === "text",
    error: kind === "binary" ? BINARY_FILE_MESSAGE : null,
    errorRetryable: false,
    kind,
    diskRevision,
  };
}

function failureTab(
  path: string,
  error: unknown,
  diskRevision: number,
): EditorTab {
  const message = error instanceof Error ? error.message : String(error);
  if (
    error instanceof WorkspaceRequestError &&
    undisplayableStatus(error.status)
  ) {
    return {
      ...shellTab(path, "binary", diskRevision),
      loading: false,
      error: message,
    };
  }
  const retryable =
    !(error instanceof WorkspaceRequestError) || error.retryable;
  return {
    ...shellTab(path, "text", diskRevision),
    loading: false,
    error: message,
    errorRetryable: retryable,
  };
}

const readableInflight = new Map<string, Promise<void>>();

function readableKey(path: string, workspaceId?: string): string {
  return `${bucketId(workspaceId)}::${path}`;
}

function dockScope(workspaceId?: string): string | undefined {
  if (workspaceId && workspaceId !== FALLBACK_WORKSPACE_BUCKET) {
    return workspaceId;
  }
  return activeDockviewWorkspace() ?? undefined;
}

function openEditorPanel(
  path: string,
  workspaceId: string | undefined,
  transient: boolean,
): void {
  const scope = dockScope(workspaceId);
  openPanel(
    {
      id: path,
      component: "editor",
      title: fileNameFromPath(path),
      tabComponent: "editor",
      params: { filePath: path },
      transient,
    },
    undefined,
    scope,
  );
}

function forgetEditorContent(path: string, workspaceId?: string): void {
  // A stale in-flight load never re-inserts the tab.
  readableInflight.delete(readableKey(path, workspaceId));
  const key = bucketId(workspaceId);
  const bucket = useEditorStore.getState().byWorkspace[key];
  const leaving = bucket?.tabs.find((tab) => tab.path === path);
  if (!leaving) return;
  if (leaving.previewUrl) URL.revokeObjectURL(leaving.previewUrl);
  useEditorStore.setState((s) => {
    const prev = s.byWorkspace[key];
    if (!prev) return s;
    const idx = prev.tabs.findIndex((t) => t.path === path);
    if (idx < 0) return s;
    const nextTabs = prev.tabs.filter((t) => t.path !== path);
    let nextActive = prev.activePath;
    if (prev.activePath === path) {
      const neighbor = nextTabs[idx] ?? nextTabs[idx - 1];
      nextActive = neighbor?.path ?? null;
    }
    const mdViewByPath = { ...prev.mdViewByPath };
    delete mdViewByPath[path];
    return {
      byWorkspace: {
        ...s.byWorkspace,
        [key]: {
          ...prev,
          tabs: nextTabs,
          activePath: nextActive,
          mdViewByPath,
        },
      },
    };
  });
}

export const useEditorStore = create<EditorStore>((set, get) => {
  const read = (wsId?: string): EditorWorkspaceBucket =>
    getEditorBucket(get(), wsId);

  const patch = (
    wsId: string | undefined,
    mutate: (prev: EditorWorkspaceBucket) => EditorWorkspaceBucket,
  ) => {
    const key = bucketId(wsId);
    set((s) => {
      const prev = s.byWorkspace[key] ?? emptyEditorBucket();
      return {
        byWorkspace: {
          ...s.byWorkspace,
          [key]: mutate(prev),
        },
      };
    });
  };

  async function loadReadable(
    path: string,
    wsId: string | undefined,
  ): Promise<void> {
    const existing = read(wsId).tabs.find((t) => t.path === path);
    if (existing?.dirty) return;
    if (
      existing?.kind === "binary" &&
      existing.error &&
      !existing.errorRetryable
    ) {
      return;
    }

    const kind = fileKindFromPath(path);
    if (!isTextKind(kind)) {
      if (!existing) {
        patch(wsId, (prev) => ({
          ...prev,
          tabs: [...prev.tabs, shellTab(path, kind)],
        }));
        return;
      }
      if (existing.kind !== kind) {
        patch(wsId, (prev) => ({
          ...prev,
          tabs: prev.tabs.map((t) =>
            t.path === path
              ? {
                  ...shellTab(path, kind, t.diskRevision),
                  diskRevision: t.diskRevision + 1,
                }
              : t,
          ),
        }));
        return;
      }
      if (existing.errorRetryable) {
        patch(wsId, (prev) => ({
          ...prev,
          tabs: prev.tabs.map((t) =>
            t.path === path
              ? {
                  ...t,
                  error: null,
                  errorRetryable: false,
                  diskRevision: t.diskRevision + 1,
                }
              : t,
          ),
        }));
      }
      return;
    }

    if (
      existing?.kind === "text" &&
      existing.error &&
      !existing.errorRetryable &&
      existing.content === ""
    ) {
      return;
    }

    const loaded =
      !!existing &&
      existing.kind === "text" &&
      !existing.error &&
      !existing.loading;
    if (!loaded) {
      patch(wsId, (prev) => {
        const current = prev.tabs.find((t) => t.path === path);
        if (current?.dirty) return prev;
        if (!current) {
          return { ...prev, tabs: [...prev.tabs, shellTab(path, "text")] };
        }
        return {
          ...prev,
          tabs: prev.tabs.map((t) =>
            t.path === path ? { ...t, loading: true, error: null } : t,
          ),
        };
      });
    }

    if (read(wsId).tabs.find((t) => t.path === path)?.dirty) return;

    const apiWs = dockScope(wsId);
    try {
      const content = await readFile(path, apiWs);
      const current = read(wsId).tabs.find((t) => t.path === path);
      if (!current || current.dirty) {
        if (current?.loading) {
          patch(wsId, (prev) => ({
            ...prev,
            tabs: prev.tabs.map((t) =>
              t.path === path ? { ...t, loading: false } : t,
            ),
          }));
        }
        return;
      }
      if (
        current.kind === "text" &&
        !current.loading &&
        !current.error &&
        current.content === content &&
        current.savedContent === content
      ) {
        return;
      }
      const revision = current.diskRevision;
      patch(wsId, (prev) => ({
        ...prev,
        tabs: prev.tabs.map((t) =>
          t.path === path ? makeTab(path, content, revision) : t,
        ),
      }));
    } catch (error) {
      const current = read(wsId).tabs.find((t) => t.path === path);
      if (!current || current.dirty) return;
      const failed = failureTab(path, error, current.diskRevision);
      patch(wsId, (prev) => ({
        ...prev,
        tabs: prev.tabs.map((t) => (t.path === path ? failed : t)),
      }));
    }
  }

  return {
    byWorkspace: {},

    setMdView: (path, view, wsId) =>
      patch(wsId, (prev) => ({
        ...prev,
        mdViewByPath: { ...prev.mdViewByPath, [path]: view },
      })),

    pushJump: (from, wsId) =>
      patch(wsId, (prev) => ({
        ...prev,
        jumpBack: [...prev.jumpBack.slice(-99), from],
        jumpForward: [],
      })),

    goJumpBack: (current, wsId) => {
      const bucket = read(wsId);
      if (bucket.jumpBack.length === 0) return null;
      const loc = bucket.jumpBack[bucket.jumpBack.length - 1];
      patch(wsId, (prev) => ({
        ...prev,
        jumpBack: prev.jumpBack.slice(0, -1),
        jumpForward: current
          ? [...prev.jumpForward.slice(-99), current]
          : prev.jumpForward,
      }));
      return loc;
    },

    goJumpForward: (current, wsId) => {
      const bucket = read(wsId);
      if (bucket.jumpForward.length === 0) return null;
      const loc = bucket.jumpForward[bucket.jumpForward.length - 1];
      patch(wsId, (prev) => ({
        ...prev,
        jumpForward: prev.jumpForward.slice(0, -1),
        jumpBack: current
          ? [...prev.jumpBack.slice(-99), current]
          : prev.jumpBack,
      }));
      return loc;
    },

    openFileAt: async (path, line, column, workspaceId, options) => {
      patch(workspaceId, (prev) => ({
        ...prev,
        pendingReveal: {
          path,
          line: Math.max(1, Math.floor(line)),
          column: column != null ? Math.max(1, Math.floor(column)) : undefined,
        },
        mdViewByPath: isPreviewMarkdownPath(path)
          ? { ...prev.mdViewByPath, [path]: "source" }
          : prev.mdViewByPath,
      }));
      await get().openFile(path, workspaceId, options);
    },

    consumePendingReveal: (wsId) => {
      const reveal = read(wsId).pendingReveal;
      if (!reveal) return null;
      patch(wsId, (prev) => ({ ...prev, pendingReveal: null }));
      return reveal;
    },

    openFile: async (path, workspaceId, options) => {
      openEditorPanel(path, workspaceId, options?.pin !== true);
      const existing = read(workspaceId).tabs.find((t) => t.path === path);
      patch(workspaceId, (prev) => ({ ...prev, activePath: path }));
      if (existing && (existing.dirty || !existing.errorRetryable)) return;
      await get().ensureReadable(path, workspaceId);
    },

    ensureReadable: (path, workspaceId) => {
      if (read(workspaceId).tabs.find((tab) => tab.path === path)?.external) {
        return Promise.resolve();
      }
      const inflightKey = readableKey(path, workspaceId);
      const pending = readableInflight.get(inflightKey);
      if (pending) return pending;
      const job = loadReadable(path, workspaceId).finally(() => {
        if (readableInflight.get(inflightKey) === job) {
          readableInflight.delete(inflightKey);
        }
      });
      readableInflight.set(inflightKey, job);
      return job;
    },

    closeTab: (path, workspaceId) => {
      const scope = dockScope(workspaceId);
      if (hasPanel(path, scope)) {
        closePanel(path, scope);
        return;
      }
      forgetEditorContent(path, workspaceId);
    },

    setActive: (path, workspaceId) => {
      revealPanel(path, dockScope(workspaceId));
      patch(workspaceId, (prev) => ({ ...prev, activePath: path }));
    },

    setActivePath: (path, workspaceId) =>
      patch(workspaceId, (prev) => ({ ...prev, activePath: path })),

    setContent: (path, content, workspaceId) => {
      const before = read(workspaceId).tabs.find((t) => t.path === path);
      patch(workspaceId, (prev) => ({
        ...prev,
        tabs: prev.tabs.map((t) =>
          t.path === path
            ? {
                ...t,
                content,
                dirty: content !== t.savedContent,
              }
            : t,
        ),
      }));
      if (before && !before.dirty && content !== before.savedContent) {
        pinPanel(path, dockScope(workspaceId));
      }
    },

    pinEditor: (path, workspaceId) => {
      pinPanel(path, dockScope(workspaceId));
    },

    save: async (pathArg, workspaceId) => {
      const bucket = read(workspaceId);
      const path = pathArg ?? bucket.activePath;
      if (!path) return;
      const tab = bucket.tabs.find((t) => t.path === path);
      if (!tab || tab.external || tab.loading || !isTextKind(tab.kind)) return;

      const sentContent = tab.content;
      patch(workspaceId, (prev) => ({ ...prev, saving: true }));
      try {
        await writeFile(path, sentContent, dockScope(workspaceId));
        patch(workspaceId, (prev) => {
          const conflicts = { ...prev.conflicts };
          delete conflicts[path];
          return {
            ...prev,
            saving: false,
            conflicts,
            tabs: prev.tabs.map((t) =>
              t.path === path
                ? {
                    ...t,
                    savedContent: sentContent,
                    dirty: t.content !== sentContent,
                    error: null,
                    errorRetryable: false,
                  }
                : t,
            ),
          };
        });
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        patch(workspaceId, (prev) => ({
          ...prev,
          saving: false,
          tabs: prev.tabs.map((t) =>
            t.path === path ? { ...t, error: msg } : t,
          ),
        }));
      }
    },

    reloadFromDisk: async (path, workspaceId) => {
      const tab = read(workspaceId).tabs.find((t) => t.path === path);
      if (!tab || tab.external) return;
      if (!isTextKind(tab.kind)) {
        patch(workspaceId, (prev) => ({
          ...prev,
          tabs: prev.tabs.map((t) =>
            t.path === path ? { ...t, diskRevision: t.diskRevision + 1 } : t,
          ),
        }));
        return;
      }
      try {
        const content = await readFile(path, dockScope(workspaceId));
        const current = read(workspaceId).tabs.find((t) => t.path === path);
        if (!current) return;
        if (
          current.kind === "text" &&
          !current.dirty &&
          !current.error &&
          current.content === content &&
          current.savedContent === content
        ) {
          return;
        }
        const revision = current.diskRevision;
        patch(workspaceId, (prev) => ({
          ...prev,
          tabs: prev.tabs.map((t) =>
            t.path === path ? makeTab(path, content, revision) : t,
          ),
        }));
      } catch (error) {
        const current = read(workspaceId).tabs.find((t) => t.path === path);
        const revision = current?.diskRevision ?? 0;
        const failed = failureTab(path, error, revision);
        patch(workspaceId, (prev) => ({
          ...prev,
          tabs: prev.tabs.map((t) => (t.path === path ? failed : t)),
        }));
      }
    },

    handleWorkspaceChange: async (paths, kind, workspaceId) => {
      if (kind === "renamed" && paths.length >= 2) {
        const [from, to] = paths;
        if (from && to) get().remapTabs(from, to, workspaceId);
        return;
      }
      if (kind === "deleted") {
        for (const p of paths) {
          get().closeDeleted(p, workspaceId);
        }
        return;
      }
      for (const p of paths) {
        const tab = read(workspaceId).tabs.find((t) => t.path === p);
        if (!tab || tab.external) continue;
        patch(workspaceId, (prev) => {
          if (!(p in prev.conflicts)) return prev;
          const conflicts = { ...prev.conflicts };
          delete conflicts[p];
          return { ...prev, conflicts };
        });
        await get().reloadFromDisk(p, workspaceId);
      }
    },

    remapTabs: (from, to, workspaceId) => {
      const { tabs } = read(workspaceId);
      const affected = tabs.filter(
        (t) =>
          !t.external &&
          (t.path === from || (from !== "" && t.path.startsWith(`${from}/`))),
      );
      if (affected.length === 0) return;

      const becameText = affected
        .filter((t) => {
          const next = remapPathPrefix(t.path, from, to);
          return (
            next !== t.path &&
            isTextKind(fileKindFromPath(next)) &&
            !isTextKind(t.kind)
          );
        })
        .map((t) => remapPathPrefix(t.path, from, to));

      patch(workspaceId, (prev) => {
        const nextConflicts: Record<string, EditorConflict> = {};
        for (const [key, value] of Object.entries(prev.conflicts)) {
          const nextKey = remapPathPrefix(key, from, to);
          nextConflicts[nextKey] = { ...value, path: nextKey };
        }
        const mdViewByPath: Record<string, MdEditorView> = {};
        for (const [key, value] of Object.entries(prev.mdViewByPath)) {
          mdViewByPath[remapPathPrefix(key, from, to)] = value;
        }
        return {
          ...prev,
          tabs: prev.tabs.map((t) => {
            const path = remapPathPrefix(t.path, from, to);
            if (path === t.path) return t;
            const kind = fileKindFromPath(path);
            const next = {
              ...t,
              path,
              language: languageFromPath(path),
              kind,
            };
            if (kind === t.kind) return next;
            if (!isTextKind(kind)) {
              return {
                ...shellTab(path, kind, t.diskRevision),
                diskRevision: t.diskRevision + 1,
              };
            }
            return {
              ...next,
              loading: true,
              error: null,
              errorRetryable: false,
              content: "",
              savedContent: "",
              dirty: false,
            };
          }),
          activePath: prev.activePath
            ? remapPathPrefix(prev.activePath, from, to)
            : null,
          conflicts: nextConflicts,
          mdViewByPath,
        };
      });

      for (const path of becameText) {
        void get().reloadFromDisk(path, workspaceId);
      }
      for (const tab of affected) {
        const oldPath = tab.path;
        const newPath = remapPathPrefix(oldPath, from, to);
        if (oldPath === newPath) continue;
        const transient = isTransientPanel(oldPath, workspaceId);
        closePanel(oldPath, dockScope(workspaceId));
        openEditorPanel(newPath, workspaceId, transient);
      }
    },

    closeDeleted: (path, workspaceId) => {
      const victims = read(workspaceId).tabs.filter(
        (t) =>
          t.path === path || (path !== "" && t.path.startsWith(`${path}/`)),
      );
      for (const tab of victims) {
        get().closeTab(tab.path, workspaceId);
      }
    },

    clearConflict: (path, workspaceId) =>
      patch(workspaceId, (prev) => {
        if (!(path in prev.conflicts)) return prev;
        const conflicts = { ...prev.conflicts };
        delete conflicts[path];
        return { ...prev, conflicts };
      }),

    openExternalPreview: async (file, chip, workspaceId) => {
      const id = externalPreviewId(chip);
      const named = file.name || fileNameFromPath(chip);
      const kind = fileKindFromPath(named);
      const previous = read(workspaceId).tabs.find((tab) => tab.path === id);
      if (previous?.previewUrl) URL.revokeObjectURL(previous.previewUrl);

      let next: EditorTab;
      if (isTextKind(kind)) {
        const content = await file.text();
        next = {
          ...makeTab(id, content),
          language: languageFromPath(named),
          external: true,
        };
      } else if (
        kind === "image" ||
        kind === "pdf" ||
        kind === "video" ||
        kind === "audio"
      ) {
        next = {
          ...shellTab(id, kind),
          loading: false,
          error: null,
          external: true,
          previewUrl: URL.createObjectURL(file),
        };
      } else {
        next = { ...shellTab(id, "binary"), external: true };
      }

      patch(workspaceId, (prev) => {
        const exists = prev.tabs.some((tab) => tab.path === id);
        return {
          ...prev,
          activePath: id,
          tabs: exists
            ? prev.tabs.map((tab) => (tab.path === id ? next : tab))
            : [...prev.tabs, next],
        };
      });

      openPanel(
        {
          id,
          component: "editor",
          title: fileNameFromPath(named),
          tabComponent: "editor",
          params: { filePath: id },
        },
        undefined,
        dockScope(workspaceId),
      );
    },

    clearWorkspace: (workspaceId) => {
      if (!workspaceId) return;
      const existing = get().byWorkspace[workspaceId];
      if (existing) {
        for (const tab of existing.tabs) {
          if (tab.previewUrl) URL.revokeObjectURL(tab.previewUrl);
        }
      }
      set((s) => {
        if (!(workspaceId in s.byWorkspace)) return s;
        const byWorkspace = { ...s.byWorkspace };
        delete byWorkspace[workspaceId];
        return { byWorkspace };
      });
    },
  };
});

onPanelRemoved((event) => {
  if (event.component !== "editor") return;
  forgetEditorContent(event.id, event.workspaceId ?? undefined);
});
