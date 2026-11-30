import type { EngineWarmupState } from "./settings";
import { apiFetch } from "./auth";
import { WorkspaceRequestError } from "../lib/workspaceError";

async function errorFromResponse(res: Response): Promise<WorkspaceRequestError> {
  const text = await res.text();
  let message = text || `HTTP ${res.status}`;
  try {
    const body = JSON.parse(text) as { error?: unknown };
    if (typeof body.error === "string" && body.error) message = body.error;
  } catch {
    // The body was not JSON; keep the raw text.
  }
  return new WorkspaceRequestError(message, res.status);
}

export type TreeEntryKind = "file" | "dir";

export interface TreeEntry {
  name: string;
  path: string;
  kind: TreeEntryKind;
  size?: number;
}

export type WorkspaceChangeKind =
  | "modified"
  | "created"
  | "deleted"
  | "renamed";

interface ApiOk<T> {
  ok: true;
  data: T;
}

interface ApiErr {
  ok: false;
  error: string;
}

type ApiResult<T> = ApiOk<T> | ApiErr;

async function parseJson<T>(res: Response): Promise<T> {
  const body = (await res.json()) as ApiResult<T>;
  if (!body.ok) {
    throw new Error(body.error || `HTTP ${res.status}`);
  }
  return body.data;
}

export async function fetchTree(
  path = "",
  depth = 1,
  workspaceId?: string,
): Promise<TreeEntry[]> {
  const params = new URLSearchParams();
  if (path) params.set("path", path);
  params.set("depth", String(depth));

  const res = await apiFetch(`/api/workspace/tree?${params}`, undefined, {
    workspaceId,
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  const data = await parseJson<{ entries: TreeEntry[] }>(res);
  return data.entries;
}

/** One-shot ancestor listing so a file becomes visible without N expand calls. */
export async function fetchTreeReveal(
  path: string,
  workspaceId?: string,
): Promise<Record<string, TreeEntry[]>> {
  const params = new URLSearchParams();
  params.set("path", path);
  params.set("reveal", "1");
  const res = await apiFetch(`/api/workspace/tree?${params}`, undefined, {
    workspaceId,
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  const data = await parseJson<{ by_dir: Record<string, TreeEntry[]> }>(res);
  return data.by_dir;
}

export interface GlobListing {
  entries: TreeEntry[];
  truncated: boolean;
}

export async function fetchGlob(
  pattern: string,
  workspaceId?: string,
): Promise<GlobListing> {
  const params = new URLSearchParams();
  params.set("pattern", pattern);
  const res = await apiFetch(`/api/workspace/glob?${params}`, undefined, {
    workspaceId,
  });
  return parseJson<GlobListing>(res);
}

export interface MentionPathHit {
  path: string;
  file: boolean;
}

export async function fetchMentionPaths(
  query: string,
  signal?: AbortSignal,
): Promise<MentionPathHit[]> {
  const params = new URLSearchParams();
  params.set("q", query);
  const res = await apiFetch(`/api/workspace/mention-paths?${params}`, { signal });
  const data = await parseJson<{ entries: MentionPathHit[] }>(res);
  return data.entries;
}

export async function readFile(
  path: string,
  workspaceId?: string,
): Promise<string> {
  const params = new URLSearchParams({ path });
  const res = await apiFetch(`/api/workspace/file?${params}`, undefined, {
    workspaceId,
  });
  if (!res.ok) throw await errorFromResponse(res);
  const data = await parseJson<{ path: string; content: string }>(res);
  return data.content;
}

/** Authenticated bytes for an image, PDF, or media preview. */
export async function readBytes(path: string): Promise<Blob> {
  const params = new URLSearchParams({ path });
  const res = await apiFetch(`/api/workspace/bytes?${params}`);
  if (!res.ok) throw await errorFromResponse(res);
  return res.blob();
}

export type MediaKind = "image" | "video" | "audio";

export interface MediaEntry {
  path: string;
  name: string;
  /** Parent directory, / separated; empty at the workspace root. */
  folder: string;
  kind: MediaKind;
  size: number;
  /** Unix milliseconds; also the thumbnail cache key. */
  mtime: number;
}

export interface MediaListing {
  entries: MediaEntry[];
  truncated: boolean;
}

/**
 * Image / video / audio files for the Gallery panel.
 *
 * Served from the server's generation-keyed snapshot, so a repeat call costs no
 * walk. fresh asks for a real walk: the manual refresh, and the only way to see
 * a change the watcher never reported.
 */
export async function fetchMedia(options?: {
  fresh?: boolean;
}): Promise<MediaListing> {
  const query = options?.fresh ? "?fresh=1" : "";
  const res = await apiFetch("/api/workspace/media" + query);
  if (!res.ok) throw await errorFromResponse(res);
  return parseJson<MediaListing>(res);
}

/**
 * Thumbnail encoder version. Mirrors `THUMB_CACHE_VERSION` in
 * `src/workspace/media.rs`; the server serves thumbs as `immutable`, so the
 * URL has to change when the rendering does or the browser keeps the old one.
 */
export const MEDIA_THUMB_VERSION = "2";

/** Cached thumbnail. `mtime`, `size` and the encoder version make the URL
 * self-invalidating. */
export async function fetchMediaThumb(
  path: string,
  mtime: number,
  size: number,
  edge = 320,
): Promise<Blob> {
  const params = new URLSearchParams({
    path,
    w: String(edge),
    v: `${mtime}-${size}-${MEDIA_THUMB_VERSION}`,
  });
  const res = await apiFetch(`/api/workspace/media/thumb?${params}`);
  if (!res.ok) throw await errorFromResponse(res);
  return res.blob();
}

export interface SqlitePreview {
  path: string;
  tables: string[];
  table: string;
  columns: string[];
  rows: unknown[][];
  offset: number;
  limit: number;
  truncated: boolean;
}

/** Read-only page of a SQLite file. `table` empty selects the first table. */
export async function readSqlitePreview(
  path: string,
  table = "",
  offset = 0,
): Promise<SqlitePreview> {
  const params = new URLSearchParams({ path, offset: String(offset) });
  if (table) params.set("table", table);
  const res = await apiFetch(`/api/workspace/sqlite?${params}`);
  if (!res.ok) throw await errorFromResponse(res);
  return parseJson<SqlitePreview>(res);
}

/** Windows server only. Other hosts respond 501. */
export async function openWithDefaultApp(path: string): Promise<void> {
  const res = await apiFetch("/api/workspace/open", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ path }),
  });
  if (!res.ok) throw await errorFromResponse(res);
  await parseJson<{ opened: boolean }>(res);
}

/** Windows server only. Other hosts respond 501. */
export async function revealInFileManager(path: string, workspaceId?: string): Promise<void> {
  const res = await apiFetch(
    "/api/workspace/reveal",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path }),
    },
    workspaceId ? { workspaceId } : undefined,
  );
  if (!res.ok) throw await errorFromResponse(res);
  await parseJson<{ revealed: boolean }>(res);
}

export async function writeFile(
  path: string,
  content: string,
  workspaceId?: string,
): Promise<void> {
  const params = new URLSearchParams({ path });
  const res = await apiFetch(
    `/api/workspace/file?${params}`,
    {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ content }),
    },
    workspaceId ? { workspaceId } : undefined,
  );
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  await parseJson<{ path: string }>(res);
}

export async function createFile(
  path: string,
  content: string,
  workspaceId?: string,
): Promise<void> {
  const res = await apiFetch(
    "/api/workspace/file",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path, content }),
    },
    workspaceId ? { workspaceId } : undefined,
  );
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  await parseJson<{ path: string }>(res);
}

export async function deletePath(
  path: string,
  recursive = false,
  workspaceId?: string,
): Promise<void> {
  const params = new URLSearchParams({ path });
  if (recursive) params.set("recursive", "true");

  const res = await apiFetch(
    `/api/workspace/file?${params}`,
    {
      method: "DELETE",
    },
    workspaceId ? { workspaceId } : undefined,
  );
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  await parseJson<{ path: string }>(res);
}

export async function mkdir(
  path: string,
  workspaceId?: string,
): Promise<string> {
  const res = await apiFetch(
    "/api/workspace/mkdir",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path }),
    },
    workspaceId ? { workspaceId } : undefined,
  );
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  const data = await parseJson<{ path: string }>(res);
  return data.path;
}

export async function renamePath(
  from: string,
  to: string,
  overwrite = false,
  workspaceId?: string,
): Promise<{ from: string; to: string }> {
  const res = await apiFetch(
    "/api/workspace/rename",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ from, to, overwrite }),
    },
    workspaceId ? { workspaceId } : undefined,
  );
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  return parseJson<{ from: string; to: string }>(res);
}

export async function copyPath(
  from: string,
  to: string,
  overwrite = false,
  workspaceId?: string,
): Promise<string> {
  const res = await apiFetch(
    "/api/workspace/copy",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ from, to, overwrite }),
    },
    workspaceId ? { workspaceId } : undefined,
  );
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  const data = await parseJson<{ path: string }>(res);
  return data.path;
}

export async function writeBlob(
  path: string,
  bytes: Uint8Array,
  overwrite = false,
  workspaceId?: string,
): Promise<string> {
  const params = new URLSearchParams({ path });
  const res = await apiFetch(
    `/api/workspace/blob?${params}`,
    {
      method: overwrite ? "PUT" : "POST",
      headers: { "Content-Type": "application/octet-stream" },
      body: bytes as unknown as BodyInit,
    },
    workspaceId ? { workspaceId } : undefined,
  );
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  const data = await parseJson<{ path: string }>(res);
  return data.path;
}

export type LspDepStatus = "available" | "missing" | "broken";

export interface LspServerProbe {
  id: string;
  command: string;
  sources: string[];
  status: LspDepStatus;
  install_hint?: string | null;
  size_hint?: string | null;
  installed_version?: string | null;
  error?: string | null;
  managed_path?: string | null;
  official_url?: string | null;
}

export async function probeLspServers(
  workspaceId?: string,
): Promise<LspServerProbe[]> {
  const res = await apiFetch("/api/workspace/lsp/probe", undefined, {
    workspaceId,
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `HTTP ${res.status}`);
  }
  const data = await parseJson<{ servers: LspServerProbe[] }>(res);
  return data.servers;
}

/** WP-131/132: per-corpus retrieval progress (single format; total = merged). */
export type RetrievalCorpusState =
  | "ready"
  | "refreshing"
  | "needs_rebuild"
  | "failed";

export interface RetrievalCorpusError {
  engine: "code" | "session" | "model";
  reason:
    | "model_missing"
    | "engine_unavailable"
    | "engine_stopped"
    | "index_failed";
  message: string;
}

export interface RetrievalCorpusStatus {
  state: RetrievalCorpusState;
  /** Non-null only while `state === "refreshing"`. */
  phase: null | "scanning" | "embedding";
  chunks_done: number;
  /**
   * Whole-index denominator. null while that corpus (or, when this is
   * `total`, either side) is scanning — not only when `state === "scanning"`.
   * > 0 during embedding.
   */
  chunks_total: number | null;
  chunks_pending: number;
  /** WP-142: files actually awaiting work (total = code + session). Drives
   *  the "pending" orange only; never part of the percentage. */
  files_pending: number;
  error: RetrievalCorpusError | null;
}

export type IndexWork =
  | { kind: "none" }
  | { kind: "update"; dirty: number }
  | {
      kind: "rebuild";
      reason: "first_desired" | "incompatible";
    };

export type RefreshAcceptedMode =
  | "starting"
  | "in_progress"
  | "rebuild"
  | "incremental";

export async function refreshRetrieval(workspaceId?: string): Promise<{
  desired: boolean;
  mode: RefreshAcceptedMode;
}> {
  const res = await apiFetch(
    "/api/workspace/retrieval/refresh",
    { method: "POST" },
    { workspaceId },
  );
  return parseJson<{ desired: boolean; mode: RefreshAcceptedMode }>(res);
}

export interface InstallTask {
  task_id: string;
  server_id: string;
  status: "installing" | "done" | "failed";
  error?: string | null;
  progress?: {
    downloaded_bytes: number;
    total_bytes?: number | null;
  } | null;
}

export async function installServer(
  serverId: string,
  workspaceId?: string,
): Promise<InstallTask> {
  const res = await apiFetch(
    "/api/workspace/lsp/install",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ server_id: serverId }),
    },
    { workspaceId },
  );
  return parseJson<InstallTask>(res);
}

export async function getInstallStatus(
  taskId: string,
  workspaceId?: string,
): Promise<InstallTask> {
  const res = await apiFetch(
    `/api/workspace/lsp/install/status?task_id=${encodeURIComponent(taskId)}`,
    undefined,
    workspaceId ? { workspaceId } : undefined,
  );
  return parseJson<InstallTask>(res);
}

export interface RetrievalEngineDetail {
  desired: boolean;
  global_enabled?: boolean;
  global_accepted?: boolean;
  state?: EngineWarmupState | null;
  error?: string | null;
  usable: "stopped" | "unavailable" | "warming" | "ready";
  /** Install-wide embedding model — owned by `GET /api/daemon/engines`. */
  model_ready: boolean;
  /** WP-132 merged progress (failed > needs_rebuild > refreshing > ready). */
  total: RetrievalCorpusStatus;
  code: RetrievalCorpusStatus;
  session: RetrievalCorpusStatus;
  index: {
    exists: boolean;
    needs_rebuild: boolean;
    vectors_ready: boolean;
    indexed_files: number;
    created_at?: string | null;
    model_id?: string | null;
    embedder_id?: string | null;
    pipeline_version?: number | null;
    work?: IndexWork;
    code?: { work?: IndexWork };
    session?: {
      work?: IndexWork;
    };
  };
  policy: {
    /** Product-internal hard-skip dirs (e.g. `.litecode`). */
    product_internal_dirs: string[];
    /** Index preset exclude globs (files∪search + product dirs). */
    exclude_globs: string[];
    max_file_bytes: number;
    binary_files: boolean;
  };
  /** Live worker inference device (`cuda-ort`, `cpu-ort`, `hash`). Omitted until ping. */
  embed_device?: string | null;
}

export interface LspInstanceStatusView {
  command: string;
  project_root: string;
  state: "starting" | "running" | "restarting" | "failed" | "stopped";
  index_settled: boolean;
  last_error?: string | null;
  restart_count: number;
}

export interface LspEngineDetail {
  desired: boolean;
  state?: EngineWarmupState | null;
  error?: string | null;
  usable: "stopped" | "unavailable" | "warming" | "ready";
  configured_servers: string[];
  probes: LspServerProbe[];
  /** Live language-server instances (Hub); optional for older payloads. */
  servers?: LspInstanceStatusView[];
}

export interface EnginesDetail {
  retrieval: RetrievalEngineDetail;
  lsp: LspEngineDetail;
}

export interface WorkspaceSymbol {
  chain: string;
  kind: string;
  name: string;
  start_line: number;
  end_line: number;
  summary: string;
}

export async function fetchSymbols(path: string): Promise<WorkspaceSymbol[]> {
  const params = new URLSearchParams({ path });
  const res = await apiFetch(`/api/workspace/symbols?${params}`);
  if (!res.ok) throw await errorFromResponse(res);
  const data = await parseJson<{ symbols: WorkspaceSymbol[] }>(res);
  return data.symbols;
}

export interface SymbolAtHit {
  chain?: string | null;
  kind?: string | null;
  name?: string | null;
  start_line?: number | null;
  end_line?: number | null;
  label?: string | null;
}

export async function fetchSymbolAt(
  path: string,
  start: number,
  end: number,
): Promise<SymbolAtHit> {
  const params = new URLSearchParams({
    path,
    start: String(start),
    end: String(end),
  });
  const res = await apiFetch(`/api/workspace/symbols/at?${params}`);
  if (!res.ok) throw await errorFromResponse(res);
  return parseJson<SymbolAtHit>(res);
}

export interface CitationRefRequest {
  path: string;
  line?: number;
  symbol?: string;
}

export interface CitationRefHit {
  exists: boolean;
  path?: string;
  line?: number | null;
}

/** Batch existence check. Does not return file contents. */
export async function resolveCitations(
  refs: CitationRefRequest[],
): Promise<CitationRefHit[]> {
  const res = await apiFetch("/api/workspace/citations", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ refs }),
  });
  if (!res.ok) throw await errorFromResponse(res);
  const data = await parseJson<{ refs: CitationRefHit[] }>(res);
  return data.refs;
}

export async function retrievalSearch(body: {
  query: string;
  corpus?: "code" | "session";
  case_sensitive?: boolean;
  whole_word?: boolean;
  is_regex?: boolean;
  include?: string;
  exclude?: string;
  top_k?: number;
  project?: string;
  /** 0-based hit offset for session corpus pagination. */
  offset?: number;
  /** When false, code corpus skips semantic lane (text-only). Default true.
   *  Session corpus: when false, keeps lexical hits only. */
  include_semantic?: boolean;
}, workspaceId?: string): Promise<RetrievalSearchResult> {
  const res = await apiFetch(
    "/api/workspace/retrieval/search",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    },
    workspaceId ? { workspaceId } : undefined,
  );
  return parseJson<RetrievalSearchResult>(res);
}

export interface RetrievalSearchHit {
  path: string;
  start_line: number;
  end_line: number;
  summary: string;
  score: number;
}

export interface SessionSearchHitRow {
  line: number;
  seq: number;
  summary: string;
}

export interface SessionSearchGroup {
  session_id: string;
  bot_name?: string;
  trashed?: boolean;
  created_time: number;
  updated_time: number;
  path: string;
  match_count: number;
  hits: SessionSearchHitRow[];
}

export interface SessionSearchPage {
  groups: SessionSearchGroup[];
  offset: number;
  next_offset: number;
  has_more: boolean;
}

export interface RetrievalSearchResult {
  text: RetrievalSearchHit[];
  semantic?: RetrievalSearchHit[] | null;
  session_page?: SessionSearchPage | null;
}

export interface EmbeddingModelStatus {
  model_dir: string;
  model_path: string;
  tokenizer_path: string;
  model_found: boolean;
  tokenizer_found: boolean;
  ready: boolean;
}

/** `GET /api/daemon/engines`: install-wide assets, not a workspace view. */
export interface DaemonEngines {
  embedding_model: EmbeddingModelStatus | null;
  embed_worker: { alive: boolean; pid?: number | null };
  retrieval_enabled?: boolean;
  retrieval_accepted?: boolean;
}

export async function getDaemonEngines(): Promise<DaemonEngines> {
  const res = await apiFetch("/api/daemon/engines", undefined, { global: true });
  return parseJson<DaemonEngines>(res);
}

export async function setGlobalRetrievalEnabled(enabled: boolean): Promise<DaemonEngines> {
  const res = await apiFetch(
    "/api/daemon/engines/retrieval",
    {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ enabled }),
    },
    { global: true },
  );
  return parseJson<DaemonEngines>(res);
}

export async function getEnginesDetail(workspaceId?: string): Promise<EnginesDetail> {
  const res = await apiFetch("/api/workspace/engines/detail", undefined, {
    workspaceId,
  });
  return parseJson<EnginesDetail>(res);
}

export interface GitFile {
  path: string;
  status: string;
  orig_path?: string | null;
  untracked: boolean;
}

export interface GitStatus {
  is_repo: boolean;
  branch: string | null;
  upstream_ahead: number;
  upstream_behind: number;
  staged: GitFile[];
  changes: GitFile[];
}

export interface GitCommitInfo {
  sha: string;
  parents: string[];
  subject: string;
  author: string;
  date: string;
  body: string;
}

export interface GitLog {
  is_repo: boolean;
  commits: GitCommitInfo[];
}

async function gitJson<T>(
  path: string,
  init?: RequestInit,
  workspaceId?: string,
): Promise<T> {
  const res = await apiFetch(path, init, { workspaceId });
  return parseJson<T>(res);
}

export async function gitStatus(workspaceId?: string): Promise<GitStatus> {
  return gitJson<GitStatus>("/api/workspace/git/status", undefined, workspaceId);
}

export type GitShowRev = "index" | "HEAD";

export interface GitBlob {
  content: string | null;
}

/** Text at the index or at HEAD. `null` when the path is missing or binary. */
export async function gitShow(
  path: string,
  rev: GitShowRev,
  workspaceId?: string,
): Promise<string | null> {
  const params = new URLSearchParams({ path, rev });
  const blob = await gitJson<GitBlob>(
    `/api/workspace/git/show?${params}`,
    undefined,
    workspaceId,
  );
  return blob.content;
}

export async function gitLog(limit = 50, workspaceId?: string): Promise<GitLog> {
  const params = new URLSearchParams({ limit: String(limit) });
  return gitJson<GitLog>(
    `/api/workspace/git/log?${params}`,
    undefined,
    workspaceId,
  );
}

export async function gitStage(paths: string[], workspaceId?: string): Promise<void> {
  await gitJson(
    "/api/workspace/git/stage",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ paths }),
    },
    workspaceId,
  );
}

export async function gitUnstage(
  paths: string[],
  workspaceId?: string,
): Promise<void> {
  await gitJson(
    "/api/workspace/git/unstage",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ paths }),
    },
    workspaceId,
  );
}

export async function gitRestore(
  paths: string[],
  workspaceId?: string,
): Promise<void> {
  await gitJson(
    "/api/workspace/git/restore",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ paths }),
    },
    workspaceId,
  );
}

export async function gitCommit(
  message: string,
  workspaceId?: string,
): Promise<void> {
  await gitJson(
    "/api/workspace/git/commit",
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ message }),
    },
    workspaceId,
  );
}

export async function gitPull(workspaceId?: string): Promise<void> {
  await gitJson("/api/workspace/git/pull", { method: "POST" }, workspaceId);
}

export async function gitPush(workspaceId?: string): Promise<void> {
  await gitJson("/api/workspace/git/push", { method: "POST" }, workspaceId);
}
