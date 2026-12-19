import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

const SRC = path.resolve(import.meta.dirname, "..");

function walkTs(dir: string, skipTests = true): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    if (name === "node_modules" || name === "dist") continue;
    const full = path.join(dir, name);
    if (statSync(full).isDirectory()) {
      out.push(...walkTs(full, skipTests));
      continue;
    }
    if (!name.endsWith(".ts") && !name.endsWith(".tsx")) continue;
    if (skipTests && /\.test\.tsx?$/.test(name)) continue;
    out.push(full);
  }
  return out;
}

describe("multi-workspace architecture guards", () => {
  it("forbids legacy store mirrors, syncActiveWorkspace, and attachSiblingStores", () => {
    const hits: string[] = [];
    const forbidden = [
      /\bsyncActiveWorkspace\b/,
      /\battachSiblingStores\b/,
      /useSessionStore\(\s*\(?[a-z_]+\)?\s*=>\s*[a-z_]+\.sessions\b/i,
      /useBotStore\(\s*\(?[a-z_]+\)?\s*=>\s*[a-z_]+\.bots\b/i,
    ];
    for (const file of walkTs(SRC)) {
      const text = readFileSync(file, "utf8");
      for (const re of forbidden) {
        if (re.test(text)) hits.push(`${path.relative(SRC, file)} ${re.source}`);
      }
    }
    expect(hits).toEqual([]);
  });

  it("forbids reconnectForWorkspace and workspace-bound WS query strings", () => {
    const hits: string[] = [];
    const forbidden = [/\breconnectForWorkspace\b/, /\?workspace_id=/];
    for (const file of walkTs(SRC)) {
      const text = readFileSync(file, "utf8");
      for (const re of forbidden) {
        if (re.test(text)) hits.push(`${path.relative(SRC, file)} ${re.source}`);
      }
    }
    expect(hits).toEqual([]);
  });

  it("forbids legacy single-workspace comments in production web source", () => {
    const hits: string[] = [];
    const forbidden = [/single-workspace/i, /单工作区/, /legacy single/i];
    for (const file of walkTs(SRC)) {
      const text = readFileSync(file, "utf8");
      for (const re of forbidden) {
        if (re.test(text)) hits.push(`${path.relative(SRC, file)} ${re.source}`);
      }
    }
    expect(hits).toEqual([]);
  });

  it("forbids retired session/bot pull bypasses and render-latched workspace folders", () => {
    const hits: string[] = [];
    const forbidden = [
      /\blistSessionsFor\b/,
      /\blistAllWorkspaceSessions\b/,
      /\blistWorkspaceSessions\b/,
      /\bhydrateBackgroundSessions\b/,
      /\brefreshWorkspaces\b/,
      /\blistBots\b/,
      /\/api\/workspaces\/sessions\b/,
      /\/api\/workspaces\/[^/\s"']+\/sessions\b/,
      /["']session\/list["']/,
      /["']bot\/list["']/,
      /\blatchedActiveId\b/,
    ];
    for (const file of walkTs(SRC)) {
      const text = readFileSync(file, "utf8");
      for (const re of forbidden) {
        if (re.test(text)) hits.push(`${path.relative(SRC, file)} ${re.source}`);
      }
    }
    expect(hits).toEqual([]);
  });

  it("forbids reading stale WorkspaceListEntry.active_turns snapshots for live turn gating", () => {
    const allowed = new Set([
      path.join("api", "workspaces.ts"),
      path.join("stores", "workspaceStore.ts"),
    ]);
    const hits: string[] = [];
    for (const file of walkTs(SRC)) {
      const rel = path.relative(SRC, file);
      if (allowed.has(rel)) continue;
      const text = readFileSync(file, "utf8");
      if (/\bactive_turns\b/.test(text)) hits.push(rel);
    }
    expect(hits).toEqual([]);
  });

  it("forbids bare res.json() outside approved low-level API decoders", () => {
    const allowedCounts: Record<string, number> = {
      [path.join("api", "apps.ts")]: 1,
      [path.join("api", "knowledge.ts")]: 1,
      [path.join("api", "media.ts")]: 2,
      [path.join("api", "settings.ts")]: 1,
      [path.join("api", "workspace.ts")]: 1,
    };
    const violations: string[] = [];
    for (const file of walkTs(SRC)) {
      const rel = path.relative(SRC, file);
      const text = readFileSync(file, "utf8");
      const matches = text.match(/\.json\(\s*\)/g);
      const count = matches ? matches.length : 0;
      const max = allowedCounts[rel] ?? 0;
      if (count > max) {
        violations.push(`${rel}: ${count} .json() calls (max ${max})`);
      }
    }
    expect(violations).toEqual([]);
  });

  it("requires explicit { global: true } on every apiFetch in api/settings.ts", () => {
    const file = path.join(SRC, "api", "settings.ts");
    const lines = readFileSync(file, "utf8").split(/\r?\n/);
    const hits: string[] = [];
    for (let i = 0; i < lines.length; i++) {
      if (!lines[i].includes("apiFetch(")) continue;
      const chunk = lines.slice(i, i + 10).join(" ");
      if (!chunk.includes("global: true")) {
        hits.push(`api/settings.ts:${i + 1}`);
      }
    }
    expect(hits).toEqual([]);
  });
});
