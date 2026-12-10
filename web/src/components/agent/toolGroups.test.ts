import { describe, expect, it } from "vitest";

import type { AvailableKind, AvailableTool } from "../../api/settings";
import {
  cardHeading,
  cardKey,
  groupHeading,
  groupToolCards,
  originSuffix,
} from "./toolGroups";

function card(
  id: string,
  kind: AvailableKind,
  patch: Partial<AvailableTool> = {},
): AvailableTool {
  return { id, kind, origin: "builtin", permission_surface: "fixed", ...patch };
}

describe("groupToolCards", () => {
  it("keeps a fixed section order and drops empty sections", () => {
    const groups = groupToolCards([
      card("mcp_demo", "mcp"),
      card("subagent_tools", "core"),
      card("lsp", "engine"),
    ]);
    expect(groups.map((group) => group.kind)).toEqual(["core", "engine", "mcp"]);
    expect(groups.map((group) => group.tools.map((tool) => tool.id))).toEqual([
      ["subagent_tools"],
      ["lsp"],
      ["mcp_demo"],
    ]);
  });

  it("orders core cards by reading order and puts unknown ids last", () => {
    const [core] = groupToolCards([
      card("bot_tools", "core"),
      card("zeta", "core"),
      card("run", "core"),
      card("coding", "core"),
      card("alpha", "core"),
      card("subagent_tools", "core"),
      card("mind", "core"),
    ]);
    expect(core.tools.map((tool) => tool.id)).toEqual([
      "coding",
      "mind",
      "subagent_tools",
      "bot_tools",
      "alpha",
      "run",
      "zeta",
    ]);
  });

  it("keeps engine tools sorted alphabetically in the engine section", () => {
    const groups = groupToolCards([
      card("lsp", "engine"),
      card("code_search", "engine"),
      card("subagent_tools", "core"),
    ]);
    expect(groups.map((group) => group.kind)).toEqual(["core", "engine"]);
    expect(groups[1].tools.map((tool) => tool.id)).toEqual([
      "code_search",
      "lsp",
    ]);
  });

  it("orders global MCP sections by label, then id", () => {
    const groups = groupToolCards([
      card("mcp_zzz", "mcp", { origin: "global", origin_scope: "global", label: "alpha" }),
      card("mcp_aaa", "mcp", { origin: "global", origin_scope: "global", label: "beta" }),
      card("mcp_mm", "mcp", { origin: "global", origin_scope: "global", label: "  " }),
    ]);
    expect(groups[0].tools.map((tool) => tool.id)).toEqual([
      "mcp_zzz",
      "mcp_aaa",
      "mcp_mm",
    ]);
  });

  it("leaves the caller's array untouched", () => {
    const tools = [card("bot_tools", "core"), card("subagent_tools", "core")];
    groupToolCards(tools);
    expect(tools.map((tool) => tool.id)).toEqual(["bot_tools", "subagent_tools"]);
  });
});

describe("origin projection", () => {
  it("splits mcp into built-in core, global, then workspace groups", () => {
    const groups = groupToolCards([
      card("mcp_fs", "mcp", {
        origin: "workspace",
        origin_scope: "workspace",
        workspace_id: "ws-a",
        workspace_name: "alpha",
      }),
      card("mcp_web", "mcp", { origin: "global", origin_scope: "global" }),
      card("mind", "mcp", { origin: "builtin", origin_scope: "core" }),
      card("coding", "mcp", { origin: "builtin", origin_scope: "core" }),
    ]);

    expect(groups.map((group) => group.key)).toEqual([
      "mcp:core",
      "mcp:global",
      "mcp:workspace:ws-a",
    ]);
    expect(groups.map((group) => group.originLabel)).toEqual([
      null,
      "global",
      "alpha",
    ]);
    expect(groups[0].tools.map((tool) => tool.id)).toEqual(["coding", "mind"]);
  });

  it("keeps same-id rows of two workspaces in separate groups", () => {
    const groups = groupToolCards([
      card("mcp_fs", "mcp", {
        origin: "workspace",
        origin_scope: "workspace",
        workspace_id: "ws-a",
        workspace_name: "alpha",
      }),
      card("mcp_fs", "mcp", {
        origin: "workspace",
        origin_scope: "workspace",
        workspace_id: "ws-b",
        workspace_name: "beta",
      }),
    ]);
    expect(groups).toHaveLength(2);
    expect(groups.map((group) => group.tools[0].workspace_id)).toEqual([
      "ws-a",
      "ws-b",
    ]);
  });

  it("reads `-- global` / `-- <workspace>` suffixes for scoped mcp only", () => {
    const global = card("mcp_a", "mcp", { origin: "global", origin_scope: "global" });
    const scoped = card("mcp_b", "mcp", {
      origin: "workspace",
      origin_scope: "workspace",
      workspace_id: "ws-a",
      workspace_name: "alpha",
    });
    const builtinMcp = card("coding", "mcp", { origin: "builtin", origin_scope: "core" });
    const core = card("subagent_tools", "core");
    expect(originSuffix(global)).toBe("global");
    expect(originSuffix(scoped)).toBe("alpha");
    expect(originSuffix(builtinMcp)).toBeNull();
    expect(originSuffix(core)).toBeNull();
    expect(cardHeading("mcp", global, true)).toBe("mcp -- global");
    expect(cardHeading("mcp", scoped, true)).toBe("mcp -- alpha");
    // The bot editor turns the suffix off.
    expect(cardHeading("mcp", scoped, false)).toBe("mcp");
  });

  it("falls back to the workspace id when the payload has no folder name", () => {
    const scoped = card("mcp_fs", "mcp", {
      origin: "workspace",
      origin_scope: "workspace",
      workspace_id: "ws-9",
    });
    expect(originSuffix(scoped)).toBe("ws-9");
  });

  it("headings carry the origin suffix only when asked", () => {
    const [group] = groupToolCards([
      card("mcp_web", "mcp", { origin: "global", origin_scope: "global" }),
    ]);
    expect(groupHeading("MCP servers", group, true)).toBe(
      "MCP servers -- global",
    );
    expect(groupHeading("MCP servers", group, false)).toBe("MCP servers");
  });

  it("keys cards by layer so two workspaces never collide", () => {
    const a = card("mcp_fs", "mcp", {
      origin: "workspace",
      origin_scope: "workspace",
      workspace_id: "ws-a",
    });
    const b = card("mcp_fs", "mcp", {
      origin: "workspace",
      origin_scope: "workspace",
      workspace_id: "ws-b",
    });
    expect(cardKey(a)).not.toBe(cardKey(b));
  });
});
