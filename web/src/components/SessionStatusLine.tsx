import { useDeletedChildIds } from "../lib/useDeletedChildIds";
import i18n from "../i18n";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  CSSProperties,
  PointerEvent as ReactPointerEvent,
  ReactNode,
} from "react";
import {
  BrainIcon,
  CrosshairIcon,
  PlayIcon,
  StrategyIcon,
  TerminalIcon,
  UsersIcon,
} from "@phosphor-icons/react";

import { normalizeToolFilePath } from "../api/adapter";
import type { BashJob, HumanRow, MemoryEntry } from "../api/types";
import { readFile } from "../api/workspace";
import {
  terminalCallCommandByCallId,
  terminalRevealCallId,
} from "../lib/terminalLive";
import { paintDragCursor, viewOf } from "../lib/domView";
import { killBashJob } from "../lib/litecodeBash";
import { useBashStore } from "../stores/bashStore";
import { useEditorStore } from "../stores/editorStore";
import { useMessageStore } from "../stores/messageStore";
import { getSessionBucket, useSessionStore } from "../stores/sessionStore";
import { useTurnStore } from "../stores/turnStore";
import {
  getWorkspaceChangeBucket,
  useWorkspaceChangeStore,
} from "../stores/workspaceChangeStore";
import { useDockWorkspaceId } from "../lib/panelVisibility";
import { composerCardClass } from "./composerCard";
import { AgentMarkdown } from "./AgentMarkdown";
import { SubagentRosterPanel } from "./SubagentRosterPanel";
import { LiveTerminalView } from "./toolviews/LiveTerminalView";

type TodoItemStatus = "pending" | "in_progress" | "completed";
type TodoItem = { id: string; content: string; status: TodoItemStatus };

/** Icon-only capsule width; the expanded capsule receives remaining row space. */
const CAPSULE_BASE_PX = 36;

/** The five session-mount status families the line surfaces. */
type CapsuleId = "terminal" | "subagent" | "plan" | "todo" | "memory";

/** Drag floor (px); a content-sized panel shorter than this keeps its own
 *  height as the floor. */
export const PANEL_MIN_H = 80;
/** Exit-animation duration (ms) — matches `status-panel-exit` in chat.css. */
export const PANEL_EXIT_MS = 160;

/* No static max-height: every panel is content-sized, and the only ceiling
 *  is the pane itself. The dock's column is a flex box where this panel is the
 *  only shrinkable item (row / input / chips are `shrink-0`), so the browser
 *  stops it at the free space above the capsule row inside the agent pane —
 *  however short that pane is. The dock's own insets (px-4 pb-4 pt-4) are part
 *  of that column, so a fully-grown panel keeps the same 16px headroom on all
 *  sides (the model switcher's menu behaves the same way: clamped to its pane,
 *  not to a constant). */

/**
 * A newly-appeared background terminal claims the horizontal slot only after it
 * has survived this long. A job that dies inside the window was a short call and
 * must not flash the capsule; its icon animation and count land immediately.
 */
export const BASH_CLAIM_GRACE_MS = 1500;
/** User message the "执行计划" button sends on the human's behalf. */
export function planExecutePrompt(fromPlan = false): string {
  return i18n.t(
    fromPlan ? "session.planSwitchExecutePrompt" : "session.planExecutePrompt",
  );
}

/** @deprecated Prefer planExecutePrompt(). */
export const PLAN_EXECUTE_PROMPT = "Start executing according to the current plan.";
export const PLAN_SWITCH_EXECUTE_PROMPT =
  "Switched to default mode. Proceeding with the plan while maintaining the todo list.";

/**
 * True when the on-disk plan has a real body (planned). A blank file and the
 * heading-only stub `# Plan` are still planning — bounce the capsule, do not
 * auto-open the panel.
 */
function isPlanBodyReady(md: string): boolean {
  const t = md.trim();
  if (!t) return false;
  if (/^#\s*Plan\s*$/i.test(t)) return false;
  return true;
}

const EMPTY_BASH_JOBS: BashJob[] = [];
const EMPTY_TODO_ITEMS: TodoItem[] = [];
const EMPTY_MEMORY_ENTRIES: MemoryEntry[] = [];

/**
 * One resident row of session-mount status capsules (terminal / subagent /
 * plan / todo / memory). All five capsules are always present — no appear/disappear —
 * and keep the same glass at every state (empty capsules are NOT dimmed). In
 * `variant="subagent"` (a child session's panel) the Workers capsule is not
 * rendered — a child cannot spawn children — and plan/todo/memory belong to
 * the parent, so only the terminal capsule remains. The two actions that only
 * a human-owned session may fire (terminal Kill, plan 执行计划) are hidden.
 * Reveal / Open plan stay.
 *
 * Two-level expansion (user-fixed):
 *  1. Resident: five capsules never unmount; widths are adaptive with only
 *     per-state min-widths (collapsed = icon floor, expanded = label floor).
 *  2. Level 1 — horizontal: exactly one capsule is inline-expanded at any
 *     time. The expanded capsule stretches to fill the row (width animated
 *     from its collapsed icon-only size, content cross-fading) and shows
 *     icon + label + rich detail + count (todo: current task + progress,
 *     plan: active path, subagent: running count, bash: latest live
 *     command from the job snapshot). The slot is public mutable state: hovering a capsule claims
 *     it (sticky — it stays after the mouse leaves), and while idle (no hover,
 *     no panel open) a data change in any capsule's domain claims the slot for
 *     that capsule (attention cue); a background terminal claims only once it
 *     outlives the short-call grace window. Plan is the one capsule that also
 *     opens its panel on a claim, and only for a plan arriving from nothing
 *     (a rewrite lands as another plan file and only claims the slot). Todo
 *     owns the slot by default.
 *  3. Level 2 — vertical: clicking a capsule expands its panel above the row,
 *     content-sized (auto height). The pane clamp alone stops it (see above),
 *     and its body scrolls — no static ceiling, no rect measurement.
 *     The pane clamp is pure flexbox: the panel is the only shrinkable item in
 *     the dock's column, so it can never grow past the agent pane — the
 *     browser hands it the free space above the capsule row inside the pane and
 *     its body scrolls (no rect measurement, no ResizeObserver). The top-right
 *     drag handle overrides that height for the current open only (same
 *     pointer-capture pattern as AgentChatInput, and never remembered: the next
 *     open is content-sized again). Only one panel
 *     open at a time; clicking the same capsule again or clicking outside
 *     closes it. While a panel is already open, hover follows onto that
 *     capsule's panel.
 */
export function SessionStatusLine({
  sessionId,
  onRevealBash,
  variant = "primary",
}: {
  sessionId: string;
  onRevealBash?: (callId: string) => void;
  /** `subagent`: the child-session variant — no Workers capsule (nor its
   *  roster panel) and no write actions a user would fire on their own
   *  session: terminal Kill and the plan's 执行计划 turn are hidden. */
  variant?: "primary" | "subagent";
}) {
  const subagentView = variant === "subagent";
  const bashJobs = useBashStore(
    (s) => s.bySession.get(sessionId)?.jobs ?? EMPTY_BASH_JOBS,
  );
  // Loaded transcript rows. They supply the full command for an old `bash`
  // card and the Reveal target. They do not decide which jobs are listed.
  const messageRows = useMessageStore(
    (s) => s.bySession.get(sessionId)?.display,
  );
  const terminalCommands = useMemo(
    () => terminalCallCommandByCallId(messageRows ?? []),
    [messageRows],
  );
  // Minimal worker summary: total children and the live running count.
  // Children are counted from the session list (durable — the roster panel
  // and the capsule share the same lifecycle: children appear there exactly
  // as their parent does, surviving a reload), with bindings/jobs covering
  // the transient window right after `agent/subagent_bound`.
  const subagentBindings = useMessageStore(
    (s) => s.bySession.get(sessionId)?.subagentBindings,
  );
  const sessions = useSessionStore((s) => getSessionBucket(s).sessions);
  const deletedChildIds = useDeletedChildIds(sessionId);
  const childSessions = useMemo(
    () =>
      sessions.filter(
        (sess) =>
          sess.parent_session_id === sessionId && !deletedChildIds.has(sess.id),
      ),
    [sessions, sessionId, deletedChildIds],
  );
  const subagentTotal = Math.max(
    childSessions.length,
    subagentBindings
      ? new Set(
          Object.values(subagentBindings).filter(
            (id) => id && !deletedChildIds.has(id),
          ),
        ).size
      : 0,
  );
  const subagentRunning = Math.max(
    childSessions.filter(
      (s) =>
        s.running === true || s.status === "running" || s.status === "stopping",
    ).length,
  );
  const todoItems = useTurnStore(
    (s) => s.byId.get(sessionId)?.todoItems ?? EMPTY_TODO_ITEMS,
  );
  const memoryEntries = useTurnStore(
    (s) => s.byId.get(sessionId)?.memoryEntries ?? EMPTY_MEMORY_ENTRIES,
  );
  const todoPending = useTurnStore(
    (s) => s.byId.get(sessionId)?.todoPending ?? 0,
  );
  const todoInProgress = useTurnStore(
    (s) => s.byId.get(sessionId)?.todoInProgress ?? 0,
  );
  const todoCompleted = useTurnStore(
    (s) => s.byId.get(sessionId)?.todoCompleted ?? 0,
  );
  const activePlanPath = useTurnStore(
    (s) => s.byId.get(sessionId)?.activePlanPath ?? null,
  );
  // A turn is in flight for this session whenever runState left "idle".
  const running = useTurnStore(
    (s) => (s.byId.get(sessionId)?.runState ?? "idle") !== "idle",
  );
  const dockWsId = useDockWorkspaceId();
  const projectRoot = useSessionStore((s) => s.project);
  const planChangeTick = useWorkspaceChangeStore(
    (s) => getWorkspaceChangeBucket(s, dockWsId || undefined).last,
  );
  const openFile = useEditorStore((s) => s.openFile);

  const [openId, setOpenId] = useState<CapsuleId | null>(null);
  // Level-1 horizontal expansion: exactly one capsule owns the slot at any
  // time. Public mutable — claimed by hover (sticky) or, while idle, by a data
  // change in that capsule's domain. Todo owns the slot by default.
  const [expandedId, setExpandedId] = useState<CapsuleId>(
    variant === "subagent" ? "terminal" : "todo",
  );
  // Closing keeps the panel mounted so its shrink-back animation can play:
  // `openId` is nulled immediately and the mount is torn down on animationend.
  const [closingId, setClosingId] = useState<CapsuleId | null>(null);
  // Teardown safety net for the closing mount (below): onAnimationEnd is the
  // primary path, but if the browser suppresses the animation (reduced-motion,
  // backgrounded tab) the timer guarantees the mount never lingers.
  const closeTimerRef = useRef<number | null>(null);
  const closeTimerViewRef = useRef<Window | null>(null);
  const finishClose = () => {
    if (closeTimerRef.current !== null) {
      (closeTimerViewRef.current ?? window).clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
      closeTimerViewRef.current = null;
    }
    setClosingId(null);
  };
  // Which capsule the pointer currently rests on (ref: the data-change watcher
  // reads it without needing hover to be render state).
  const hoverRef = useRef<CapsuleId | null>(null);
  // Same for the open panel: the delayed terminal claim re-checks it when its
  // grace timer fires, without re-running the watcher (hover/open are not deps).
  const openRef = useRef<CapsuleId | null>(null);
  openRef.current = openId;
  const rootRef = useRef<HTMLDivElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const panelAnimationCleanupRef = useRef<(() => void) | null>(null);
  /** Dragged height in px; null → the panel is content-sized. A drag overrides
   *  the current open only — the next open starts content-sized again. */
  const heightRef = useRef<number | null>(null);
  const draggingRef = useRef(false);
  const dragStartRef = useRef({ y: 0, h: PANEL_MIN_H });

  // Flexbox owns width calculation: every capsule has the same icon-only
  // basis, while the expanded one receives all remaining row space. Animating
  // flex-grow preserves the focus hand-off without measuring the row in JS.
  const rowRef = useRef<HTMLDivElement>(null);

  // The cleanup doubles as the drag-lock release (F3): any close path that
  // unmounts the handle mid-drag — Esc, outside click, re-click, capsule switch,
  // or whole-component unmount — tears this effect down, so `document.body`
  // never stays stuck at ns-resize / user-select:none. (The dragged height is
  // dropped by the opening handlers below, right before the new panel mounts.)
  useEffect(() => {
    const root = rootRef.current;
    return () => {
      draggingRef.current = false;
      paintDragCursor(root, false);
    };
  }, [openId]);

  // Close on outside mousedown / Escape while a panel is open.
  useEffect(() => {
    if (!openId) return;
    const onDown = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) requestClose();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") requestClose();
    };
    const root = rootRef.current;
    const view = viewOf(root);
    const doc = root?.ownerDocument ?? document;
    doc.addEventListener("mousedown", onDown);
    view.addEventListener("keydown", onKey);
    return () => {
      doc.removeEventListener("mousedown", onDown);
      view.removeEventListener("keydown", onKey);
    };
  }, [openId]);

  // The enter animation scales the whole panel, and Chromium can keep the
  // text's scaled raster after it settles. Tie the repaint to the expansion
  // animation itself: grow by 1px as it starts, then drop back to the content
  // height when it ends. That final size change is the same paint nudge as
  // dragging the handle, but it happens after the scale is gone. Native
  // listeners also survive a close→reopen where the panel element is reused.
  const attachPanel = useCallback((el: HTMLDivElement | null) => {
    panelAnimationCleanupRef.current?.();
    panelAnimationCleanupRef.current = null;
    panelRef.current = el;
    if (!el) return;

    const onStart = (event: AnimationEvent) => {
      if (event.target !== el) return;
      if (!event.animationName.includes("status-panel-enter")) return;
      el.style.height = `${el.offsetHeight + 1}px`;
    };
    const onEnd = (event: AnimationEvent) => {
      if (event.target !== el) return;
      if (!event.animationName.includes("status-panel-enter")) return;
      if (draggingRef.current) return;
      el.style.height = heightRef.current != null ? `${heightRef.current}px` : "";
    };
    el.addEventListener("animationstart", onStart);
    el.addEventListener("animationend", onEnd);
    panelAnimationCleanupRef.current = () => {
      el.removeEventListener("animationstart", onStart);
      el.removeEventListener("animationend", onEnd);
    };
  }, []);

  // A close keeps the panel mounted for its exit animation. `openId` drops to
  // null immediately (outside/Escape handlers are keyed on it), while the
  // mount lives on as `closingId` until `animationend`/timer tears it down.
  const requestClose = () => {
    if (openId && !closingId) {
      setClosingId(openId);
      const view = viewOf(rootRef.current);
      closeTimerViewRef.current = view;
      closeTimerRef.current = view.setTimeout(finishClose, PANEL_EXIT_MS);
    }
    setOpenId(null);
  };

  const toggle = (id: CapsuleId) => {
    // Clicking also claims the horizontal slot so the labelled capsule stays
    // attached to the panel it owns.
    setExpandedId(id);
    if (openId === id) {
      requestClose();
    } else {
      // A switch tears down any closing mount and mounts the new panel
      // directly (no exit/enter overlap — the subagent panel must not double-
      // mount its subscription + virtualized list). Opening also drops any
      // dragged height: the new panel is content-sized.
      heightRef.current = null;
      finishClose();
      setOpenId(id);
    }
  };

  const onHoverStart = (id: CapsuleId) => {
    hoverRef.current = id;
    setExpandedId(id);
    // While a panel is already open, hover follows: the panel tracks the
    // hovered capsule (content-sized again). A closed panel still waits for a
    // click (level-1 vs level-2 remain distinct gestures).
    if (openId && openId !== id) heightRef.current = null;
    setOpenId((cur) => (cur ? id : cur));
  };
  const onHoverEnd = (id: CapsuleId) => {
    if (hoverRef.current === id) hoverRef.current = null;
  };

  // Level-1 attention trigger: while idle (no hover, no panel open), a value
  // change in any capsule's domain claims the horizontal slot for that
  // capsule. Signatures are compared by value, not array identity — snapshot
  // replays must not fire the trigger. Changes observed while busy are
  // consumed, not queued. Plan claims the slot on path change; auto-open waits
  // for a real body (see isPlanBodyReady) so Approve's `# Plan` stub only
  // bounces the icon. A rewrite under a fresh slug is a revision — slot only.
  //
  // Live jobs are the one delayed case: a new job claims only after
  // it survives BASH_CLAIM_GRACE_MS, and a job leaving never claims at all —
  // short calls must not flash the capsule. The pending claim is dropped by the
  // effect's own cleanup (any later domain change, panel open, or unmount).
  // Armed when activePlanPath arrives from nothing; cleared after open or clear.
  const planOpenArmedRef = useRef(false);
  const planOpenSeqRef = useRef(0);
  const sigRef = useRef<{
    bash: string;
    sub: string;
    plan: string;
    todo: string;
  } | null>(null);
  useEffect(() => {
    const cur = {
      bash: bashJobs.map((j) => j.id).join(","),
      sub: `${childSessions.map((session) => `${session.id}:${session.status}:${session.running}`).join(",")}|${subagentTotal}`,
      plan: activePlanPath ?? "",
      todo: todoItems.map((i) => `${i.id}:${i.status}:${i.content}`).join("|"),
    };
    const prev = sigRef.current;
    sigRef.current = cur;
    if (!prev || hoverRef.current !== null || openId !== null) return;
    if (prev.todo !== cur.todo) {
      setExpandedId("todo");
      return;
    }
    if (prev.plan !== cur.plan) {
      setExpandedId("plan");
      // First path: arm auto-open once body is ready (stub is "# Plan").
      // Revision / clear: bounce only — never pop the panel over a reader.
      if (cur.plan && !prev.plan) {
        planOpenArmedRef.current = true;
        planOpenSeqRef.current += 1;
      } else {
        planOpenArmedRef.current = false;
      }
      return;
    }
    if (prev.sub !== cur.sub) {
      setExpandedId("subagent");
      return;
    }
    if (prev.bash === cur.bash) return;
    const before = new Set(prev.bash.split(",").filter(Boolean));
    const added = cur.bash.split(",").filter((id) => id && !before.has(id));
    if (added.length === 0) return; // removals never claim the slot
    const timer = window.setTimeout(() => {
      if (hoverRef.current === null && openRef.current === null) {
        setExpandedId("terminal");
      }
    }, BASH_CLAIM_GRACE_MS);
    return () => window.clearTimeout(timer);
  }, [
    bashJobs,
    childSessions,
    subagentTotal,
    activePlanPath,
    todoItems,
    openId,
  ]);

  // Open the plan panel only once the file has a real body (not a blank file
  // or the `# Plan` stub). Stub create → capsule bounce; first real write → panel.
  useEffect(() => {
    if (!activePlanPath || !planOpenArmedRef.current) return;
    if (hoverRef.current !== null || openRef.current !== null) return;
    const resolved = normalizeToolFilePath(activePlanPath, projectRoot);
    if (!resolved) return;
    const seq = planOpenSeqRef.current;
    let cancelled = false;
    void readFile(resolved)
      .then((md) => {
        if (cancelled || seq !== planOpenSeqRef.current) return;
        if (!planOpenArmedRef.current) return;
        if (!isPlanBodyReady(md)) return;
        if (hoverRef.current !== null || openRef.current !== null) return;
        planOpenArmedRef.current = false;
        heightRef.current = null;
        setOpenId("plan");
      })
      .catch(() => {
        /* missing stub still planning */
      });
    return () => {
      cancelled = true;
    };
  }, [activePlanPath, projectRoot, planChangeTick, openId]);

  // Drag handle: dragging up grows the panel (delta = start.y - clientY), same
  // math as AgentChatInput's textarea resize. The new height is written straight
  // to the panel's style (no React state), so dragging never re-renders the
  // panel body. The drag starts from the height the content-sized panel happens
  // to have and never lifts a shorter panel to PANEL_MIN_H. No static
  // ceiling either — a shorter pane still shrinks the panel through flex.
  const applyResize = (clientY: number) => {
    const start = dragStartRef.current;
    const delta = start.y - clientY;
    const next = Math.max(Math.min(PANEL_MIN_H, start.h), start.h + delta);
    heightRef.current = next;
    if (panelRef.current) panelRef.current.style.height = `${next}px`;
  };

  const onResizeStart = (e: ReactPointerEvent) => {
    e.preventDefault();
    draggingRef.current = true;
    // offsetHeight, not a rect: the enter animation's scale would shrink a rect.
    // jsdom reports 0 → the floor keeps the math sane.
    const h = panelRef.current?.offsetHeight || PANEL_MIN_H;
    heightRef.current = h;
    dragStartRef.current = { y: e.clientY, h };
    (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
    paintDragCursor(e.currentTarget, true);
  };

  const onResizeMove = (e: ReactPointerEvent) => {
    if (!draggingRef.current) return;
    applyResize(e.clientY);
  };

  const onResizeEnd = (e: ReactPointerEvent) => {
    if (!draggingRef.current) return;
    draggingRef.current = false;
    const el = e.currentTarget as HTMLElement;
    if (el.hasPointerCapture?.(e.pointerId))
      el.releasePointerCapture?.(e.pointerId);
    paintDragCursor(el, false);
  };

  const openPlan = (path: string) => {
    const resolved = normalizeToolFilePath(path, projectRoot);
    if (resolved) void openFile(resolved);
  };

  // Fire the plan-execution turn on the human's behalf. The store sends
  // `plan_execution: true`, so the backend injects a one-shot "re-read the plan"
  // reminder when the on-disk plan changed since the agent last read it. A
  // `false` return means the turn could not start (already running / socket
  // down); the button is disabled while running, so this is the offline case.
  const executePlan = () => {
    const sess = useSessionStore.getState();
    const activePrimary =
      sess.byId.get(sessionId)?.activePrimary ?? sess.activePrimary;
    const fromPlan = activePrimary === "plan";
    if (fromPlan) {
      sess.setPrimary(sessionId, "default");
    }
    useTurnStore.getState().start(sessionId, planExecutePrompt(fromPlan), true);
  };

  const todoCurrent = todoItems.find((item) => item.status === "in_progress");
  const todoTotal = todoPending + todoInProgress + todoCompleted;

  const panelBody =
    (openId ?? closingId) === "terminal" ? (
      <TerminalPanel
        sessionId={sessionId}
        jobs={bashJobs}
        commands={terminalCommands}
        rows={messageRows ?? []}
        onRevealBash={onRevealBash}
        allowKill={!subagentView}
      />
    ) : (openId ?? closingId) === "subagent" ? (
      <SubagentRosterPanel sessionId={sessionId} />
    ) : (openId ?? closingId) === "plan" ? (
      <PlanPanel path={activePlanPath} projectRoot={projectRoot} />
    ) : (openId ?? closingId) === "todo" ? (
      <TodoPanelBody
        items={todoItems}
        pending={todoPending}
        inProgress={todoInProgress}
        completed={todoCompleted}
      />
    ) : (openId ?? closingId) === "memory" ? (
      <MemoryPanelBody entries={memoryEntries} />
    ) : null;

  // The panel morphs from the owning capsule: transform-origin x is the
  // capsule's collapsed-pill center within the row (the capsule's left edge is
  // stable whether it is expanded or not), y is the panel's bottom edge, which
  // sits right above the row — so growth reads as coming out of the button.
  // jsdom reports zero rects; the origin then collapses to the row's left.
  const panelId = openId ?? closingId;
  let originX = CAPSULE_BASE_PX / 2;
  const rowEl = rowRef.current;
  if (panelId && rowEl) {
    const capsuleEl = rowEl.querySelector<HTMLElement>(
      `[data-testid="capsule-${panelId}"]`,
    );
    if (capsuleEl) {
      const er = capsuleEl.getBoundingClientRect();
      const rr = rowEl.getBoundingClientRect();
      originX = er.left - rr.left + CAPSULE_BASE_PX / 2;
    }
  }

  return (
    <div
      ref={rootRef}
      className="flex min-h-0 min-w-0 flex-col gap-2"
      data-testid="session-status-line"
    >
      {panelId && (
        <div
          key={panelId}
          ref={attachPanel}
          data-testid="status-capsule-panel"
          data-capsule={panelId}
          style={{
            // Content-sized (no height) until the handle is dragged; the closing
            // mount keeps the dragged height it was shut at.
            ...(heightRef.current != null
              ? { height: heightRef.current }
              : null),
            // No max-height of its own — the pane clamp is flexbox's job:
            // `min-h-0` lets the dock column shrink this panel down to the
            // free space above the row, while its siblings stay `shrink-0`.
            transformOrigin: `${originX}px 100%`,
          }}
          // No `[container-type:size]` here: its size containment would make the
          // content-sized panel collapse to zero height.
          className={`${composerCardClass} relative flex min-h-0 flex-col overflow-hidden ${
            openId ? "status-panel-enter" : "status-panel-exit"
          }`}
          onAnimationEnd={!openId ? finishClose : undefined}
        >
          <button
            type="button"
            aria-label="Resize panel"
            data-testid="status-panel-resize"
            onPointerDown={onResizeStart}
            onPointerMove={onResizeMove}
            onPointerUp={onResizeEnd}
            onPointerCancel={onResizeEnd}
            className="absolute right-1.5 top-1.5 z-10 flex h-4 w-6 cursor-ns-resize items-center justify-center rounded text-(--_dk-text-muted) hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-secondary)"
          >
            <span
              aria-hidden
              className="block h-0.5 w-3 rounded-full bg-current"
            />
          </button>
          {/* Plan header, its own container above the body (see PlanHeader):
              fixed chrome, so the document scrolls under it instead of carrying
              it away. */}
          {panelId === "plan" && activePlanPath && (
            <PlanHeader
              path={activePlanPath}
              running={running}
              allowExecute={!subagentView}
              onOpen={openPlan}
              onExecute={executePlan}
            />
          )}
          {/* Scrolling body: content-based on its own (`flex-auto`, not a 0
              basis — the panel is content-sized until the pane or a drag gives
              it a height), and the item that absorbs every pixel the pane
              cannot give the panel. */}
          <div
            className="min-h-0 flex-auto overflow-y-auto overscroll-contain py-2"
            data-testid="status-panel-scroll"
          >
            {panelBody}
          </div>
        </div>
      )}

      <div
        ref={rowRef}
        className="flex min-w-0 shrink-0 items-center gap-2"
        data-testid="session-status-capsules"
      >
        {/* A child session never gets the plan/todo tools (registry depth gate +
            profile strip), so both capsules would be permanently empty here:
            the subagent variant renders only the terminal capsule. */}
        {!subagentView && (
          <>
            <Capsule
              id="todo"
              open={openId === "todo"}
              expanded={expandedId === "todo"}
              onToggle={toggle}
              onHoverStart={onHoverStart}
              onHoverEnd={onHoverEnd}
              icon={
                <ProgressRing
                  pct={
                    todoTotal > 0
                      ? Math.round((todoCompleted / todoTotal) * 100)
                      : 0
                  }
                />
              }
              label="Tasks"
              detail={
                todoCurrent ? (
                  <span>{todoCurrent.content}</span>
                ) : (
                  <span className="italic text-(--_dk-text-disabled)">
                    No active task
                  </span>
                )
              }
              count={`${todoCompleted}/${todoTotal}`}
              ariaLabel={`Task status, ${todoTotal} ${
                todoTotal === 1 ? "task" : "tasks"
              }`}
            />
            <Capsule
              id="plan"
              open={openId === "plan"}
              expanded={expandedId === "plan"}
              onToggle={toggle}
              onHoverStart={onHoverStart}
              onHoverEnd={onHoverEnd}
              icon={<StrategyIcon size={14} weight="fill" aria-hidden />}
              label="Plan"
              detail={
                activePlanPath ? (
                  <span className="truncate">{activePlanPath}</span>
                ) : (
                  <span className="italic text-(--_dk-text-disabled)">
                    No active plan
                  </span>
                )
              }
              ariaLabel="Session plan"
            />
            <Capsule
              id="memory"
              open={openId === "memory"}
              expanded={expandedId === "memory"}
              onToggle={toggle}
              onHoverStart={onHoverStart}
              onHoverEnd={onHoverEnd}
              icon={<BrainIcon size={14} weight="fill" aria-hidden />}
              label="Memory"
              detail={
                memoryEntries.length > 0 ? (
                  <span className="truncate">{memoryEntries[0]?.text}</span>
                ) : (
                  <span className="italic text-(--_dk-text-disabled)">
                    No session memory
                  </span>
                )
              }
              count={memoryEntries.length}
              ariaLabel={
                "Session memory, " +
                memoryEntries.length +
                (memoryEntries.length === 1 ? " entry" : " entries")
              }
            />
          </>
        )}
        {!subagentView && (
          <Capsule
            id="subagent"
            open={openId === "subagent"}
            expanded={expandedId === "subagent"}
            onToggle={toggle}
            onHoverStart={onHoverStart}
            onHoverEnd={onHoverEnd}
            icon={
              <UsersIcon
                size={14}
                weight="fill"
                aria-hidden
                className={subagentRunning > 0 ? "subagent-status-icon" : ""}
              />
            }
            label="Workers"
            detail={
              subagentTotal > 0 ? (
                <span>
                  {subagentRunning}/{subagentTotal} running
                </span>
              ) : (
                <span className="italic text-(--_dk-text-disabled)">
                  No subagents
                </span>
              )
            }
            ariaLabel={`Subagent status, ${subagentRunning} running`}
          />
        )}
        <Capsule
          id="terminal"
          open={openId === "terminal"}
          expanded={expandedId === "terminal"}
          onToggle={toggle}
          onHoverStart={onHoverStart}
          onHoverEnd={onHoverEnd}
          icon={
            <TerminalIcon
              size={14}
              weight="fill"
              aria-hidden
              className={
                bashJobs.length > 0 ? "terminal-status-icon" : ""
              }
            />
          }
          label="Terminals"
          detail={
            bashJobs.length > 0 ? (
              <span className="truncate">
                {bashJobs[bashJobs.length - 1]?.command_preview}
              </span>
            ) : (
              <span className="italic text-(--_dk-text-disabled)">
                No active terminals
              </span>
            )
          }
          count={`×${bashJobs.length}`}
          ariaLabel={`Terminal status, ${bashJobs.length} active`}
        />
      </div>
    </div>
  );
}

/** A single resident capsule. Collapsed it shows only its glyph; expanded —
 * the row-level public slot — it stretches to fill the row (animated width)
 * and shows glyph + label + rich detail + count. Fully controlled: hover and
 * expansion state live in the parent row. The content wrapper stays mounted
 * so collapsing is a pure width+opacity animation (flex reflow cannot
 * transition), hidden with `visibility` when collapsed. */
function Capsule({
  id,
  open,
  expanded,
  onToggle,
  onHoverStart,
  onHoverEnd,
  icon,
  label,
  detail,
  count,
  ariaLabel,
}: {
  id: CapsuleId;
  open: boolean;
  expanded: boolean;
  onToggle: (id: CapsuleId) => void;
  onHoverStart: (id: CapsuleId) => void;
  onHoverEnd: (id: CapsuleId) => void;
  icon: ReactNode;
  label: string;
  /** Rich detail shown only in the expanded (full-row) state. */
  detail: ReactNode;
  count?: ReactNode;
  ariaLabel: string;
}) {
  return (
    <button
      type="button"
      data-testid={`capsule-${id}`}
      data-open={open}
      data-expanded={expanded}
      aria-expanded={open}
      aria-label={ariaLabel}
      onClick={() => onToggle(id)}
      onMouseEnter={() => onHoverStart(id)}
      onMouseLeave={() => onHoverEnd(id)}
      style={{
        flexBasis: CAPSULE_BASE_PX,
        flexGrow: expanded ? 1 : 0,
        // Inline: composerCardClass ships its own `transition-shadow`, which
        // beats same-specificity transition-* classes in the cascade.
        transitionProperty:
          "flex-grow, color, background-color, border-color, box-shadow",
        transitionDuration: "200ms",
        transitionTimingFunction: "ease-out",
      }}
      className={`${composerCardClass} flex h-[30px] shrink-0 cursor-pointer items-center gap-1.5 overflow-hidden px-2.5 text-left text-xs text-(--_dk-text-secondary) active:brightness-90 ${
        open
          ? "border-(--_dk-line-visible) text-(--_dk-text-primary)"
          : "hover:text-(--_dk-text-primary)"
      }`}
    >
      <span className="flex shrink-0 items-center">{icon}</span>
      <span
        data-content-hidden={!expanded}
        className={`flex min-w-0 flex-1 items-center gap-1.5 ${
          // Two invariants, both from the ghost-row bug:
          // 1. The expanded state must NOT declare `visible`: a descendant that
          //    declares `visibility: visible` overrides an ancestor's `hidden`,
          //    and dockview hides the inactive panel's whole overlay that way
          //    (defaultRenderer="always") — this line painted as a ghost text
          //    row over the active session after a tab switch.
          // 2. The expanded state must NOT transition `visibility` either: a
          //    pending/running visibility transition holds the value at
          //    `visible`, so the panel-level hide only landed after
          //    delay+duration (~300ms) — the ghost's visible tail. Only the
          //    collapse direction needs it, to keep the text on screen while
          //    its opacity fades out.
          expanded
            ? "transition-opacity opacity-100 duration-150 delay-150"
            : "invisible opacity-0 transition-[opacity,visibility] duration-100"
        }`}
      >
        <span className="shrink-0 whitespace-nowrap">{label}</span>
        <span className="min-w-0 flex-1 truncate">{detail}</span>
        {count != null && (
          <span className="shrink-0 font-mono text-dk-xs tabular-nums text-(--_dk-text-muted)">
            {count}
          </span>
        )}
      </span>
    </button>
  );
}

function PanelEmpty({ children }: { children: ReactNode }) {
  return (
    <div className="px-3 py-2 text-xs italic text-(--_dk-text-disabled)">
      {children}
    </div>
  );
}

/** Live jobs from the session snapshot. Each job renders `<LiveTerminalView>`,
 *  polling `bash/tail` for the stdout tail. */
function TerminalPanel({
  sessionId,
  jobs,
  commands,
  rows,
  onRevealBash,
  allowKill,
}: {
  sessionId: string;
  jobs: BashJob[];
  commands: ReadonlyMap<string, string>;
  rows: HumanRow[];
  onRevealBash?: (callId: string) => void;
  /** `false` in the subagent variant: Kill is a write on the parent's own
   *  machine state, so a child panel only reveals. */
  allowKill: boolean;
}) {
  if (jobs.length === 0) return <PanelEmpty>No active terminals</PanelEmpty>;
  return (
    <div className="flex flex-col gap-2 px-1.5">
      {jobs.map((job) => (
        <TerminalJob
          key={job.id}
          job={job}
          sessionId={sessionId}
          fullCommand={commands.get(job.call_id)}
          revealCallId={terminalRevealCallId(job.call_id, rows)}
          onRevealBash={onRevealBash}
          allowKill={allowKill}
        />
      ))}
    </div>
  );
}

/** One live terminal: a compact command row (Kill + Reveal) over `<LiveTerminalView>`. */
function TerminalJob({
  job,
  sessionId,
  fullCommand,
  revealCallId,
  onRevealBash,
  allowKill,
}: {
  job: BashJob;
  sessionId: string;
  fullCommand?: string;
  revealCallId?: string;
  onRevealBash?: (callId: string) => void;
  allowKill: boolean;
}) {
  const command = fullCommand ?? job.command_preview;
  return (
    <div data-testid={`terminal-job-${job.id}`} className="flex flex-col gap-1">
      {/* pr-8 keeps the actions clear of the panel's absolute resize handle,
          which overlays the top-right corner of the panel body. */}
      <div className="flex items-center gap-1.5 pr-8 pl-0.5 text-xs text-(--_dk-text-muted)">
        <TerminalIcon
          size={13}
          weight="fill"
          aria-hidden
          className="terminal-status-icon shrink-0"
        />
        <span className="flex min-w-0 flex-1 flex-col">
          <span title={command} className="truncate font-mono">
            {job.command_preview}
          </span>
          {job.stderr_file ? (
            <span
              data-testid={`terminal-stderr-${job.id}`}
              title={job.stderr_file}
              className="truncate font-mono text-(--_dk-text-disabled)"
            >
              {job.stderr_file}
            </span>
          ) : null}
        </span>
        {allowKill && (
          <button
            type="button"
            onClick={() => void killBashJob(sessionId, job.id)}
            className="btn-danger btn-xs shrink-0"
          >
            Kill
          </button>
        )}
        {revealCallId && (
          <button
            type="button"
            aria-label={`Reveal terminal: ${job.command_preview}`}
            onClick={() => onRevealBash?.(revealCallId)}
            className="btn-ghost btn-icon btn-xs shrink-0"
          >
            <CrosshairIcon size={13} aria-hidden />
          </button>
        )}
      </div>
      <LiveTerminalView
        job={job}
        command={command}
        sessionId={sessionId}
      />
    </div>
  );
}

/** Plan header: the active plan's path plus its actions, then the rule that
 *  separates it from the document. This is the panel's chrome — a sibling
 *  *above* the scrolling body, not its first row — so the document scrolls
 *  under a fixed header. It carries no fill of its own: the panel's glass shows
 *  through untouched. */
function PlanHeader({
  path,
  running,
  allowExecute,
  onOpen,
  onExecute,
}: {
  path: string;
  running: boolean;
  onOpen: (path: string) => void;
  onExecute: () => void;
  /** `false` in the subagent variant: starting a plan turn is the human's
   *  action on their own session; a child panel only reads / opens the file. */
  allowExecute: boolean;
}) {
  return (
    <>
      {/* Even padding on all four sides, so the header reads as one block. */}
      <div
        data-testid="plan-file-row"
        className="flex shrink-0 items-center gap-2 p-3"
      >
        <span className="min-w-0 flex-1 truncate font-mono text-xs text-(--_dk-text-secondary)">
          {path}
        </span>
        {allowExecute && (
          <button
            type="button"
            onClick={onExecute}
            disabled={running}
            data-testid="plan-execute"
            className="flex shrink-0 items-center gap-1.5 rounded border border-(--_dk-line) px-2 py-1 text-xs text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-primary) disabled:cursor-not-allowed disabled:opacity-50 disabled:hover:bg-transparent"
          >
            <PlayIcon size={13} weight="fill" aria-hidden />
            {i18n.t("session.planExecute")}
          </button>
        )}
        <button
          type="button"
          onClick={() => onOpen(path)}
          className="flex shrink-0 items-center gap-1.5 rounded border border-(--_dk-line) px-2 py-1 text-xs text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-primary)"
        >
          <StrategyIcon size={13} weight="fill" aria-hidden />
          Open plan
        </button>
      </div>
      {/* Proportional gutters: the rule is inset by a share of the panel's
          width instead of a fixed px, so it keeps its air at any width. */}
      <div className="shrink-0 px-[8%]" data-testid="plan-header-rule">
        <div className="border-t border-(--_dk-line)" />
      </div>
    </>
  );
}

/** Plan panel body: the active plan file's markdown, read from the workspace.
 *  The row naming that file is the panel's chrome (PlanHeader); a
 *  missing/unreadable file collapses to a "lost" state instead of dead
 *  content. Rendered as a file preview so a plan's workspace Markdown links
 *  become chips, the same as the plan opened in the editor. */
type PlanDoc =
  | { status: "loading" }
  | { status: "ok"; md: string }
  | { status: "lost" };

function PlanPanel({
  path,
  projectRoot,
}: {
  path: string | null;
  projectRoot: string | null;
}) {
  const dockWsId = useDockWorkspaceId();
  const [doc, setDoc] = useState<PlanDoc>({ status: "loading" });
  const lastChange = useWorkspaceChangeStore(
    (s) => getWorkspaceChangeBucket(s, dockWsId || undefined).last,
  );
  // One loader owns the plan document. Each request gets a generation; only the
  // newest generation may write state, so a slow initial read cannot overwrite
  // a watcher-triggered re-read (or resurrect a deleted plan).
  const requestId = useRef(0);
  const load = useCallback((resolved: string) => {
    const id = ++requestId.current;
    void readFile(resolved)
      .then((md) => {
        if (id === requestId.current) setDoc({ status: "ok", md });
      })
      .catch(() => {
        if (id === requestId.current) setDoc({ status: "lost" });
      });
  }, []);

  // Mount / pointer change: load the file currently referenced by the session.
  useEffect(() => {
    if (!path) return;
    setDoc({ status: "loading" });
    const resolved = normalizeToolFilePath(path, projectRoot);
    if (!resolved) {
      setDoc({ status: "lost" });
      return;
    }
    load(resolved);
  }, [path, projectRoot, load]);

  // Workspace tick: refresh content, or mark lost on a real external delete.
  // The initial tick at mount is intentionally consumed: the effect above has
  // already read the current disk state, so re-reading here would be duplicate.
  const seenSeq = useRef(lastChange?.seq ?? 0);
  useEffect(() => {
    if (!path || !lastChange) return;
    if (lastChange.seq === seenSeq.current) return;
    seenSeq.current = lastChange.seq;
    const resolved = normalizeToolFilePath(path, projectRoot);
    if (!resolved || !lastChange.paths.includes(resolved)) return;
    if (lastChange.kind === "deleted") {
      requestId.current += 1;
      setDoc({ status: "lost" });
      return;
    }
    load(resolved);
  }, [path, projectRoot, lastChange, load]);

  if (!path) return <PanelEmpty>No active plan</PanelEmpty>;
  return (
    <div className="px-3">
      {doc.status === "loading" && (
        <div className="text-xs text-(--_dk-text-disabled)">Loading…</div>
      )}
      {doc.status === "lost" && (
        <div className="text-xs italic text-(--_dk-text-disabled)">lost</div>
      )}
      {doc.status === "ok" && (
        <div className="text-dk-base">
          <AgentMarkdown text={doc.md} preview={{ basePath: path }} />
        </div>
      )}
    </div>
  );
}

/** Migrated TodoPanel content (ring + current task + full list). */
function TodoPanelBody({
  items,
  pending,
  inProgress,
  completed,
}: {
  items: TodoItem[];
  pending: number;
  inProgress: number;
  completed: number;
}) {
  const total = pending + inProgress + completed;
  const pct = total > 0 ? Math.round((completed / total) * 100) : 0;
  const current = items.find((item) => item.status === "in_progress");
  return (
    <div className="px-3 py-1 text-xs">
      <div className="flex items-center gap-2 py-1 text-(--_dk-text-muted)">
        <ProgressRing pct={pct} />
        <span className="min-w-0 flex-1 truncate">
          {current ? (
            <span className="text-(--_dk-text-secondary)">
              {current.content}
            </span>
          ) : (
            <span className="italic text-(--_dk-text-disabled)">
              No active task
            </span>
          )}
        </span>
        <span className="shrink-0 font-mono text-dk-xs tabular-nums">
          {completed}/{total}
        </span>
      </div>
      {items.length === 0 ? (
        <div className="py-1 italic text-(--_dk-text-disabled)">
          No tasks yet
        </div>
      ) : (
        <div className="space-y-1 py-1">
          {items
            // The header above already shows the current in_progress task, so
            // the list skips it — no duplicated first row.
            .filter((item) => item.status !== "in_progress")
            .map((item) => (
              <div key={item.id} className="flex items-start gap-2">
                <TodoStatusIcon status={item.status} />
                <span
                  className={
                    item.status === "completed"
                      ? "text-(--_dk-text-disabled) line-through"
                      : "text-(--_dk-text-secondary)"
                  }
                >
                  {item.content}
                </span>
              </div>
            ))}
        </div>
      )}
    </div>
  );
}

/** Read-only session memory. Entries are agent-written; the panel only looks. */
function MemoryPanelBody({ entries }: { entries: MemoryEntry[] }) {
  if (entries.length === 0) {
    return <PanelEmpty>No session memory yet</PanelEmpty>;
  }
  return (
    <div className="px-3 py-1 text-xs">
      <div className="flex items-center justify-between py-1 text-(--_dk-text-muted)">
        <span>Session memory</span>
        <span className="shrink-0 font-mono text-dk-xs tabular-nums">
          {entries.length}
        </span>
      </div>
      <div className="space-y-1 py-1">
        {entries.map((entry) => (
          <div key={entry.id} className="flex items-start gap-2">
            <span className="shrink-0 font-mono text-dk-xs text-(--_dk-text-muted)">
              {entry.id}
            </span>
            <span className="min-w-0 flex-1 whitespace-pre-wrap break-words text-(--_dk-text-secondary)">
              {entry.text}
            </span>
          </div>
        ))}
      </div>
    </div>
  );
}

function ProgressRing({ pct }: { pct: number }) {
  const size = 14;
  const stroke = 2;
  const r = (size - stroke) / 2;
  const c = 2 * Math.PI * r;
  const arc = (pct / 100) * c;
  const offset = c - arc;
  const head = Math.min(c * 0.18, arc);
  const cx = size / 2;
  return (
    <svg
      width={size}
      height={size}
      viewBox={`0 0 ${size} ${size}`}
      className="shrink-0 overflow-visible"
      aria-hidden
    >
      <circle
        cx={cx}
        cy={cx}
        r={r}
        stroke="var(--_dk-line)"
        strokeWidth={stroke}
        fill="none"
      />
      <circle
        cx={cx}
        cy={cx}
        r={r}
        stroke="var(--_dk-emerald-500)"
        strokeWidth={stroke}
        fill="none"
        strokeLinecap="round"
        strokeDasharray={c}
        strokeDashoffset={offset}
        transform={`rotate(-90 ${cx} ${cx})`}
        style={{ transition: "stroke-dashoffset 300ms" }}
      />
      {head > 0 ? (
        <circle
          className="todo-pulse"
          cx={cx}
          cy={cx}
          r={r}
          strokeWidth={stroke}
          fill="none"
          strokeLinecap="round"
          strokeDasharray={`${head} ${c}`}
          transform={`rotate(-90 ${cx} ${cx})`}
          style={{ "--todo-pulse-travel": `${arc - head}px` } as CSSProperties}
        />
      ) : null}
    </svg>
  );
}

function TodoStatusIcon({ status }: { status: TodoItemStatus }) {
  if (status === "completed") {
    return (
      <span className="mt-0.5 h-3 w-3 shrink-0 rounded-full bg-(--_dk-emerald-500)" />
    );
  }
  if (status === "in_progress") {
    return (
      <span className="mt-0.5 h-3 w-3 shrink-0 rounded-full border-2 border-(--_dk-emerald-500) bg-(--_dk-emerald-500)/30" />
    );
  }
  return (
    <span className="mt-0.5 h-3 w-3 shrink-0 rounded-full border border-(--_dk-line-visible)" />
  );
}
