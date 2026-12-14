import type {
  LspEngineDetail,
  RetrievalCorpusError,
  RetrievalCorpusStatus,
  RetrievalEngineDetail,
} from "../../../../api/workspace";
import i18n from "../../../../i18n";

export type EngineUsable = "stopped" | "unavailable" | "warming" | "ready";

export function retrievalUsable(r: RetrievalEngineDetail): EngineUsable {
  if (!r.enabled || !r.global_enabled) return "stopped";
  if (r.state === "warming") return "warming";
  if (r.state === "failed" || !r.model_ready) return "unavailable";
  if (r.available && (r.state === "warm" || r.worker_alive)) return "ready";
  if (r.state === "cold" || r.state === "idle") {
    return r.available ? "ready" : "unavailable";
  }
  return r.available ? "ready" : "stopped";
}

export function lspUsable(l: LspEngineDetail): EngineUsable {
  if (!l.enabled) return "stopped";
  return l.active ? "ready" : "warming";
}

type BarTone = "ok" | "pending" | "busy" | "failed" | "empty";

interface RetrievalBar {
  tone: BarTone;
  pulse: boolean;
  /** 0–100, or null when unknown (scanning / no total). */
  pct: number | null;
  indeterminate: boolean;
}

/** done/total over the whole index; null when total unknown or 0. */
function corpusPct(c: RetrievalCorpusStatus): number | null {
  if (c.chunks_total === null || c.chunks_total <= 0) return null;
  const pct = Math.floor((c.chunks_done * 100) / c.chunks_total);
  return Math.max(0, Math.min(100, pct));
}

function isScanning(c: RetrievalCorpusStatus): boolean {
  return c.state === "refreshing" && c.chunks_total === null;
}

export function retrievalBar(
  r: Pick<RetrievalEngineDetail, "total" | "code">,
): RetrievalBar {
  const t = r.total;
  if (t.state === "failed" || r.code.state === "failed") {
    return { tone: "failed", pulse: false, pct: corpusPct(t) ?? 100, indeterminate: false };
  }
  if (t.state === "needs_rebuild") {
    return { tone: "empty", pulse: false, pct: 0, indeterminate: false };
  }
  if (t.state === "refreshing") {
    if (isScanning(t)) {
      return { tone: "busy", pulse: true, pct: null, indeterminate: true };
    }
    return { tone: "busy", pulse: true, pct: corpusPct(t), indeterminate: false };
  }
  // ready — "has pending work" is files_pending only (WP-142); chunks_pending
  // never drives colour, and neither feeds the percentage.
  if (t.files_pending > 0) {
    return { tone: "pending", pulse: false, pct: corpusPct(t), indeterminate: false };
  }
  return { tone: "ok", pulse: false, pct: corpusPct(t) ?? 100, indeterminate: false };
}

const REASON_KEYS: Record<RetrievalCorpusError["reason"], string> = {
  model_missing: "engines.modelMissing",
  engine_unavailable: "engines.engineUnavailable",
  engine_stopped: "engines.engineStopped",
  index_failed: "engines.indexFailed",
};

function reasonText(reason: RetrievalCorpusError["reason"]): string {
  const key = REASON_KEYS[reason];
  return key ? i18n.t(key) : reason;
}

function pctLabel(c: RetrievalCorpusStatus): string {
  if (isScanning(c)) return "scanning";
  const p = corpusPct(c);
  return p === null ? "—" : `${p}%`;
}

function corpusLine(name: string, c: RetrievalCorpusStatus): string {
  const head = `${name} ${pctLabel(c)}`;
  if (c.chunks_total === null) return head;
  return `${head} · ${c.chunks_done}/${c.chunks_total} chunks`;
}

/** Hover: Total / Code lines (+ failure line when red). */
export function retrievalTip(
  r: Pick<RetrievalEngineDetail, "total" | "code">,
): string {
  const lines = [
    `Total ${pctLabel(r.total)}`,
    corpusLine("Code", r.code),
  ];
  const err = r.total.error ?? r.code.error;
  if (err && retrievalBar(r).tone === "failed") {
    lines.push(
      `Failed: ${err.engine} · ${reasonText(err.reason)}${err.message ? ` — ${err.message}` : ""}`,
    );
  }
  return lines.join("\n");
}

/** Poll faster while the backend is moving (or just after a refresh click). */
export function retrievalBusy(r: Pick<RetrievalEngineDetail, "total">): boolean {
  return r.total.state === "refreshing";
}
