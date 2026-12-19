import type { IDockviewPanelProps } from "dockview-react";
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { CircleNotch, MagnifyingGlass, Trash } from "@phosphor-icons/react";

import {
  getEnginesDetail,
  retrievalSearch,
  type RetrievalSearchHit,
  type SessionSearchGroup,
  type SessionSearchPage,
} from "../../api/workspace";
import i18n from "../../i18n";
import { useEditorStore } from "../../stores/editorStore";
import { useDockWorkspaceId, usePanelVisible } from "../../lib/panelVisibility";
import { usePanelVisible as useDockTabVisible } from "../hooks/usePanelVisible";
import { ENGINES_CHANGED_EVENT } from "./settings/engines/embedInstall";
import {
  fileBaseName,
  fileDir,
  SearchResultGroupCard,
  SearchResultList,
  SearchSection,
} from "../../components/SearchResults";
import type {
  SearchResultGroup,
  SearchResultLine,
} from "../../components/SearchResults";
import { openKnownSessionPanel } from "../../lib/sessionPanelNav";
import { getSessionBucket, useSessionStore } from "../../stores/sessionStore";

const TEXT_DEBOUNCE_MS = 280;
const SEMANTIC_DEBOUNCE_MS = 3000;
const WARM_POLL_MS = 5000;

type SearchTarget = "workspace" | "sessions";

function SearchLaneHeader({
  label,
  count,
  loading = false,
  badge,
}: {
  label: string;
  count: number;
  loading?: boolean;
  badge?: ReactNode;
}) {
  return (
    <div className="flex items-center gap-1.5 px-2 pb-1 pt-2 text-dk-2xs uppercase tracking-wide text-(--_dk-text-muted)">
      <span>{label}</span>
      {badge}
      {loading ? (
        <span
          role="status"
          aria-label="Searching"
          className="inline-flex shrink-0"
        >
          <CircleNotch
            size={11}
            className="animate-spin text-(--_dk-text-disabled)"
            aria-hidden
          />
        </span>
      ) : (
        <span className="text-(--_dk-text-disabled)">({count})</span>
      )}
    </div>
  );
}

function ToggleChip({
  label,
  title,
  active,
  caps = false,
  onClick,
}: {
  label: string;
  title: string;
  active: boolean;
  caps?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      title={title}
      aria-pressed={active}
      onClick={onClick}
      className={`inline-flex h-5 items-center rounded px-1.5 text-dk-2xs font-medium ${
        caps ? "uppercase tracking-wide" : ""
      } ${
        active
          ? "bg-(--_dk-ix-bg-selected) text-(--_dk-text-secondary)"
          : "text-(--_dk-text-muted) hover:text-(--_dk-text-secondary)"
      }`}
    >
      {label}
    </button>
  );
}

/** Group flat code hits by file → lines (sorted by line number). Mirrors VSCode. */
function buildCodeGroups(
  hits: RetrievalSearchHit[],
  onOpenFile: (hit: RetrievalSearchHit) => void,
  highlight: string,
  highlightCaseSensitive: boolean,
): SearchResultGroup[] {
  const byPath = new Map<string, SearchResultLine[]>();
  for (const hit of hits) {
    const lines = byPath.get(hit.path) ?? [];
    lines.push({
      id: `${hit.path}:${hit.start_line}`,
      lineLabel: String(hit.start_line),
      text: hit.summary,
      onOpen: () => onOpenFile(hit),
    });
    byPath.set(hit.path, lines);
  }
  return [...byPath.entries()]
    .sort((a, b) => a[0].localeCompare(b[0]))
    .map(([path, lines]) => {
      lines.sort((a, b) => Number(a.lineLabel) - Number(b.lineLabel));
      return {
        key: path,
        title: fileBaseName(path),
        subtitle: fileDir(path),
        lines,
        highlight,
        highlightCaseSensitive,
      };
    });
}

/** Group server session groups into SearchResultGroup cards. */
function sessionGroupsToCards(
  groups: SessionSearchGroup[],
  highlight: string,
  highlightCaseSensitive: boolean,
  onOpen: (sessionId: string, revealSeq?: number) => void,
): SearchResultGroup[] {
  return groups.map((group) => ({
    key: group.session_id,
    title: group.session_id.slice(0, 8),
    subtitle: sessionGroupSubtitle(group),
    icon: group.trashed ? (
      <span
        title={i18n.t("session.inTrash")}
        aria-label={i18n.t("session.inTrash")}
        data-session-trashed="true"
        className="inline-flex shrink-0 items-center text-(--_dk-text-muted)"
      >
        <Trash size={11} aria-hidden />
      </span>
    ) : undefined,
    matchCount: group.match_count,
    onOpenTitle: () => onOpen(group.session_id),
    lines: group.hits.map((hit) => ({
      id: `${group.session_id}:${hit.seq}:${hit.line}`,
      lineLabel: String(hit.line),
      text: hit.summary,
      onOpen: () => onOpen(group.session_id, hit.seq),
    })),
    highlight,
    highlightCaseSensitive,
  }));
}

function sessionGroupSubtitle(group: SessionSearchGroup): string {
  const created = formatSessionTime(group.created_time);
  const updated = formatSessionTime(group.updated_time);
  const times = [created, updated].filter(Boolean).join(" → ");
  return [times, group.path].filter(Boolean).join(" · ");
}

function formatSessionTime(ms: number): string {
  if (!ms) return "";
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return "";
  return d.toISOString().replace("T", " ").slice(0, 16);
}

function mergeSessionPage(
  prev: SessionSearchPage | null,
  next: SessionSearchPage,
): SessionSearchPage {
  if (!prev || next.offset === 0) return next;
  const groups = prev.groups.map((g) => ({ ...g, hits: [...g.hits] }));
  for (const incoming of next.groups) {
    const last = groups[groups.length - 1];
    if (last && last.session_id === incoming.session_id) {
      last.hits = [...last.hits, ...incoming.hits];
    } else {
      groups.push({ ...incoming, hits: [...incoming.hits] });
    }
  }
  return { ...next, groups };
}

function uniqueMatchCount(groups: SessionSearchGroup[]): number {
  const seen = new Set<string>();
  let total = 0;
  for (const group of groups) {
    if (seen.has(group.session_id)) continue;
    seen.add(group.session_id);
    total += group.match_count;
  }
  return total;
}

export function SearchPanel(props: IDockviewPanelProps) {
  const openFileAt = useEditorStore((s) => s.openFileAt);
  const [target, setTarget] = useState<SearchTarget>("workspace");
  const [query, setQuery] = useState("");
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);
  const [isRegex, setIsRegex] = useState(false);
  const [include, setInclude] = useState("");
  const [exclude, setExclude] = useState("");
  const [textHits, setTextHits] = useState<RetrievalSearchHit[]>([]);
  const [semanticHits, setSemanticHits] = useState<RetrievalSearchHit[]>([]);
  const [sessionPage, setSessionPage] = useState<SessionSearchPage | null>(
    null,
  );
  const [sessionMoreBusy, setSessionMoreBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [textBusy, setTextBusy] = useState(false);
  const [semBusy, setSemBusy] = useState(false);
  const [semPending, setSemPending] = useState(false);
  const [semanticEnabled, setSemanticEnabled] = useState(false);
  const [retrievalReady, setRetrievalReady] = useState(false);
  const [cudaOrt, setCudaOrt] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const textDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const semDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const sessionDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastTextKeyRef = useRef<string | null>(null);
  const lastSemKeyRef = useRef<string | null>(null);
  const lastSessionKeyRef = useRef<string | null>(null);
  const textGenRef = useRef(0);
  const semGenRef = useRef(0);
  const sessionGenRef = useRef(0);

  const dockWsId = useDockWorkspaceId();
  const workspaceVisible = usePanelVisible();
  const tabVisible = useDockTabVisible(props.api);
  const panelVisible = workspaceVisible && tabVisible;
  const routeOpen = useCallback(
    (sessionId: string, revealSeq?: number) => {
      const state = useSessionStore.getState();
      const rows = getSessionBucket(state, dockWsId || undefined).sessions;
      openKnownSessionPanel(sessionId, rows, revealSeq, dockWsId || undefined);
    },
    [dockWsId],
  );

  const clearTimers = () => {
    if (textDebounceRef.current) clearTimeout(textDebounceRef.current);
    if (semDebounceRef.current) clearTimeout(semDebounceRef.current);
    if (sessionDebounceRef.current) clearTimeout(sessionDebounceRef.current);
    textDebounceRef.current = null;
    semDebounceRef.current = null;
    sessionDebounceRef.current = null;
  };

  const refreshWarm = useCallback(async () => {
    try {
      const detail = await getEnginesDetail(dockWsId || undefined);
      const retrieval = detail.retrieval;
      const enabled =
        retrieval.enabled &&
        retrieval.global_enabled &&
        retrieval.model_ready &&
        retrieval.state !== "failed";
      setSemanticEnabled(enabled);
      setRetrievalReady(enabled && retrieval.available && (retrieval.state === "warm" || retrieval.worker_alive));
      setCudaOrt(retrieval.embed_device === "cuda-ort");
    } catch {
      setSemanticEnabled(false);
      setRetrievalReady(false);
      setCudaOrt(false);
    }
  }, [dockWsId]);

  useEffect(() => {
    if (!panelVisible) return;
    void refreshWarm();
    const onEnginesChanged = () => void refreshWarm();
    window.addEventListener(ENGINES_CHANGED_EVENT, onEnginesChanged);
    const id = setInterval(() => {
      void refreshWarm();
    }, WARM_POLL_MS);
    return () => {
      window.removeEventListener(ENGINES_CHANGED_EVENT, onEnginesChanged);
      clearInterval(id);
    };
  }, [panelVisible, refreshWarm]);

  const runTextSearch = useCallback(
    async (q: string, key: string) => {
      const trimmed = q.trim();
      const gen = ++textGenRef.current;
      if (!trimmed) {
        lastTextKeyRef.current = null;
        setTextHits([]);
        setError(null);
        return;
      }
      setTextBusy(true);
      setError(null);
      try {
        const data = await retrievalSearch(
          {
            query: trimmed,
            corpus: "code",
            case_sensitive: caseSensitive,
            whole_word: wholeWord,
            is_regex: isRegex,
            include: include.trim() || undefined,
            exclude: exclude.trim() || undefined,
            top_k: 50,
            include_semantic: false,
          },
          dockWsId || undefined,
        );
        if (gen !== textGenRef.current) return;
        lastTextKeyRef.current = key;
        setTextHits(data.text ?? []);
      } catch (e) {
        if (gen !== textGenRef.current) return;
        lastTextKeyRef.current = null;
        setTextHits([]);
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        if (gen === textGenRef.current) {
          setTextBusy(false);
        }
      }
    },
    [caseSensitive, wholeWord, isRegex, include, exclude, dockWsId],
  );

  const runSemanticSearch = useCallback(
    async (q: string, key: string) => {
      const trimmed = q.trim();
      const gen = ++semGenRef.current;
      if (!trimmed || !retrievalReady || !semanticEnabled) {
        if (!trimmed && gen === semGenRef.current) {
          lastSemKeyRef.current = null;
          setSemanticHits([]);
        }
        return;
      }
      setSemBusy(true);
      setSemPending(true);
      try {
        const data = await retrievalSearch(
          {
            query: trimmed,
            corpus: "code",
            case_sensitive: caseSensitive,
            include: include.trim() || undefined,
            top_k: 50,
            include_semantic: true,
          },
          dockWsId || undefined,
        );
        if (gen !== semGenRef.current) return;
        lastSemKeyRef.current = key;
        setSemanticHits(data.semantic ?? []);
      } catch {
        if (gen === semGenRef.current) lastSemKeyRef.current = null;
      } finally {
        if (gen === semGenRef.current) {
          setSemBusy(false);
          setSemPending(false);
        }
      }
    },
    [retrievalReady, semanticEnabled, caseSensitive, include, dockWsId],
  );

  const runSessionSearch = useCallback(
    async (q: string, key: string) => {
      const trimmed = q.trim();
      const gen = ++sessionGenRef.current;
      if (!trimmed) {
        lastSessionKeyRef.current = null;
        setSessionPage(null);
        setError(null);
        return;
      }
      setTextBusy(true);
      setError(null);
      try {
        const data = await retrievalSearch(
          {
            query: trimmed,
            corpus: "session",
            case_sensitive: caseSensitive,
            include_semantic: true,
            offset: 0,
          },
          dockWsId || undefined,
        );
        if (gen !== sessionGenRef.current) return;
        lastSessionKeyRef.current = key;
        setSessionPage(
          data.session_page ?? {
            groups: [],
            offset: 0,
            next_offset: 0,
            has_more: false,
          },
        );
      } catch (e) {
        if (gen !== sessionGenRef.current) return;
        lastSessionKeyRef.current = null;
        setSessionPage(null);
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        if (gen === sessionGenRef.current) {
          setTextBusy(false);
        }
      }
    },
    [caseSensitive, dockWsId],
  );

  const loadMoreSessions = useCallback(async () => {
    const page = sessionPage;
    const trimmed = query.trim();
    if (!page?.has_more || !trimmed) return;
    const gen = sessionGenRef.current;
    setSessionMoreBusy(true);
    try {
      const data = await retrievalSearch(
        {
          query: trimmed,
          corpus: "session",
          case_sensitive: caseSensitive,
          include_semantic: true,
          offset: page.next_offset,
        },
        dockWsId || undefined,
      );
      if (gen !== sessionGenRef.current) return;
      const next = data.session_page;
      if (next) setSessionPage((prev) => mergeSessionPage(prev, next));
    } catch (e) {
      if (gen !== sessionGenRef.current) return;
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (gen === sessionGenRef.current) {
        setSessionMoreBusy(false);
      }
    }
  }, [sessionPage, query, caseSensitive, dockWsId]);

  // Independent workspace text search lane (never triggered by semantic engine state).
  useEffect(() => {
    if (textDebounceRef.current) clearTimeout(textDebounceRef.current);
    textDebounceRef.current = null;
    const trimmed = query.trim();
    if (target !== "workspace" || !trimmed) {
      textGenRef.current += 1;
      lastTextKeyRef.current = null;
      if (target === "workspace") {
        setTextHits([]);
        setError(null);
        setTextBusy(false);
      }
      return;
    }
    const key = JSON.stringify([
      dockWsId ?? "",
      trimmed,
      caseSensitive,
      wholeWord,
      isRegex,
      include.trim(),
      exclude.trim(),
    ]);
    if (lastTextKeyRef.current === key) return;
    textDebounceRef.current = setTimeout(() => {
      void runTextSearch(trimmed, key);
    }, TEXT_DEBOUNCE_MS);
    return () => {
      if (textDebounceRef.current) clearTimeout(textDebounceRef.current);
      textDebounceRef.current = null;
    };
  }, [
    target,
    query,
    caseSensitive,
    wholeWord,
    isRegex,
    include,
    exclude,
    dockWsId,
    runTextSearch,
  ]);

  // Independent workspace semantic search lane (unaffected by wholeWord/isRegex/exclude
  // and deduplicated so repeated warm polls never re-fire unchanged queries).
  useEffect(() => {
    if (semDebounceRef.current) clearTimeout(semDebounceRef.current);
    semDebounceRef.current = null;
    const trimmed = query.trim();
    if (target !== "workspace" || !trimmed || !semanticEnabled) {
      semGenRef.current += 1;
      lastSemKeyRef.current = null;
      setSemanticHits([]);
      setSemBusy(false);
      setSemPending(false);
      return;
    }
    const key = JSON.stringify([
      dockWsId ?? "",
      trimmed,
      caseSensitive,
      include.trim(),
    ]);
    if (lastSemKeyRef.current === key) {
      setSemPending(false);
      return;
    }
    semGenRef.current += 1;
    setSemanticHits([]);
    setSemBusy(false);
    setSemPending(true);
    if (!retrievalReady) return;
    semDebounceRef.current = setTimeout(() => {
      void runSemanticSearch(trimmed, key);
    }, SEMANTIC_DEBOUNCE_MS);
    return () => {
      if (semDebounceRef.current) clearTimeout(semDebounceRef.current);
      semDebounceRef.current = null;
    };
  }, [
    target,
    query,
    caseSensitive,
    include,
    dockWsId,
    semanticEnabled,
    retrievalReady,
    runSemanticSearch,
  ]);

  // Independent session search lane.
  useEffect(() => {
    if (sessionDebounceRef.current) clearTimeout(sessionDebounceRef.current);
    sessionDebounceRef.current = null;
    const trimmed = query.trim();
    if (target !== "sessions" || !trimmed) {
      sessionGenRef.current += 1;
      lastSessionKeyRef.current = null;
      if (target === "sessions") {
        setSessionPage(null);
        setError(null);
        setTextBusy(false);
        setSessionMoreBusy(false);
      }
      return;
    }
    const key = JSON.stringify([dockWsId ?? "", trimmed, caseSensitive]);
    if (lastSessionKeyRef.current === key) return;
    sessionDebounceRef.current = setTimeout(() => {
      void runSessionSearch(trimmed, key);
    }, TEXT_DEBOUNCE_MS);
    return () => {
      if (sessionDebounceRef.current) clearTimeout(sessionDebounceRef.current);
      sessionDebounceRef.current = null;
    };
  }, [target, query, caseSensitive, dockWsId, runSessionSearch]);

  useEffect(() => {
    const focus = () => inputRef.current?.focus();
    window.addEventListener("litecode:focus-workspace-search", focus);
    return () =>
      window.removeEventListener("litecode:focus-workspace-search", focus);
  }, []);

  const switchTarget = (next: SearchTarget) => {
    if (next === target) return;
    clearTimers();
    lastTextKeyRef.current = null;
    lastSemKeyRef.current = null;
    lastSessionKeyRef.current = null;
    setTarget(next);
    setTextHits([]);
    setSemanticHits([]);
    setSemBusy(false);
    setSemPending(false);
    setSessionPage(null);
    setError(null);
  };

  const onOpenFile = (hit: RetrievalSearchHit) => {
    void openFileAt(hit.path, hit.start_line, undefined, dockWsId || undefined);
  };

  const hasQuery = query.trim().length > 0;
  const busy = textBusy || semBusy || semPending;
  const semanticLoading =
    target === "workspace" &&
    hasQuery &&
    semanticEnabled &&
    (!retrievalReady || semPending || semBusy);
  const semanticGroups =
    target === "workspace" && semanticEnabled
      ? buildCodeGroups(
          semanticHits,
          onOpenFile,
          query.trim(),
          caseSensitive,
        ).map((group) => ({ ...group, key: `semantic:${group.key}` }))
      : [];
  const textGroups =
    target === "workspace"
      ? buildCodeGroups(textHits, onOpenFile, query.trim(), caseSensitive).map(
          (group) => ({ ...group, key: `text:${group.key}` }),
        )
      : [];
  const resultCount = semanticGroups.length + textGroups.length;

  return (
    <div className="flex h-full flex-col bg-(--_dk-sidepanel)">
      <div className="panel-head-stack space-y-2">
        <div className="flex flex-wrap items-center gap-1">
          <ToggleChip
            label={i18n.t("search.workspace")}
            title={i18n.t("search.workspaceTitle")}
            active={target === "workspace"}
            caps
            onClick={() => switchTarget("workspace")}
          />
          <ToggleChip
            label={i18n.t("search.sessions")}
            title={i18n.t("search.sessionsTitle")}
            active={target === "sessions"}
            caps
            onClick={() => switchTarget("sessions")}
          />
        </div>
        <div className="flex items-center gap-1 rounded border border-(--_dk-line) bg-(--_dk-editor) px-2">
          <MagnifyingGlass
            size={12}
            className="shrink-0 text-(--_dk-text-muted)"
          />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={i18n.t(
              target === "workspace"
                ? "search.workspacePlaceholder"
                : "search.sessionsPlaceholder",
            )}
            className="min-w-0 flex-1 border-0 bg-transparent py-1 text-dk-2xs text-(--_dk-text-secondary) outline-none placeholder:text-(--_dk-text-disabled)"
          />
          {busy && (
            <span className="text-dk-2xs text-(--_dk-text-disabled)">…</span>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-1">
          <ToggleChip
            label="Aa"
            title={i18n.t("search.matchCase")}
            active={caseSensitive}
            onClick={() => setCaseSensitive((v) => !v)}
          />
          {target === "workspace" && (
            <>
              <ToggleChip
                label="Ab"
                title={i18n.t("search.matchWholeWord")}
                active={wholeWord}
                onClick={() => setWholeWord((v) => !v)}
              />
              <ToggleChip
                label=".*"
                title={i18n.t("search.useRegex")}
                active={isRegex}
                onClick={() => setIsRegex((v) => !v)}
              />
            </>
          )}
        </div>
        {target === "workspace" && (
          <div className="grid grid-cols-1 gap-1">
            <input
              value={include}
              onChange={(e) => setInclude(e.target.value)}
              placeholder={i18n.t("search.includePlaceholder")}
              className="w-full rounded border border-(--_dk-line) bg-(--_dk-editor) px-2 py-1 font-mono text-dk-2xs text-(--_dk-text-secondary) outline-none placeholder:text-(--_dk-text-disabled)"
            />
            <input
              value={exclude}
              onChange={(e) => setExclude(e.target.value)}
              placeholder={i18n.t("search.excludePlaceholder")}
              className="w-full rounded border border-(--_dk-line) bg-(--_dk-editor) px-2 py-1 font-mono text-dk-2xs text-(--_dk-text-secondary) outline-none placeholder:text-(--_dk-text-disabled)"
            />
          </div>
        )}
        {error && <p className="text-xs text-(--_dk-red-500)">{error}</p>}
        <div
          style={{ marginTop: 0 }}
          className="pointer-events-none absolute inset-x-2 bottom-0 h-px bg-(--_dk-line)"
        />
      </div>

      <div className="flex min-h-0 flex-1 flex-col">
        {target === "workspace" ? (
          <div className="min-h-0 flex-1 overflow-auto">
            <div className="py-1">
              {hasQuery ? (
                <>
                  {semanticEnabled && (
                    <>
                      <SearchLaneHeader
                        label="Semantic"
                        count={semanticHits.length}
                        loading={semanticLoading}
                        badge={
                          cudaOrt ? (
                            <span className="tag tag-ok tag-soft tag-xs">
                              cuda
                            </span>
                          ) : undefined
                        }
                      />
                      {!semanticLoading &&
                        semanticGroups.map((group) => (
                          <SearchResultGroupCard
                            key={group.key}
                            group={group}
                          />
                        ))}
                    </>
                  )}
                  <SearchLaneHeader label="Text" count={textHits.length} />
                  {textGroups.map((group) => (
                    <SearchResultGroupCard key={group.key} group={group} />
                  ))}
                  {!semanticLoading && !textBusy && resultCount === 0 && (
                    <p className="px-2 py-2 text-xs text-(--_dk-text-disabled)">
                      No matches
                    </p>
                  )}
                </>
              ) : (
                <p className="px-2 py-2 text-xs text-(--_dk-text-disabled)">
                  Type to search
                </p>
              )}
            </div>
          </div>
        ) : (
          <SearchSection
            title="Sessions"
            count={uniqueMatchCount(sessionPage?.groups ?? [])}
            empty={query.trim() ? "No session matches" : "Type to search"}
          >
            <SearchResultList
              groups={sessionGroupsToCards(
                sessionPage?.groups ?? [],
                query.trim(),
                caseSensitive,
                routeOpen,
              )}
            />
            {sessionPage?.has_more && (
              <button
                type="button"
                onClick={() => void loadMoreSessions()}
                disabled={sessionMoreBusy}
                className="mx-2 mb-2 rounded px-2 py-1 text-dk-xs text-(--_dk-text-muted) hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-secondary) disabled:opacity-50"
              >
                {sessionMoreBusy ? "Loading…" : "More"}
              </button>
            )}
          </SearchSection>
        )}
      </div>
    </div>
  );
}
