import type { AvailableKind, AvailableTool } from "../../api/settings";

/**
 * One section of Agents → Tool bindings.
 *
 * `core` and `engine` are install-wide, so they stay one group each. `mcp` can
 * come from built-in servers, the global layer, or any mounted workspace, so it
 * splits into one group per origin.
 */
export interface ToolGroup {
  kind: AvailableKind;
  /** Stable React key: `core`, `engine`, `mcp:core`, `mcp:global`, `mcp:workspace:<id>`… */
  key: string;
  /** Origin label (`global` or the workspace folder name); null for core/engine/builtin MCP. */
  originLabel: string | null;
  tools: AvailableTool[];
}

/** Section order: kernel/core primitives, engine capabilities, then MCP servers. */
export const GROUP_ORDER: readonly AvailableKind[] = ["core", "engine", "mcp"];

/** Curated reading order for core primitives and built-in MCP bindings. */
const CORE_ORDER: readonly string[] = [
  "coding",
  "mind",
  "subagent",
  "subagent_tools",
  "bot",
  "bot_tools",
  "read",
  "glob",
  "grep",
  "edit",
  "write",
  "session_search",
  "knowledge",
  "plan",
  "todo",
  "ask_user",
];

function coreRank(id: string): number {
  const normalized = id.replace(/^mcp_/, "");
  const at = CORE_ORDER.indexOf(normalized);
  return at === -1 ? CORE_ORDER.length : at;
}

/** Cards with a human label display it; others fall back to their id. */
function cardLabel(tool: AvailableTool): string {
  return tool.label?.trim() || tool.id;
}

function compareCards(left: AvailableTool, right: AvailableTool): number {
  if (
    left.kind === "core" ||
    (left.kind === "mcp" && originKey(left) === "core")
  ) {
    const byRank = coreRank(left.id) - coreRank(right.id);
    if (byRank !== 0) return byRank;
  } else {
    const byLabel = cardLabel(left).localeCompare(cardLabel(right));
    if (byLabel !== 0) return byLabel;
  }
  return left.id.localeCompare(right.id);
}

/** Card identity: layer-qualified, so two workspaces never collide in a grid. */
export function cardKey(tool: AvailableTool): string {
  return `${tool.kind}:${originKey(tool)}:${tool.id}`;
}

/**
 * Origin bucket of one card. `origin_scope` is the authoritative field; the
 * older `origin` enum is the fallback for payloads without it.
 */
function originKey(tool: AvailableTool): string {
  const scope = tool.origin_scope ?? tool.origin;
  if (scope === "workspace") {
    return `workspace:${tool.workspace_id ?? tool.workspace_name ?? ""}`;
  }
  if (scope === "global") return "global";
  return "core";
}

/** Origin label rendered after `--`; core/engine/builtin cards have none. */
export function originSuffix(tool: AvailableTool): string | null {
  if (tool.kind !== "mcp") return null;
  switch (originKey(tool)) {
    case "global":
      return "global";
    case "core":
      return null;
    default:
      return (
        tool.workspace_name?.trim() ||
        tool.workspace_id?.trim() ||
        "workspace"
      );
  }
}

interface OriginBucket {
  key: string;
  label: string | null;
  tools: AvailableTool[];
}

function bucketRank(key: string): number {
  if (key === "core") return 0;
  if (key === "global") return 1;
  return 2;
}

/** Built-in (`core`) first, then `global`, then workspaces by folder name. */
function compareBuckets(left: OriginBucket, right: OriginBucket): number {
  if (left.key === right.key) return 0;
  const rankDiff = bucketRank(left.key) - bucketRank(right.key);
  if (rankDiff !== 0) return rankDiff;
  const byLabel = (left.label ?? left.key).localeCompare(
    right.label ?? right.key,
  );
  return byLabel !== 0 ? byLabel : left.key.localeCompare(right.key);
}

/** Split bindable cards into sections: core → engine → mcp (per origin). */
export function groupToolCards(tools: readonly AvailableTool[]): ToolGroup[] {
  const groups: ToolGroup[] = [];
  for (const kind of GROUP_ORDER) {
    const ofKind = tools.filter((tool) => tool.kind === kind);
    if (ofKind.length === 0) continue;

    if (kind === "core" || kind === "engine") {
      groups.push({
        kind,
        key: kind,
        originLabel: null,
        tools: [...ofKind].sort(compareCards),
      });
      continue;
    }

    const buckets = new Map<string, OriginBucket>();
    for (const tool of ofKind) {
      const key = originKey(tool);
      const bucket = buckets.get(key);
      if (bucket) bucket.tools.push(tool);
      else
        buckets.set(key, {
          key,
          label: originSuffix(tool),
          tools: [tool],
        });
    }
    for (const bucket of [...buckets.values()].sort(compareBuckets)) {
      groups.push({
        kind,
        key: `${kind}:${bucket.key}`,
        originLabel: bucket.label,
        tools: [...bucket.tools].sort(compareCards),
      });
    }
  }
  return groups;
}

/** i18n key of a section title (`settings.agents.toolGroup.<kind>`). */
export function groupTitleKey(kind: AvailableKind): string {
  return `settings.agents.toolGroup.${kind}`;
}

/**
 * Group header text. With origin suffixes on, a `custom`/`mcp` header reads
 * `Custom tools -- global` or `Custom tools -- <workspace folder>`.
 */
export function groupHeading(
  title: string,
  group: ToolGroup,
  showOriginSuffix: boolean,
): string {
  if (!showOriginSuffix || !group.originLabel) return title;
  return `${title} -- ${group.originLabel}`;
}

/** Card subtitle with the same `-- origin` suffix. */
export function cardHeading(
  detail: string,
  tool: AvailableTool,
  showOriginSuffix: boolean,
): string {
  const suffix = showOriginSuffix ? originSuffix(tool) : null;
  return suffix ? `${detail} -- ${suffix}` : detail;
}
