import type { ReactNode } from "react";
import { X } from "@phosphor-icons/react";
import type { HumanRow } from "../api/types";
import {
  transcriptMarkKind,
  type TranscriptMarkKind,
} from "../api/adapter";
import { openSubagentPanel } from "../lib/sessionPanelNav";
import { useDockWorkspaceId } from "../lib/panelVisibility";
import {
  contextMarkDetail,
  jobExitDetail,
  subagentExitDetail,
} from "../lib/transcriptProjection";
import { AgentMarkdown } from "./AgentMarkdown";
import { WaveText } from "./WaveText";
import { Popover } from "./ui/Popover";
import i18n from "../i18n";

function MarkLine({
  role,
  label,
  children,
  testId,
  dotClassName = "",
}: {
  role: "separator" | "status";
  label: string;
  children: ReactNode;
  testId?: string;
  dotClassName?: string;
}) {
  return (
    <div
      role={role}
      aria-label={label}
      data-testid={testId}
      className="flex items-center gap-1.5 py-1"
    >
      <span
        className={`h-1 w-1 shrink-0 rounded-full bg-(--_dk-text-disabled) ${dotClassName}`}
      />
      {children}
    </div>
  );
}

/** Clean compact summary for display: drop the "[Conversation summary]" /
 *  "[Aggressive summary]" label prefix, leaving the readable prose. */
export function readableCompactSummary(raw: string): string {
  return raw.replace(/^\[(?:Conversation|Aggressive) summary\]\s*/i, "").trim();
}

/** Cut mark between transcript items — not a divider bubble, not summary text.
 *  With a summary the whole line is clickable and opens a floating markdown
 *  panel; without one it stays a plain static cut. */
function CompactCutMark({ summary }: { summary?: string }) {
  const hasSummary = typeof summary === "string" && summary.trim().length > 0;
  if (!hasSummary) {
    return (
      <MarkLine role="separator" label="Context compacted here">
        <span className="text-dk-2xs text-(--_dk-text-disabled)">
          compaction point
        </span>
      </MarkLine>
    );
  }
  return (
    <Popover
      placement="up-right"
      width={440}
      gap={6}
      panelClassName="max-h-96 overflow-y-auto"
      trigger={({ toggle }) => (
        <button
          type="button"
          onClick={toggle}
          aria-label="Show compact summary"
          title="Show compact summary"
          className="group flex w-full cursor-pointer select-none items-center gap-1.5 rounded py-1 text-left transition-colors hover:bg-(--_dk-ix-bg-hover)"
        >
          <span className="h-1 w-1 shrink-0 rounded-full bg-(--_dk-text-disabled)" />
          <span className="text-dk-2xs text-(--_dk-text-disabled) group-hover:text-(--_dk-text-secondary)">
            compaction point
          </span>
        </button>
      )}
    >
      {({ close }) => (
        <div className="p-3">
          <div className="mb-2 flex items-center justify-between gap-2">
            <span className="text-dk-2xs font-medium text-(--_dk-text-secondary)">
              Compaction summary
            </span>
            <button
              type="button"
              onClick={close}
              aria-label="Close compact summary"
              className="flex h-4 w-4 shrink-0 items-center justify-center rounded text-(--_dk-text-muted) transition-colors hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-secondary)"
            >
              <X size={10} weight="bold" />
            </button>
          </div>
          <AgentMarkdown text={readableCompactSummary(summary)} />
        </div>
      )}
    </Popover>
  );
}

function JobExitMark({ detail }: { detail?: string }) {
  return (
    <MarkLine role="status" label="Background terminal exited">
      <span className="text-dk-2xs text-(--_dk-text-disabled)">
        {detail
          ? `background terminal exited · ${detail}`
          : "background terminal exited"}
      </span>
    </MarkLine>
  );
}

/**
 * One-line mark for the system-issued plan-execution trigger. The body is a
 * user `Item`, but the row kind is `plan/execute`: humans see which plan was
 * launched, and the row is deliberately not a revert anchor.
 */
export function PlanExecuteMark({ planPath }: { planPath?: string | null }) {
  return (
    <MarkLine
      role="status"
      label="Plan execution started"
      testId="plan-execute-mark"
    >
      <span className="text-dk-2xs text-(--_dk-text-disabled)">
        {planPath ? i18n.t("session.planPathExecute", { path: planPath }) : i18n.t("session.startExecute")}
      </span>
    </MarkLine>
  );
}

/**
 * One-line subagent completion mark. The report body stays in the log for the
 * agent; humans see a compact cut-style line, optionally opening the child.
 */
function SubagentExitMark({
  detail,
  childId,
}: {
  detail?: string;
  childId?: string;
}) {
  const dockWsId = useDockWorkspaceId();
  const label = detail ? `subagent ${detail}` : "subagent settled";
  if (!childId) {
    return (
      <MarkLine
        role="status"
        label="Subagent settled"
        testId="subagent-exit-mark"
      >
        <span className="text-dk-2xs text-(--_dk-text-disabled)">{label}</span>
      </MarkLine>
    );
  }
  return (
    <button
      type="button"
      data-testid="subagent-exit-mark"
      aria-label="Subagent settled"
      onClick={() => openSubagentPanel(childId, undefined, dockWsId || undefined)}
      className="group flex w-full cursor-pointer select-none items-center gap-1.5 rounded py-1 text-left transition-colors hover:bg-(--_dk-ix-bg-hover)"
    >
      <span className="h-1 w-1 shrink-0 rounded-full bg-(--_dk-text-disabled)" />
      <span className="text-dk-2xs text-(--_dk-text-disabled) group-hover:text-(--_dk-text-secondary)">
        {label}
      </span>
    </button>
  );
}

function ContextMark({
  detail,
  targetSessionId,
}: {
  detail?: string;
  targetSessionId?: string;
}) {
  const dockWsId = useDockWorkspaceId();
  const label = detail || "context update";
  if (!targetSessionId) {
    return (
      <MarkLine role="status" label={label} testId="context-mark">
        <span className="text-dk-2xs text-(--_dk-text-disabled)">{label}</span>
      </MarkLine>
    );
  }
  return (
    <button
      type="button"
      data-testid="context-mark"
      aria-label={label}
      onClick={() =>
        openSubagentPanel(targetSessionId, undefined, dockWsId || undefined)
      }
      className="group flex w-full cursor-pointer select-none items-center gap-1.5 rounded py-1 text-left transition-colors hover:bg-(--_dk-ix-bg-hover)"
    >
      <span className="h-1 w-1 shrink-0 rounded-full bg-(--_dk-text-disabled)" />
      <span className="text-dk-2xs text-(--_dk-text-disabled) group-hover:text-(--_dk-text-secondary)">
        {label}
      </span>
    </button>
  );
}

export { contextMarkDetail, jobExitDetail, subagentExitDetail };

/** Transient line while a compaction runs; replaced by CompactCutMark when the row lands. */
export function CompactingMark() {
  return (
    <MarkLine
      role="status"
      label="Compacting context"
      testId="compacting-now"
      dotClassName="compact-wait-dot"
    >
      <WaveText text="compacting…" className="text-dk-2xs" />
    </MarkLine>
  );
}

export function TranscriptMark({
  kind,
  summary,
  detail,
  childId,
  planPath,
}: {
  kind: TranscriptMarkKind;
  summary?: string;
  detail?: string;
  childId?: string;
  planPath?: string | null;
}) {
  switch (kind) {
    case "compact_cut":
      return <CompactCutMark summary={summary} />;
    case "context_mark":
      return <ContextMark detail={detail} targetSessionId={childId} />;
    case "job_exit":
      return <JobExitMark detail={detail} />;
    case "subagent_exit":
      return <SubagentExitMark detail={detail} childId={childId} />;
    case "plan_execute":
      return <PlanExecuteMark planPath={planPath} />;
  }
}

export function TranscriptMarkForRow({
  row,
  planPath,
}: {
  row: HumanRow;
  planPath?: string | null;
}) {
  const kind = transcriptMarkKind(row);
  if (!kind) return null;
  const ctx =
    row.kind === "ctx/state" || row.kind === "ctx/event"
      ? contextMarkDetail(row.body)
      : undefined;
  const sub =
    row.kind === "reminder/subagent_settled"
      ? subagentExitDetail(row.body.settled)
      : undefined;
  return (
    <TranscriptMark
      kind={kind}
      summary={
        kind === "compact_cut" && row.kind === "compacted"
          ? row.body.summary
          : undefined
      }
      detail={
        ctx
          ? ctx.detail
          : row.kind === "reminder/bash_exit"
            ? jobExitDetail(row.body)
            : kind === "subagent_exit"
              ? sub?.detail
              : undefined
      }
      childId={ctx ? ctx.targetSessionId : sub?.childId}
      planPath={planPath}
    />
  );
}
