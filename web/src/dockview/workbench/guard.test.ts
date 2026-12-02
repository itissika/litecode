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

  it("enforces single-source panel titles across all tab components", () => {
    const tabsDir = path.join(SRC, "dockview/tabs");
    const tabFiles = readdirSync(tabsDir).filter(
      (name) => name.endsWith("Tab.tsx") && name !== "BaseTab.tsx",
    );
    expect(tabFiles).not.toContain("BrowserTab.tsx");
    expect(tabFiles).not.toContain("KnowledgeGraphTab.tsx");
    for (const name of tabFiles) {
      const text = readFileSync(path.join(tabsDir, name), "utf8");
      expect(text, `${name} must use usePanelTitle`).toMatch(/\busePanelTitle\s*\(/);
      expect(text, `${name} must not read props.api.title directly`).not.toMatch(/props\.api\.title/);
    }
    const agentTab = readFileSync(path.join(tabsDir, "AgentTab.tsx"), "utf8");
    expect(agentTab).not.toMatch(/botIdentity|sessionDisplayTitle|fallbackSessionTitle/);
  });

  it("keeps sidebar flat at workspace root, wraps ungrouped items, and decouples workspace retrieval toggle", () => {
    const wsList = readFileSync(path.join(SRC, "components/WorkspaceList.tsx"), "utf8");
    expect(wsList).not.toMatch(/rail-remote-targets|rail-local-bridges|renderRemoteTargets|renderLocalBridges/);
    const sessionList = readFileSync(path.join(SRC, "components/SessionList.tsx"), "utf8");
    expect(sessionList).not.toMatch(/function SectionHeader/);
    const engineView = readFileSync(path.join(SRC, "dockview/panels/settings/engines/EngineView.tsx"), "utf8");
    const retrievalSection = engineView.slice(
      engineView.indexOf("function RetrievalSection"),
      engineView.indexOf("/* LSP section"),
    );
    expect(retrievalSection).toMatch(/workspace-retrieval-toggle/);
    expect(retrievalSection).not.toMatch(/intentControl|onEngineClick/);
    // Language servers use the same Switch: no separate play/stop transport.
    const lspSection = engineView.slice(
      engineView.indexOf("function LspSection"),
      engineView.indexOf("/* Combined engine view"),
    );
    expect(lspSection).toMatch(/workspace-lsp-toggle/);
    expect(lspSection).not.toMatch(/intentControl|onEngineClick|startEngine|stopEngine/);
    const globalEngines = readFileSync(
      path.join(SRC, "dockview/panels/settings/engines/GlobalEnginesSection.tsx"),
      "utf8",
    );
    expect(globalEngines).not.toMatch(/shared_engines|sharedEngines|webfetch|websearch/);
  });
});
