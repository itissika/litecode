import {
  BookOpenIcon,
  BracketsCurlyIcon,
  BrainIcon,
  CodeIcon,
  FilePlusIcon,
  FileTextIcon,
  FilesIcon,
  HourglassIcon,
  ListChecksIcon,
  MagnifyingGlassIcon,
  PaperPlaneTiltIcon,
  PencilIcon,
  PlugsConnectedIcon,
  QuestionMarkIcon,
  RobotIcon,
  StopIcon,
  StrategyIcon,
  TerminalIcon,
  UsersIcon,
  WrenchIcon,
} from "@phosphor-icons/react";
import { useEffect, useRef, useState, type ComponentType } from "react";

export type ToolStatus = "running" | "ok" | "warning" | "failed" | "unknown";

/** Props the tool row hands a glyph; Phosphor icons and the brand mark share them. */
type GlyphProps = {
  size?: number;
  weight?: "fill";
  className?: string;
};

export type Glyph = ComponentType<GlyphProps>;

// Glyph per tool name (bare or `<server>.<tool>`). Third-party MCP tools use PlugsConnected.
const NAME_GLYPH: Record<string, Glyph> = {
  exec: TerminalIcon,
  exec_command: TerminalIcon,
  wait: HourglassIcon,
  stop: StopIcon,
  read: FileTextIcon,
  write: FilePlusIcon,
  edit: PencilIcon,
  apply_edits: PencilIcon,
  grep: MagnifyingGlassIcon,
  glob: FilesIcon,
  code_search: CodeIcon,
  lsp: BracketsCurlyIcon,
  go_to_definition: BracketsCurlyIcon,
  find_references: BracketsCurlyIcon,
  hover: BracketsCurlyIcon,
  diagnostics: BracketsCurlyIcon,
  document_symbol: BracketsCurlyIcon,
  workspace_symbol: BracketsCurlyIcon,
  go_to_implementation: BracketsCurlyIcon,
  knowledge: BookOpenIcon,
  knowledge_create: BookOpenIcon,
  knowledge_list: BookOpenIcon,
  knowledge_refs: BookOpenIcon,
  knowledge_check: BookOpenIcon,
  memory: BrainIcon,
  memory_upsert: BrainIcon,
  memory_list: BrainIcon,
  memory_delete: BrainIcon,
  session_search: MagnifyingGlassIcon,
  todo: ListChecksIcon,
  todo_write: ListChecksIcon,
  plan: StrategyIcon,
  plan_create: StrategyIcon,
  plan_finish: StrategyIcon,
  ask_user: QuestionMarkIcon,
  subagent: UsersIcon,
  subagent_launch: UsersIcon,
  subagent_list: UsersIcon,
  subagent_wait: HourglassIcon,
  subagent_stop: StopIcon,
  subagent_send: PaperPlaneTiltIcon,
  "subagent.launch": UsersIcon,
  "subagent.list": UsersIcon,
  "subagent.wait": HourglassIcon,
  "subagent.stop": StopIcon,
  "subagent.send": PaperPlaneTiltIcon,
  bot: RobotIcon,
  "bot.create": RobotIcon,
  "bot.list": RobotIcon,
  "bot.send": PaperPlaneTiltIcon,
};

export function glyphFor(name: string): Glyph {
  if (name in NAME_GLYPH) return NAME_GLYPH[name];
  const dot = name.indexOf(".");
  if (dot > 0 && dot < name.length - 1) {
    const bare = name.slice(dot + 1);
    if (bare in NAME_GLYPH) return NAME_GLYPH[bare];
    return PlugsConnectedIcon;
  }
  if (name.startsWith("mcp_")) return PlugsConnectedIcon;
  return WrenchIcon;
}

/**
 * Debug toggle: when true, the icon randomly replays the transition animations
 * on a timer so the effect can be tuned without waiting for a real
 * running→ok / running→fail change. Set back to `false` for production.
 */
const DEBUG_RANDOM_ANIM = false;

type ToolAnim = "pop" | "fail" | null;

/**
 * Tool glyph with two static states and one-shot feedback:
 *   - ok / unknown / running → static theme-foreground colour (no animation)
 *   - warning               → static amber
 *   - failed                → static failure red
 *   - settling to ok/warn   → bounce + colour flash once, then settle to static
 *   - settling to failed    → shrink + red flash + shockwave once, then red
 *
 * The animation fires exactly once: when `streaming` (tool-level work-live)
 * transitions from true → false, meaning the tool item has sealed. The
 * animation class is derived from `status` at that moment. After the
 * transition, any remount (FoldCard expand / virtualizer recycle) stays
 * static because `streaming` is already false and no transition occurs.
 */
export function ToolIcon({
  name,
  status,
  streaming = false,
  settleDelayMs = 0,
}: {
  name: string;
  status: ToolStatus;
  streaming?: boolean;
  /** Delay the one-shot settle animation after the seal transition. */
  settleDelayMs?: number;
}) {
  const Glyph = glyphFor(name);
  const [anim, setAnim] = useState<ToolAnim>(null);
  const clearTimer = useRef<number | null>(null);
  const prevStreaming = useRef(streaming);

  useEffect(() => {
    if (clearTimer.current !== null) {
      window.clearTimeout(clearTimer.current);
      clearTimer.current = null;
    }

    if (DEBUG_RANDOM_ANIM) {
      const tick = () => setAnim(Math.random() < 0.5 ? "pop" : "fail");
      tick();
      const id = window.setInterval(tick, 1800);
      return () => window.clearInterval(id);
    }

    const wasStreaming = prevStreaming.current;
    prevStreaming.current = streaming;

    // Only fire on the true→false transition (item sealed).
    if (!wasStreaming || streaming) {
      return;
    }

    const play = () => {
      if (status === "ok" || status === "warning") {
        setAnim("pop");
        clearTimer.current = window.setTimeout(() => setAnim(null), 700);
      } else if (status === "failed") {
        setAnim("fail");
        clearTimer.current = window.setTimeout(() => setAnim(null), 900);
      } else {
        setAnim(null);
      }
    };

    // A caller may own a result intro (e.g. run_code chips) and want the
    // glyph settle after it, not on the same frame as the item sealing.
    if (settleDelayMs > 0) {
      clearTimer.current = window.setTimeout(play, settleDelayMs);
    } else {
      play();
    }

    return () => {
      if (clearTimer.current !== null) {
        window.clearTimeout(clearTimer.current);
        clearTimer.current = null;
      }
    };
  }, [streaming, status, settleDelayMs]);

  const colorClass =
    status === "failed"
      ? "tool-icon--fail"
      : status === "warning"
        ? "tool-icon--warn"
        : "tool-icon--ok";
  const animClass =
    anim === "pop"
      ? "tool-icon--pop"
      : anim === "fail"
        ? "tool-icon--fail-anim"
        : "";

  return (
    <span className={`tool-icon ${colorClass} ${animClass}`} aria-hidden>
      <Glyph size={12} weight="fill" className="tool-icon-glyph" />
      {anim === "pop" && <span className="tool-icon-glow" />}
      {anim === "fail" && <span className="tool-icon-shockwave" />}
    </span>
  );
}
