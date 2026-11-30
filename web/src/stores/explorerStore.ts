import { create } from "zustand";

import { applyListSelection } from "../lib/listSelection";
import { remapPathPrefix } from "../utils/path";
import { bucketId, readBucket } from "./workspaceScope";

export type ExplorerClipboard = {
  mode: "cut" | "copy";
  paths: string[];
};

export type InlineEdit =
  | { kind: "rename"; path: string }
  | { kind: "newFile"; parent: string }
  | { kind: "newFolder"; parent: string };

export type ExplorerMenu = {
  x: number;
  y: number;
  /** Workspace path, or `null` for blank/root area. */
  path: string | null;
};

export interface ExplorerBucket {
  selected: Set<string>;
  anchorPath: string | null;
  focusPath: string | null;
  /** One-shot scroll target for the tree; cleared once consumed. */
  pendingReveal: string | null;
  clipboard: ExplorerClipboard | null;
  inline: InlineEdit | null;
  menu: ExplorerMenu | null;
  dropTarget: string | null;
  busy: Set<string>;
}

const emptyExplorerBucket = (): ExplorerBucket => ({
  selected: new Set<string>(),
  anchorPath: null,
  focusPath: null,
  pendingReveal: null,
  clipboard: null,
  inline: null,
  menu: null,
  dropTarget: null,
  busy: new Set<string>(),
});

export const EMPTY_EXPLORER_BUCKET: ExplorerBucket = Object.freeze(
  emptyExplorerBucket(),
) as ExplorerBucket;

interface ExplorerStore {
  byWorkspace: Record<string, ExplorerBucket>;

  select: (
    path: string,
    opts?: {
      additive?: boolean;
      range?: boolean;
      visible?: string[];
      workspaceId?: string;
    },
  ) => void;
  clearSelection: (wsId?: string) => void;
  setFocus: (path: string | null, wsId?: string) => void;
  requestReveal: (path: string, wsId?: string) => void;
  clearPendingReveal: (wsId?: string) => void;
  setClipboard: (clip: ExplorerClipboard | null, wsId?: string) => void;
  setInline: (inline: InlineEdit | null, wsId?: string) => void;
  setMenu: (menu: ExplorerMenu | null, wsId?: string) => void;
  setDropTarget: (path: string | null, wsId?: string) => void;
  markBusy: (paths: string[], wsId?: string) => void;
  unmarkBusy: (paths: string[], wsId?: string) => void;
  remapPaths: (from: string, to: string, wsId?: string) => void;
  clearWorkspace: (wsId: string) => void;
}

export function getExplorerBucket(
  state: Pick<ExplorerStore, "byWorkspace">,
  wsId?: string | null,
): ExplorerBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_EXPLORER_BUCKET);
}

function cloneSet(s: Set<string>): Set<string> {
  return new Set(s);
}

function remapSet(s: Set<string>, from: string, to: string): Set<string> {
  return new Set(Array.from(s).map((p) => remapPathPrefix(p, from, to)));
}

export const useExplorerStore = create<ExplorerStore>((set) => {
  const patch = (
    wsId: string | undefined,
    mutate: (prev: ExplorerBucket) => ExplorerBucket,
  ) => {
    const key = bucketId(wsId);
    set((s) => {
      const prev = s.byWorkspace[key] ?? emptyExplorerBucket();
      return {
        byWorkspace: {
          ...s.byWorkspace,
          [key]: mutate(prev),
        },
      };
    });
  };

  return {
    byWorkspace: {},

    select: (path, opts) =>
      patch(opts?.workspaceId, (prev) => {
        const { selected, anchor } = applyListSelection(
          prev.selected,
          path,
          prev.anchorPath,
          opts,
        );
        return { ...prev, selected, anchorPath: anchor, focusPath: path };
      }),

    clearSelection: (wsId) =>
      patch(wsId, (prev) => ({
        ...prev,
        selected: new Set<string>(),
        anchorPath: null,
        focusPath: null,
      })),

    setFocus: (focusPath, wsId) => patch(wsId, (prev) => ({ ...prev, focusPath })),
    requestReveal: (path, wsId) =>
      patch(wsId, (prev) => ({ ...prev, pendingReveal: path })),
    clearPendingReveal: (wsId) =>
      patch(wsId, (prev) => ({ ...prev, pendingReveal: null })),

    setClipboard: (clipboard, wsId) =>
      patch(wsId, (prev) => ({ ...prev, clipboard })),

    setInline: (inline, wsId) =>
      patch(wsId, (prev) => ({ ...prev, inline, menu: null })),

    setMenu: (menu, wsId) => patch(wsId, (prev) => ({ ...prev, menu })),

    setDropTarget: (dropTarget, wsId) =>
      patch(wsId, (prev) => ({ ...prev, dropTarget })),

    markBusy: (paths, wsId) =>
      patch(wsId, (prev) => {
        const busy = cloneSet(prev.busy);
        for (const p of paths) busy.add(p);
        return { ...prev, busy };
      }),

    unmarkBusy: (paths, wsId) =>
      patch(wsId, (prev) => {
        const busy = cloneSet(prev.busy);
        for (const p of paths) busy.delete(p);
        return { ...prev, busy };
      }),

    remapPaths: (from, to, wsId) =>
      patch(wsId, (prev) => ({
        ...prev,
        selected: remapSet(prev.selected, from, to),
        busy: remapSet(prev.busy, from, to),
        anchorPath: prev.anchorPath
          ? remapPathPrefix(prev.anchorPath, from, to)
          : null,
        focusPath: prev.focusPath
          ? remapPathPrefix(prev.focusPath, from, to)
          : null,
        clipboard: prev.clipboard
          ? {
              ...prev.clipboard,
              paths: prev.clipboard.paths.map((p) =>
                remapPathPrefix(p, from, to),
              ),
            }
          : null,
      })),

    clearWorkspace: (wsId) => {
      if (!wsId) return;
      set((s) => {
        if (!(wsId in s.byWorkspace)) return s;
        const byWorkspace = { ...s.byWorkspace };
        delete byWorkspace[wsId];
        return { byWorkspace };
      });
    },
  };
});
