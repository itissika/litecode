import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { panelComponents } from "../config/registry";
import { PANEL_KINDS } from "./kinds";

const SRC = path.resolve(import.meta.dirname, "../..");

const FORBIDDEN = [
  /\.addPanel\s*\(/,
  /\.addGroup\s*\(/,
  /\.moveTo\s*\(\s*\{/,
  /\.addPopoutGroup\s*\(/,
];

function files(dir: string): string[] {
  const found: string[] = [];
  for (const name of readdirSync(dir)) {
    if (name === "workbench" || name === "node_modules") continue;
    const full = path.join(dir, name);
    if (statSync(full).isDirectory()) {
      found.push(...files(full));
      continue;
    }
    if (name.endsWith(".ts") || name.endsWith(".tsx")) found.push(full);
  }
  return found;
}

describe("workbench guard", () => {
  it("keeps Dockview mutations inside the panel manager", () => {
    const hits: string[] = [];
    for (const file of files(SRC)) {
      const text = readFileSync(file, "utf8");
      for (const pattern of FORBIDDEN) {
        if (pattern.test(text)) hits.push(`${path.relative(SRC, file)} ${pattern.source}`);
      }
    }
    expect(hits).toEqual([]);
  });

  it("keeps panelComponents and PANEL_KINDS in 1:1 closure without retired sessions", () => {
    const reg = Object.keys(panelComponents).sort();
    const kinds = PANEL_KINDS.map((k) => k.component).sort();
    expect(reg).not.toContain("sessions");
    expect(reg).toEqual(kinds);
  });

  it("forbids `dockview() ===` inside workbench/ and requires flushSave in teardownController", () => {
    const wbDir = path.join(SRC, "dockview/workbench");
    for (const name of readdirSync(wbDir)) {
      if (!name.endsWith(".ts") || name.endsWith(".test.ts")) continue;
      const text = readFileSync(path.join(wbDir, name), "utf8");
      expect(text, `dockview() === in ${name}`).not.toMatch(/dockview\(\)\s*===/);
    }
    const lifecycle = readFileSync(path.join(wbDir, "lifecycle.ts"), "utf8");
    expect(lifecycle).toMatch(/teardownController[\s\S]*flushSave/);
  });
});
