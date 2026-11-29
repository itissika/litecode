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
      card("read", "core"),
      card("lsp", "engine"),
    ]);
    expect(groups.map((group) => group.kind)).toEqual(["core", "engine", "mcp"]);
    expect(groups.map((group) => group.tools.map((tool) => tool.id))).toEqual([
      ["read"],
      ["lsp"],
      ["mcp_demo"],
    ]);
  });

  it("orders core cards by reading order and puts unknown ids last", () => {
    const [core] = groupToolCards([
      card("write", "core"),
      card("zeta", "core"),
      card("run", "core"),
      card("read", "core"),
      card("alpha", "core"),
      card("edit", "core"),
    ]);
    // `run` is a retired tool id, so it sorts with the other unknown ids.
    expect(core.tools.map((tool) => tool.id)).toEqual([
      "read",
      "edit",
      "write",
      "alpha",
      "run",
      "zeta",
    ]);
  });

  it("keeps web tools in the engine section, not the curated core order", () => {
    const groups = groupToolCards([
      card("webfetch", "engine"),
      card("websearch", "engine"),
      card("code_search", "engine"),
      card("read", "core"),
    ]);
    expect(groups.map((group) => group.kind)).toEqual(["core", "engine"]);
    expect(groups[1].tools.map((tool) => tool.id)).toEqual([
      "code_search",
      "webfetch",
      "websearch",
    ]);
  });

  it("orders other sections by label, then id", () => {
    const groups = groupToolCards([
      card("suite:zzz", "custom", { label: "alpha" }),
      card("suite:aaa", "custom", { label: "beta" }),
      card("suite:mm", "custom", { label: "  " }),
    ]);
    expect(groups[0].tools.map((tool) => tool.id)).toEqual([
      "suite:zzz",
      "suite:aaa",
      "suite:mm",
    ]);
  });

  it("leaves the caller's array untouched", () => {
    const tools = [card("write", "core"), card("read", "core")];
    groupToolCards(tools);
    expect(tools.map((tool) => tool.id)).toEqual(["write", "read"]);
  });
});

describe("origin projection", () => {
  it("splits custom / mcp into one group per origin, global first", () => {
    const groups = groupToolCards([
      card("suite:repo", "custom", {
        origin: "workspace",
        origin_scope: "workspace",
        workspace_id: "ws-b",
        workspace_name: "beta",
      }),
      card("suite:shared", "custom", { origin: "global", origin_scope: "global" }),
      card("mcp_fs", "mcp", {
        origin: "workspace",
        origin_scope: "workspace",
        workspace_id: "ws-a",
        workspace_name: "alpha",
      }),
      card("mcp_web", "mcp", { origin: "global", origin_scope: "global" }),
    ]);

    expect(groups.map((group) => group.key)).toEqual([
      "custom:global",
      "custom:workspace:ws-b",
      "mcp:global",
      "mcp:workspace:ws-a",
    ]);
    expect(groups.map((group) => group.originLabel)).toEqual([
      "global",
      "beta",
      "global",
      "alpha",
    ]);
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

  it("reads `-- global` / `-- <workspace>` suffixes for custom and mcp only", () => {
    const global = card("suite:a", "custom", { origin: "global", origin_scope: "global" });
    const scoped = card("suite:b", "custom", {
      origin: "workspace",
      origin_scope: "workspace",
      workspace_id: "ws-a",
      workspace_name: "alpha",
    });
    const core = card("read", "core");
    expect(originSuffix(global)).toBe("global");
    expect(originSuffix(scoped)).toBe("alpha");
    expect(originSuffix(core)).toBeNull();
    expect(cardHeading("custom", global, true)).toBe("custom -- global");
    expect(cardHeading("custom", scoped, true)).toBe("custom -- alpha");
    // The bot editor turns the suffix off.
    expect(cardHeading("custom", scoped, false)).toBe("custom");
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
