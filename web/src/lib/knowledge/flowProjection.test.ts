import { describe, expect, it } from "vitest";

import {
  mentionNodesSignature,
  parseMentionCandidates,
  replaceOneRecord,
  reuseIssueGroups,
} from "./flowProjection";

describe("flowProjection (knowledge mention & store helpers)", () => {
  it("builds sorted mention candidates with logical and disk paths", () => {
    const sig = mentionNodesSignature([
      { key: "zeta", path: "arch/zeta.md" },
      { key: "alpha", path: "alpha.md" },
      { key: "bad", path: "other.md" },
    ]);
    const parsed = parseMentionCandidates(sig);
    expect(parsed.map((c) => c.key)).toEqual(["zeta", "alpha"]);
    expect(parsed[1].path).toBe("knowledge/alpha.md");
    expect(parsed[1].diskPath).toBe(".litecode/knowledge/alpha.md");
  });

  it("replaces a single record immutably and keeps untouched items identical", () => {
    const a = { id: "a", v: 1 };
    const b = { id: "b", v: 2 };
    const byId = new Map([["a", a], ["b", b]]);
    const updated = { id: "b", v: 3 };
    const next = replaceOneRecord([a, b], byId, updated);
    expect(next.records[0]).toBe(a);
    expect(next.records[1]).toBe(updated);
    expect(next.index.get("b")).toBe(updated);
  });

  it("reuses equal issue group arrays across snapshot refreshes", () => {
    const issue = {
      nodeId: "n1",
      code: "missing_file" as const,
      severity: "error" as const,
      refKey: "path:src/a.rs",
      message: "missing",
      args: { path: "src/a.rs" },
    };
    const prev = new Map([["n1", [issue]]]);
    const next = new Map([["n1", [{ ...issue }]]]);
    const merged = reuseIssueGroups(prev, next);
    expect(merged.get("n1")).toBe(prev.get("n1"));
  });
});
