/**
 * Emit values into the `run_code` output stream; callable anywhere, any number of times.
 * Accepts any JS value (`Error`, `Set`, `Map`, `Date`, `BigInt`, circular refs). `inspect(label, value)` labels a block.
 * Media handles (`__litecode_media`) are attached to the turn only when emitted via `inspect(...)`.
 */
declare function inspect(...values: unknown[]): void;

type CsvOptions = {
  /** Field separator; one character. Default ",". */
  delimiter?: string;
  /** Quote character; one character. Default is a double quote. */
  quote?: string;
  /** Trim fields while parsing. Default false. */
  trim?: boolean;
};

type HistogramBin = {
  start: number;
  end: number;
  count: number;
};

type DiffLine = {
  kind: "equal" | "insert" | "delete";
  text: string;
};

declare const libs: {
  stats: {
    sum(values: number[]): number;
    mean(values: number[]): number;
    median(values: number[]): number;
    variance(values: number[], sample?: boolean): number;
    stddev(values: number[], sample?: boolean): number;
    quantile(values: number[], q: number): number;
    histogram(values: number[], bins?: number): HistogramBin[];
    min(values: number[]): number;
    max(values: number[]): number;
  };
  csv: {
    parse(text: string, options?: CsvOptions): string[][];
    format(rows: Array<Array<unknown>>, options?: CsvOptions): string;
  };
  text: {
    lines(text: string): string[];
    words(text: string): string[];
    count(text: string, needle: string): number;
    normalizeNewlines(text: string): string;
    truncate(text: string, maxChars: number, suffix?: string): string;
    diffLines(left: string, right: string): DiffLine[];
  };
  data: {
    groupBy<T>(rows: T[], key: string | ((row: T) => unknown)): Record<string, T[]>;
    countBy<T>(rows: T[], key: string | ((row: T) => unknown)): Record<string, number>;
    unique<T>(values: T[]): T[];
    sortBy<T>(rows: T[], key: string | ((row: T) => unknown), direction?: "asc" | "desc"): T[];
  };
};

/** Read-only filesystem probes. Synchronous; path scope follows the active read permission mode. */
declare const fs: {
  /** One level, sorted by name (up to 500 entries; larger directories surface a run warning). */
  ls(path: string): { entries: Array<{ name: string; type: "file" | "dir" | "symlink" | "other"; size: number }> };
  /** mtime is ms since the Unix epoch. */
  stat(path: string): { type: "file" | "dir" | "symlink" | "other"; size: number; mtime: number };
  exists(path: string): boolean;
};

/** Whole JSON number. The host rejects fractional values. @asType integer */
type Integer = number;
/** Empty input for tools that take no arguments. */
type NoArgs = {};
/** Workspace-relative path, or an absolute path when explicitly allowed. */
type Path = string;

interface TodoTools {
  /**
   * Record and update a structured task list to plan multi-step work and show progress; skip this for trivial single-step tasks.
   * Add one todo per concrete step before you start. Keep the task actively being worked on `in_progress` (at most one unless running parallel work), and mark each todo `completed` immediately once it is done. Clearing occurs automatically when all items are completed.
   */
  write(args: {
    /** The COMPLETE task list, replacing any previous list. */
    todos: {
      /** What the task is — a short, non-empty imperative line. */
      content: string;
      /** pending (not started) | in_progress (currently working) | completed (done). */
      status: "pending" | "in_progress" | "completed";
    }[];
  }): Promise<{
    total: Integer;
    pending: Integer;
    in_progress: Integer;
    completed: Integer;
    cleared: boolean;
  }>;
}

interface PlanTools {
  /** Propose creating a workspace plan file (opens user approval dialog). Write the plan file, then present it and ask the user to confirm before executing. */
  create(args: {
    /** Short summary shown to the user for approval (not the full plan body). */
    summary: string;
  }): Promise<{
    approved: boolean;
    plan_path?: string;
    revision?: string;
    opinion?: string;
  }>;
  /** Clear the active plan pointer on this session when finished. */
  finish(args?: NoArgs): Promise<{
    cleared: boolean;
  }>;
}

type KnowledgeIssueRow = {
  key: string;
  /** Workspace-relative path to the node file (usable directly with `read`/`write`/`apply_edits`). */
  path: Path;
  severity: "error" | "warning";
  code: string;
  ref_key: string | null;
  message: string;
};
type KnowledgeNodeStatus = "enabled" | "disabled" | "pending" | "invalid";
type KnowledgeScope = {
  /** Restrict to these folders (workspace-relative e.g. `knowledge/arch`, or subfolder under the knowledge root e.g. `arch`). */
  folders?: string[];
  /** Restrict to these node keys. Union with folders when both are set. */
  nodes?: string[];
};

interface KnowledgeTools {
  /** Check workspace knowledge nodes for broken citations, duplicate keys, or invalid node headers (omit filters to check all). The checked-node and issue counts are shown in the run view, not returned here. */
  check(args?: KnowledgeScope): Promise<{
    issues: KnowledgeIssueRow[];
  }>;
  /** Create a new pending knowledge node markdown stub under the workspace knowledge root (`knowledge/` if present, otherwise `.litecode/knowledge/`). */
  create(args: {
    key: string;
    /** Target folder (workspace-relative e.g. `knowledge/arch`, or subfolder under the knowledge root e.g. `arch`). */
    folder?: string;
  }): Promise<{
    key: string;
    path: Path;
    status: KnowledgeNodeStatus;
  }>;
  /** List workspace knowledge nodes as flat summary rows with workspace-relative `path` (omit filters to list all); nodes use a `node` fence (filename stem must match `node` key) and standard Markdown links `[label](path)`, `[label](path#L12-L30)`, or `[label](path#Symbol)`. The corpus root and node count are shown in the run view, not returned here. */
  list(args?: KnowledgeScope): Promise<{
    nodes: {
      key: string;
      path: Path;
      status: KnowledgeNodeStatus;
      incoming_count: Integer;
      issue_count: Integer;
      summary: string;
    }[];
  }>;
  /** Inspect one knowledge node's markdown body, incoming/outgoing citations, and issues. */
  refs(args: {
    key: string;
  }): Promise<{
    key: string;
    folder: string;
    path: Path;
    status: KnowledgeNodeStatus;
    summary: string;
    body: string;
    incoming: {
      key: string;
      path: Path;
      status: KnowledgeNodeStatus;
      summary: string;
    }[];
    outgoing: {
      key: string;
      path: Path;
      status: KnowledgeNodeStatus;
      summary: string;
    }[];
    missing: string[];
    issues: KnowledgeIssueRow[];
  }>;
}

interface WorkspaceTools {
  /** Read workspace setup or `.litecode/{excludes,mcp,custom_tools,apps}.json` configuration guides. */
  help(args?: {
    topic?: "overview" | "setup" | "excludes" | "mcp" | "custom_tools" | "apps";
  }): Promise<{
    topic: "overview" | "setup" | "excludes" | "mcp" | "custom_tools" | "apps";
    content: string;
  }>;
  /** Validate `.litecode/{excludes,mcp,custom_tools,apps}.json` in one check. */
  refresh(args?: NoArgs): Promise<{
    ok: boolean;
    excludes_ok: boolean;
    mcp_ok: boolean;
    custom_tools_ok: boolean;
    apps_ok: boolean;
    issues: string[];
  }>;
  /** Read live runtime workspace status: active excludes, loaded MCP servers, custom tools, and Apps. */
  status(args?: NoArgs): Promise<{
    excludes: string;
    mcp: {
      id: string;
      enabled: boolean;
      origin: string;
      state: string;
      command: string;
    }[];
    custom_tools: {
      id: string;
      suite: string | null;
      enabled: boolean;
      origin: string;
      timeout_secs: Integer;
      command: string;
    }[];
    apps: {
      id: string;
      kind: string;
      status: string;
      url: string | null;
      error: string | null;
    }[];
  }>;
}

interface SubagentTools {
  /** Launch a configured subagent child session asynchronously. */
  launch(args: {
    /** Subagent id from allowed_subagents. */
    agent: string;
    /** Brief statement of the child's owned scope. */
    responsibility: string;
    /** Initial prompt delivered to the child session. */
    prompt: string;
  }): Promise<{
    id: string;
  }>;
  /** List all descendant child sessions of this session with current status. Past transcripts are readable at `.litecode/sessions/<id>.md`. */
  list(args?: NoArgs): Promise<{
    sessions: {
      id: string;
      agent: string;
      responsibility: string;
      state: string;
      reason?: string;
    }[];
  }>;
  /** Queue, steer, or stop-and-send a follow-up message to a child subagent session. */
  send(args: {
    id: string;
    message: string;
    mode?: "queue" | "steer" | "stop_and_send";
  }): Promise<{
    status: "queued" | "steered" | "started";
    position?: Integer;
  }>;
  /** Stop the active running turn of a child subagent session. */
  stop(args: {
    id: string;
  }): Promise<{
    status: "stopped" | "nothing_running";
    reason?: string;
    output?: string;
  }>;
  /** Wait for subagent children to finish. Pass `ids` to wait for specific children, or omit/pass empty to wait for all running children. */
  wait(args?: {
    /** Child session ids to wait for; omit or pass `[]` to wait for all running children. */
    ids?: string[];
  }): Promise<{
    settled: {
      id: string;
      reason: string;
      responsibility?: string;
      output: string;
    }[];
    skipped?: {
      id: string;
      reason: string;
    }[];
  }>;
}

interface BotTools {
  /** Create a peer/owned bot with its own session in this workspace. */
  create(args: {
    name: string;
    description?: string;
  }): Promise<{
    id: string;
    name: string;
    session_id: string;
  }>;
  /** List visible bots in this org scope with live session status. */
  list(args?: NoArgs): Promise<{
    caller_id: string;
    bots: {
      id: string;
      name: string;
      session_id: string;
      status: string;
      is_self: boolean;
      description: string;
    }[];
  }>;
  /** Queue a message for another bot's session without waiting. */
  send(args: {
    bot: string;
    message: string;
  }): Promise<{
    id: string;
    name: string;
    session_id: string;
    queued: boolean;
  }>;
}

type BrowserPage = {
  active: boolean;
  agentOwned: boolean;
  id: string;
  title: string;
  url: string;
  visible: boolean;
};

type Location = {
  /** Source file path. */
  path: string;
  /** 1-based line number. */
  line: Integer;
  /** 1-based UTF-16 column on that line. */
  character: Integer;
  /** Optional end column. */
  end_character?: Integer;
  /** Optional end line. */
  end_line?: Integer;
};
type LocationsData = {
  locations: Location[];
};
type PathInput = {
  /** Source file under the workspace; workspace-relative is preferred. */
  path: Path;
};
type RangeInput = {
  /** 1-based line number. */
  line: Integer;
  /** 1-based UTF-16 column on that line. */
  character: Integer;
  /** Source file under the workspace; workspace-relative is preferred. */
  path: Path;
};
type SymbolInfo = {
  /** Symbol name. */
  name: string;
  /** Symbol kind label supplied by the language server. */
  kind: string;
  /** 1-based line number. */
  line: Integer;
  /** 1-based UTF-16 column on that line. */
  character: Integer;
  /** Optional end column. */
  end_character?: Integer;
  /** Optional end line. */
  end_line?: Integer;
  /** Optional source file path. */
  path?: string;
};
type SymbolsData = {
  symbols: SymbolInfo[];
};

type RejectedItem = {
  /** 0-based input item index. */
  index: Integer;
  /** empty_text | text_too_long | invalid_id | unknown_id | limit_exceeded. */
  reason: string;
  id?: string;
  /** Which limit the reason names, and by how much this item misses it. */
  detail?: string;
};

interface Tools {
  /** Apply replacements serially; matching edits stay saved on disk even if another item fails and rejects. A single edit is an array of one. */
  apply_edits(args: {
    edits: Array<{
      /** Prefer a workspace-relative path. */
      path: Path;
      /** Exact file text to find. Must match exactly one place. */
      old_string: string;
      /** Replacement text. Use an empty string to delete old_string. */
      new_string: string;
    }>; // Replacements applied serially; later items on the same path see earlier successful writes.
  }): Promise<{
    results: Array<{
      path: string;
    }>;
  }>;
  /** Find files by path glob. Pass directly to `inspect(r)`—renders `paths` one per line. */
  glob(args: {
    pattern: string; // Glob relative to path, or to the workspace root when path is omitted.
    limit?: Integer; // Maximum paths to return. 1-5000. @default 1000
    path?: Path; // Optional directory to search under.
  }): Promise<{
    paths: string[]; // Matching paths, sorted by depth, then parent directory, then name.
  }>;
  /** Search file contents. Pass directly to `inspect(r)`—renders `hits` as a flat table. */
  grep(args: {
    pattern: string; // Regular expression over file contents, unless literal is true.
    before?: Integer; // Lines shown before each hit. 0-10. @default 0
    after?: Integer; // Lines shown after each hit. 0-10. @default 0
    glob?: string; // One glob or comma-separated globs. A leading ! excludes. Relative to path.
    ignore_case?: boolean; // Ignore case when matching. @default false
    limit?: Integer; // Maximum hits to return. 1-100. @default 40
    literal?: boolean; // Search for pattern as plain text. @default false
    path?: Path; // File or directory to search. Defaults to the workspace.
  }): Promise<{
    hits: Array<{
      path: string; // Source file path.
      line: Integer; // 1-based match line.
      text: string; // Matching line text (up to 500 characters).
    }>;
  }>;
  /** Read lines from one file or archived session transcript. Pass directly to `inspect(r)`—renders `line: text` verbatim without `.lines.map(...)`. */
  read(args: {
    path: Path; // Prefer a workspace-relative path. Past session transcripts are readable at .litecode/sessions/<session_id>.md.
    start_line?: Integer; // First line to read, 1-based, inclusive. @default 1
    limit?: Integer; // Lines to return. 1-5000. @default 2000
  }): Promise<{
    lines: Array<{
      line: Integer; // 1-based line number.
      text: string; // Line content.
    }>; // Lines for this page, in file order.
  }>;
  /** Replace a file's contents. */
  write(args: {
    content: string; // Content to write to the file.
    path: Path; // Prefer a workspace-relative path.
  }): Promise<{
    path: string; // Workspace-relative path inside the workspace; requested path outside it.
  }>;

  /** Semantic search over the workspace code index. */
  code_search(args: {
    query: string; // One natural-language or code-token query.
    include_pattern?: string; // Optional glob filter for workspace paths.
    min_score?: number; // Minimum raw dense cosine similarity for dense-only hits. 0–1. Lexical hits are not subject to this floor; 0 disables it. @default 0.8
    top_k?: Integer; // Maximum hits. 1–20. @default 8
  }): Promise<{
    // Empty if the search completed but found no matching chunks.
    hits: {
      path: string; // Source file path.
      anchor_line: Integer; // Query-relevant anchor line.
      start_line: Integer; // First line in the returned snippet.
      end_line: Integer; // Last line in the returned snippet.
      symbol?: string; // Optional AST symbol enclosing the anchor.
      via: "lex" | "dense" | "both"; // Which retrieval leg(s) admitted this chunk.
      dense_similarity: number; // Raw dense cosine similarity; 0.0 means the hit is lexical-only.
      text: string; // The anchor line itself, cheap enough for a table cell.
      snippet: string; // Source excerpt (up to 24 lines).
    }[];
  }>;
  /** Search past session transcripts. */
  session_search(args: {
    query: string; // What to find in past session transcripts. Literal words or a phrase.
    session_id?: string; // Optional session scope: full id, unique prefix, or the handle from a result.
    own_session?: boolean; // Search only this session's earlier transcript. Cannot be combined with session_id.
    limit?: Integer; // Maximum rows. 1–50. @default 20
  }): Promise<{
    // Flat rank order; not grouped by session.
    hits: {
      session: string; // Shortest unique session handle, also accepted by `session_id`.
      bot_name?: string; // Derived bot name for this session, if any. Never a stored session field.
      trashed?: boolean; // True when this session is currently in the workspace trash.
      age: string; // Relative age of the session's last update.
      line: Integer; // 1-based rendered transcript line of the hit.
      role: "conversation" | "reasoning" | "action" | "outcome" | "unknown"; // Content role of the row.
      via: string; // Evidence that found this row, in rank order: `exact`, `prox`, `lex`, `sem`, `fuzzy`, joined by `+`.
      summary: string; // Collapsed one-line hit text.
    }[];
    total: Integer; // Total matching rows before `limit` is applied.
    truncated: boolean; // True when `total` exceeds the returned rows.
    semantic: boolean; // False when the semantic leg was unavailable: the hits are lexical only.
  }>;

  /** Run a non-interactive shell command (stdin closed). Waits up to timeout_ms; commands still running auto-promote to background and deliver an exit notice with log path when done. Pass directly to `inspect(r)`—prints raw output and prepends `exit_code` only when non-zero. */
  exec_command(args: {
    cmd: string; // Shell command to execute.
    workdir?: string; // Working directory; defaults to the workspace root (follows active exec permission mode).
    timeout_ms?: Integer; // Wait timeout in ms before auto-promoting to background (1000-300000, default 60000).
    background?: boolean; // True starts in the background and returns immediately after initial output capture.
  }): Promise<{
    /** Process exit code once exited; null when still running in the background. */
    exit_code: Integer | null;
    /** Combined stdout/stderr captured before returning. */
    output: string;
    /** Background job id (present only when running in the background); pass to `stop_command`. */
    job_id?: string;
  }>;
  /** Stop a background command started in this session by its `job_id`. */
  stop_command(args: {
    job_id: string; // Background job_id returned by exec_command or reminder/background.
  }): Promise<{
    /** Background job id that was stopped. */
    job_id: string;
    /** True if the job was still running when stop was requested. */
    stopped: boolean;
  }>;

  /** Fetch one http(s) URL. */
  webfetch(args: {
    url: string; // URL to fetch. Only http(s) URLs are accepted.
    format?: "text" | "markdown" | "html"; // Desired output format. @default "markdown"
  }): Promise<{
    body?: string; // Empty for a non-2xx answer: the status carries the fact.
    format?: "text" | "markdown" | "html";
    status?: Integer; // HTTP status of the final response, 2xx or not.
    url?: string;
  }>;
  /** Search the web. */
  websearch(args: {
    query: string; // Search query.
    top_k?: Integer; // Number of results, best first. 1–100. @default 10
  }): Promise<{
    // At most top_k hits, best first; empty when the search found nothing.
    results: {
      snippet: string; // Query-relevant excerpt from the page, as returned by the provider.
      title: string;
      url: string;
    }[];
  }>;

  /** Click one interactive element on the visible page. */
  browser_click(args: {
    ref: string; // Element reference from the latest browser_read.
    page_id?: string; // Optional page id. Omit for the active visible tab.
  }): Promise<{
    page_id: string;
    ref: string;
    tag: string;
    text: string;
    title: string;
    url: string;
  }>;
  /** Close an agent-owned browser tab. */
  browser_close(args: {
    page_id: string; // Browser page id from browser_open or browser_list.
  }): Promise<{
    closed: boolean;
    id: string;
    fallback?: boolean;
  }>;
  /** List open browser tabs. */
  browser_list(args?: NoArgs): Promise<{
    active_id: string;
    pages: BrowserPage[];
  }>;
  /** Open a visible browser tab. */
  browser_open(args: {
    url: string; // http(s) URL to open in a visible browser tab.
  }): Promise<BrowserPage>;
  /** Read the current visible browser page. */
  browser_read(args: {
    max_chars?: Integer; // Maximum body text characters. 1000–30000. @default 12000
    page_id?: string; // Optional page id. Omit for the active visible tab.
  }): Promise<{
    elements: {
      ref: string; // Element reference from the latest browser_read.
      tag: string;
      text: string;
      href?: string;
      type?: string;
    }[];
    page_id: string;
    text: string;
    title: string;
    truncated: boolean;
    url: string;
  }>;
  /** Type text into one input on the visible page. */
  browser_type(args: {
    ref: string; // Input reference from the latest browser_read.
    text: string; // Text to set on the focused input.
    page_id?: string; // Optional page id. Omit for the active visible tab.
  }): Promise<{
    page_id: string;
    ref: string;
    tag: string;
    text: string;
    title: string;
    url: string;
  }>;

  /** List diagnostics for one source file. */
  diagnostics(args: PathInput): Promise<{
    items: {
      severity: string; // Severity name mapped from the LSP number: Error, Warning, Information, Hint; Unknown for anything else.
      path: string; // Source file path.
      line: Integer; // 1-based line number.
      character: Integer; // 1-based UTF-16 column on that line.
      message: string; // Human-readable diagnostic.
    }[];
  }>;
  /** List symbols in one source file. */
  document_symbol(args: PathInput): Promise<SymbolsData>;
  /** List references at a file position. */
  find_references(args: RangeInput): Promise<LocationsData>;
  /** Jump to definition at a file position. */
  go_to_definition(args: RangeInput): Promise<LocationsData>;
  /** Jump to implementations at a file position. */
  go_to_implementation(args: RangeInput): Promise<LocationsData>;
  /** Fetch hover docs or type information at a file position. */
  hover(args: RangeInput): Promise<
    // One hover answer.
    {
      markdown: string; // Flattened hover text, not raw LSP JSON.
    }
  >;
  /** Search symbols across the workspace. */
  workspace_symbol(args: {
    query: string; // Symbol name or fragment to search across the workspace.
    path?: string; // Optional source file that selects/starts the project's language server. Required only when more than one server is running.
  }): Promise<SymbolsData>;

  /** Delete entries by id from the current session's working memory. */
  memory_delete(args: {
    ids: string[]; // Entry ids to delete.
  }): Promise<{
    count: Integer; // Entries after the batch.
    deleted: string[]; // Deleted ids.
    rejected: RejectedItem[];
  }>;
  /** Return the authoritative current session memory snapshot. */
  memory_list(args?: NoArgs): Promise<{
    count: Integer; // Number of entries in this snapshot.
    // Authoritative current entries, in insertion order.
    entries: {
      id: string;
      text: string;
      updated_at: Integer; // Milliseconds since Unix epoch.
    }[];
    limit: Integer; // Maximum entries the session can hold.
    total: Integer; // Entries in the whole session memory.
    total_chars: Integer; // Characters across all entry texts.
  }>;
  /** Add or update small, durable session memory entries. */
  memory_upsert(args: {
    // Memory entries to add or update.
    entries: {
      text: string; // Entry text, trimmed. 1-200 characters; duplicate text updates the existing entry.
      id?: string; // Optional existing id. Omit to add or update by text.
    }[];
  }): Promise<{
    added: string[]; // New ids.
    count: Integer; // Entries after the batch.
    rejected: RejectedItem[];
    total_chars: Integer; // Characters after the batch.
    updated: string[]; // Updated ids.
  }>;

  /** Ask the user one or more structured questions via UI cards (free-text option included by system). */
  ask_user(args: {
    /** Optional card title shown above the questions. */
    summary?: string;
    questions: {
      /** Stable id keyed in answers. */
      id: string;
      /** Question text shown to the user. */
      prompt: string;
      /** Two or more choices for this question. */
      options: {
        /** Stable id returned in answers. */
        id: string;
        /** Display label shown to the user. */
        label: string;
      }[];
      /** When true, the user may select multiple choices. Default false. */
      multi_select?: boolean;
    }[];
  }): Promise<{
    outcome: "answered" | "skipped" | "no_foreground_session";
    answers: {
      id: string;
      selected: string[];
      free_text?: string;
    }[];
    text: string;
  }>;

  todo: TodoTools;
  plan: PlanTools;
  knowledge: KnowledgeTools;
  workspace: WorkspaceTools;
  subagent: SubagentTools;
  bot: BotTools;
}

declare const tools: Tools;
