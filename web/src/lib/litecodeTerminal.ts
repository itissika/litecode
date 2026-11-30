/** Human terminal client — TerminalHub over WS (UTF-8 data frames). */

import { create } from "zustand";

import type { WireEnvelope } from "../api/agentWs";
import { useConnectionStore } from "../stores/connectionStore";

type DataHandler = (data: string) => void;
type ExitHandler = (code: number | null) => void;

interface BoundTerminal {
  onData: DataHandler;
  onExit: ExitHandler;
}

/** Per-(workspace, id) handlers. Early output lands in `early` until `bindTerminal`. */
const bound = new Map<string, BoundTerminal>();
const early = new Map<string, string>();
const owners = new Map<string, { id: string; workspaceId?: string }>();

function termKey(id: string, workspaceId?: string): string {
  return workspaceId ? `${workspaceId}::${id}` : id;
}

/** Cap on bytes stashed before a terminal instance binds its id. */
const EARLY_LIMIT = 65536;

function remember(key: string, data: string): void {
  const next = (early.get(key) ?? "") + data;
  early.set(key, next.length > EARLY_LIMIT ? next.slice(-EARLY_LIMIT) : next);
}

export function bindTerminal(
  id: string,
  handlers: BoundTerminal,
  workspaceId?: string,
): () => void {
  const key = termKey(id, workspaceId);
  bound.set(key, handlers);
  owners.set(key, { id, workspaceId });
  const pending = early.get(key) ?? (workspaceId ? early.get(id) : undefined);
  if (pending) {
    early.delete(key);
    if (workspaceId) early.delete(id);
    handlers.onData(pending);
  }
  return () => {
    if (bound.get(key) === handlers) {
      bound.delete(key);
      owners.delete(key);
    }
  };
}

/** Drop a pty id this client will not attach (superseded create). */
export function discardTerminal(id: string, workspaceId?: string): void {
  const key = termKey(id, workspaceId);
  bound.delete(key);
  early.delete(key);
  owners.delete(key);
}

/** Best-effort kill of every live terminal (called on app teardown). */
export function closeAllTerminals(): Promise<void> {
  const targets = new Map<string, { id: string; workspaceId?: string }>();
  for (const [key, info] of owners) targets.set(key, info);
  for (const key of early.keys()) {
    if (!targets.has(key)) {
      const idx = key.indexOf("::");
      targets.set(
        key,
        idx > 0
          ? { workspaceId: key.slice(0, idx), id: key.slice(idx + 2) }
          : { id: key },
      );
    }
  }
  bound.clear();
  early.clear();
  owners.clear();
  return Promise.all(
    [...targets.values()].map(({ id, workspaceId }) =>
      terminalClose(id, workspaceId).catch(() => {}),
    ),
  ).then(() => {});
}

export function handleTerminalWireEnvelope(env: WireEnvelope): boolean {
  if (!("method" in env) || !env.method) return false;
  const params = env.params as Record<string, unknown> | undefined;
  if (!params) return false;
  const wsId =
    typeof env.workspace_id === "string" && env.workspace_id.length > 0
      ? env.workspace_id
      : undefined;

  if (env.method === "terminal/data") {
    const id = typeof params.id === "string" ? params.id : null;
    const data = typeof params.data === "string" ? params.data : null;
    if (!id || data === null) return true;
    const key = termKey(id, wsId);
    const handlers = bound.get(key) ?? (wsId ? bound.get(id) : undefined);
    if (handlers) handlers.onData(data);
    else remember(key, data);
    return true;
  }

  if (env.method === "terminal/exit") {
    const id = typeof params.id === "string" ? params.id : null;
    if (!id) return true;
    const code = typeof params.code === "number" ? params.code : null;
    const key = termKey(id, wsId);
    const handlers = bound.get(key) ?? (wsId ? bound.get(id) : undefined);
    bound.delete(key);
    early.delete(key);
    owners.delete(key);
    if (wsId) {
      bound.delete(id);
      early.delete(id);
      owners.delete(id);
    }
    handlers?.onExit(code);
    return true;
  }

  return false;
}

export interface CreatedTerminal {
  id: string;
  /** Shell program label (`bash` / `powershell` / …), when the server reports it. */
  shell?: string;
}

export async function terminalCreate(opts?: {
  cols?: number;
  rows?: number;
  cwd?: string;
  workspaceId?: string;
}): Promise<CreatedTerminal> {
  const result = await useConnectionStore
    .getState()
    .sendRpc<CreatedTerminal>(
      "terminal/create",
      {
        cols: opts?.cols ?? 80,
        rows: opts?.rows ?? 24,
        ...(opts?.cwd ? { cwd: opts.cwd } : {}),
      },
      opts?.workspaceId,
    );
  if (!result?.id) throw new Error("terminal/create missing id");
  return { id: result.id, shell: result.shell };
}

export async function terminalWrite(
  id: string,
  data: string,
  workspaceId?: string,
): Promise<void> {
  await useConnectionStore
    .getState()
    .sendRpc("terminal/write", { id, data }, workspaceId);
}

export async function terminalResize(
  id: string,
  cols: number,
  rows: number,
  workspaceId?: string,
): Promise<void> {
  await useConnectionStore
    .getState()
    .sendRpc("terminal/resize", { id, cols, rows }, workspaceId);
}

export async function terminalClose(
  id: string,
  workspaceId?: string,
): Promise<void> {
  await useConnectionStore
    .getState()
    .sendRpc("terminal/close", { id }, workspaceId);
}

/** Cap on a tracked command line — a row label, not a transcript. */
const COMMAND_LINE_MAX = 200;

/** Index just past the escape sequence starting at `start` (which holds ESC). */
function escapeEnd(data: string, start: number): number {
  let i = start + 1;
  if (i >= data.length) return i;
  const next = data[i]!;
  if (next === "[") {
    i += 1;
    while (i < data.length) {
      const code = data.charCodeAt(i);
      if (code >= 0x40 && code <= 0x7e) return i + 1; // final byte
      i += 1;
    }
    return i;
  }
  if (next === "]") {
    i += 1;
    while (i < data.length) {
      const code = data.charCodeAt(i);
      if (code === 0x07) return i + 1; // BEL
      if (code === 0x1b && data[i + 1] === "\\") return i + 2; // ST
      i += 1;
    }
    return i;
  }
  return i + 1; // SS3 / two-char sequence
}

/**
 * Track the interactive line a keystroke chunk edits.
 *
 * Returns the line left in the buffer plus every command this chunk submitted
 * (a `\r`). Escape sequences — arrows, function keys, bracketed-paste markers —
 * are skipped, so history recall does not corrupt the line; Ctrl-C / Ctrl-U /
 * Ctrl-L clear it; Tab and the remaining control keys are ignored. This is the
 * best a raw pty gives us: the shell never reports what it ran.
 */
export function trackCommandLine(
  line: string,
  data: string,
): { line: string; commands: string[] } {
  let next = line;
  const commands: string[] = [];
  for (let i = 0; i < data.length; i += 1) {
    const ch = data[i]!;
    if (ch === "\x1b") {
      i = escapeEnd(data, i) - 1;
      continue;
    }
    if (ch === "\r" || ch === "\n") {
      const command = next.trim();
      next = "";
      if (command) commands.push(command);
      continue;
    }
    if (ch === "\x7f" || ch === "\b") {
      next = next.slice(0, -1);
      continue;
    }
    if (ch === "\x03" || ch === "\x15" || ch === "\x0c") {
      next = "";
      continue;
    }
    if (ch.charCodeAt(0) < 0x20) continue;
    if (next.length < COMMAND_LINE_MAX) next += ch;
  }
  return { line: next, commands };
}

export interface TerminalTab {
  key: string;
  cwd?: string;
  title: string;
  /** Shell backing this tab (`bash`, `powershell`, …) once the pty exists. */
  shell?: string;
  /** Last command line the user submitted in this tab. */
  lastCommand?: string;
}

export interface TerminalTabsBucket {
  tabs: TerminalTab[];
  activeKey: string | null;
}

export const EMPTY_TERMINAL_TABS_BUCKET: TerminalTabsBucket = {
  tabs: [],
  activeKey: null,
};

interface TerminalTabsState {
  byWorkspace: Record<string, TerminalTabsBucket>;
  tabs: TerminalTab[];
  activeKey: string | null;
  open: (cwd?: string, wsId?: string) => string;
  close: (key: string, wsId?: string) => void;
  activate: (key: string, wsId?: string) => void;
  noteShell: (key: string, shell: string, wsId?: string) => void;
  noteCommand: (key: string, command: string, wsId?: string) => void;
  clearWorkspace: (wsId: string) => void;
}

const DEFAULT_TERM_BUCKET = "__default__";

function termBucketKey(wsId?: string): string {
  return wsId && wsId.length > 0 ? wsId : DEFAULT_TERM_BUCKET;
}

export function getTerminalTabsBucket(
  state: Pick<TerminalTabsState, "byWorkspace">,
  wsId?: string,
): TerminalTabsBucket {
  return state.byWorkspace[termBucketKey(wsId)] ?? EMPTY_TERMINAL_TABS_BUCKET;
}

let keySeq = 0;
let titleSeq = 0;

function titleFor(cwd?: string): string {
  const leaf = cwd?.split(/[/\\]/).filter(Boolean).pop();
  if (leaf) return leaf;
  titleSeq += 1;
  return `Terminal ${titleSeq}`;
}

/** Per-workspace tabs inside the bottom terminal panel. The pty id stays on the instance. */
export const useTerminalTabs = create<TerminalTabsState>((set, get) => ({
  byWorkspace: {},
  tabs: [],
  activeKey: null,
  open: (cwd, wsId) => {
    const bk = termBucketKey(wsId);
    keySeq += 1;
    const key = `t${keySeq}`;
    const tab: TerminalTab = { key, cwd, title: titleFor(cwd) };
    set((state) => {
      const prev = state.byWorkspace[bk] ?? EMPTY_TERMINAL_TABS_BUCKET;
      const nextBucket: TerminalTabsBucket = {
        tabs: [...prev.tabs, tab],
        activeKey: key,
      };
      return {
        byWorkspace: { ...state.byWorkspace, [bk]: nextBucket },
        ...(bk === DEFAULT_TERM_BUCKET ? nextBucket : {}),
      };
    });
    return key;
  },
  close: (key, wsId) => {
    const bk = termBucketKey(wsId);
    const prev = get().byWorkspace[bk] ?? EMPTY_TERMINAL_TABS_BUCKET;
    const idx = prev.tabs.findIndex((tab) => tab.key === key);
    if (idx < 0) return;
    const tabs = prev.tabs.filter((tab) => tab.key !== key);
    const activeKey =
      prev.activeKey === key
        ? (tabs[Math.min(idx, tabs.length - 1)]?.key ?? null)
        : prev.activeKey;
    const nextBucket: TerminalTabsBucket = { tabs, activeKey };
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [bk]: nextBucket },
      ...(bk === DEFAULT_TERM_BUCKET ? nextBucket : {}),
    }));
  },
  activate: (key, wsId) => {
    const bk = termBucketKey(wsId);
    const prev = get().byWorkspace[bk] ?? EMPTY_TERMINAL_TABS_BUCKET;
    if (!prev.tabs.some((tab) => tab.key === key)) return;
    const nextBucket: TerminalTabsBucket = { ...prev, activeKey: key };
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [bk]: nextBucket },
      ...(bk === DEFAULT_TERM_BUCKET ? nextBucket : {}),
    }));
  },
  noteShell: (key, shell, wsId) => {
    if (!shell) return;
    const bk = termBucketKey(wsId);
    set((state) => {
      const prev = state.byWorkspace[bk];
      if (!prev) return state;
      const tabs = prev.tabs.map((tab) =>
        tab.key === key && tab.shell !== shell ? { ...tab, shell } : tab,
      );
      const nextBucket: TerminalTabsBucket = { ...prev, tabs };
      return {
        byWorkspace: { ...state.byWorkspace, [bk]: nextBucket },
        ...(bk === DEFAULT_TERM_BUCKET ? nextBucket : {}),
      };
    });
  },
  noteCommand: (key, command, wsId) => {
    const trimmed = command.trim();
    if (!trimmed) return;
    const bk = termBucketKey(wsId);
    set((state) => {
      const prev = state.byWorkspace[bk];
      if (!prev) return state;
      const tabs = prev.tabs.map((tab) =>
        tab.key === key && tab.lastCommand !== trimmed
          ? { ...tab, lastCommand: trimmed }
          : tab,
      );
      const nextBucket: TerminalTabsBucket = { ...prev, tabs };
      return {
        byWorkspace: { ...state.byWorkspace, [bk]: nextBucket },
        ...(bk === DEFAULT_TERM_BUCKET ? nextBucket : {}),
      };
    });
  },
  clearWorkspace: (wsId) => {
    const bk = termBucketKey(wsId);
    set((state) => {
      if (!(bk in state.byWorkspace)) return state;
      const { [bk]: _, ...rest } = state.byWorkspace;
      return {
        byWorkspace: rest,
        ...(bk === DEFAULT_TERM_BUCKET ? EMPTY_TERMINAL_TABS_BUCKET : {}),
      };
    });
  },
}));
