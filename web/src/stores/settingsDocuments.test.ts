import { describe, expect, it } from "vitest";

import type { LlmSettings } from "../api/settings";
import {
  customToolRows,
  documentIsFresh,
  emptyWorkspaceBucket,
  GLOBAL_SECTIONS,
  isGlobalSection,
  isWorkspaceCustomToolsPath,
  isWorkspaceExcludesPath,
  isWorkspaceMcpPath,
  mergeMcpItems,
  SECTION_DOCUMENTS,
  sectionNeedsSkeleton,
  settingsDocsForEvent,
  splitMcpListing,
  suitesOf,
  WORKSPACE_DOCUMENTS,
  workspaceBucketReady,
  workspaceDocsForEvent,
  type SettingsSkeletonProbe,
} from "./settingsDocuments";

const llmDoc: LlmSettings = {
  catalog_path: "C:\\x\\provider-catalog.toml",
  custom_catalog: { path: "C:\\x\\custom-providers.toml", error: null },
  revision: 1,
  providers: [],
  active_models: [],
};

function emptyProbe(
  patch: Partial<SettingsSkeletonProbe> = {},
): SettingsSkeletonProbe {
  return {
    summary: null,
    llm: null,
    availableTools: null,
    globalCustomTools: null,
    globalCustomSuites: null,
    globalMcpDefs: [],
    globalMcpRuntime: {},
    agents: {},
    log: null,
    websearch: null,
    docClock: {},
    selectedWorkspaceId: null,
    byWorkspace: {},
    ...patch,
  };
}

describe("SECTION_DOCUMENTS", () => {
  it("has exactly one LLM document and never asks for adapters/providers/models", () => {
    expect(SECTION_DOCUMENTS.connection).toEqual(["summary", "llm"]);
    expect(SECTION_DOCUMENTS.agents).toContain("llm");
    // Global Engines is the daemon substrate, not a settings document.
    expect(SECTION_DOCUMENTS.engines).toEqual([]);
    const allDocs = Object.values(SECTION_DOCUMENTS).flat();
    expect(allDocs).not.toContain("adapters");
    expect(allDocs).not.toContain("providers");
    expect(allDocs).not.toContain("models");
    expect(allDocs).not.toContain("excludes");
    expect(allDocs).not.toContain("engines");
  });

  it("keeps the workspace page as one consolidated document set", () => {
    expect(WORKSPACE_DOCUMENTS).toEqual([
      "engines",
      "excludes",
      "mcp",
      "customTools",
    ]);
  });

  it("separates the global block from the workspace page", () => {
    expect(GLOBAL_SECTIONS).not.toContain("workspace");
    expect(isGlobalSection("workspace")).toBe(false);
    expect(isGlobalSection("engines")).toBe(true);
  });
});

describe("settingsDocsForEvent", () => {
  it("maps the single llm document id", () => {
    expect(settingsDocsForEvent(["llm"])).toEqual(["llm"]);
  });

  it("ignores the deleted providers/models document ids", () => {
    expect(settingsDocsForEvent(["providers"])).toEqual([]);
    expect(settingsDocsForEvent(["models"])).toEqual([]);
    expect(settingsDocsForEvent(["models", "llm"])).toEqual(["llm"]);
  });

  it("pulls the tool catalog when a scoped definition changes", () => {
    expect(settingsDocsForEvent(["mcp.global"])).toEqual([
      "mcp",
      "availableTools",
    ]);
    expect(settingsDocsForEvent(["custom_tools.workspace"])).toEqual([
      "customTools",
      "availableTools",
    ]);
  });
});

describe("workspaceDocsForEvent", () => {
  it("maps one commit onto the workspace buckets it touches", () => {
    expect(workspaceDocsForEvent(["excludes"])).toEqual(["excludes"]);
    expect(workspaceDocsForEvent(["engines"])).toEqual(["engines"]);
    expect(workspaceDocsForEvent(["mcp.workspace"])).toEqual(["mcp"]);
    expect(workspaceDocsForEvent(["custom_tools.global"])).toEqual([
      "customTools",
    ]);
  });
});

describe("sectionNeedsSkeleton", () => {
  it("treats Provider as ready once the llm document is present", () => {
    expect(sectionNeedsSkeleton("connection", emptyProbe())).toBe(true);
    expect(
      sectionNeedsSkeleton("connection", emptyProbe({ llm: llmDoc })),
    ).toBe(false);
  });

  it("skeletons Agents until llm + mcp are loaded", () => {
    expect(sectionNeedsSkeleton("agents", emptyProbe({ agents: {} }))).toBe(
      true,
    );
    expect(
      sectionNeedsSkeleton(
        "agents",
        emptyProbe({
          agents: {},
          docClock: { agents: 1, mcp: 1 },
          llm: llmDoc,
          availableTools: [],
        }),
      ),
    ).toBe(false);
  });

  it("never skeletons the global Engines page", () => {
    expect(sectionNeedsSkeleton("engines", emptyProbe())).toBe(false);
  });

  it("skeletons the workspace page until all four documents are in", () => {
    expect(sectionNeedsSkeleton("workspace", emptyProbe())).toBe(true);
    expect(
      sectionNeedsSkeleton(
        "workspace",
        emptyProbe({ selectedWorkspaceId: "ws-a" }),
      ),
    ).toBe(true);
    expect(
      sectionNeedsSkeleton(
        "workspace",
        emptyProbe({
          selectedWorkspaceId: "ws-a",
          byWorkspace: {
            "ws-a": {
              ...emptyWorkspaceBucket(),
              engines: {
                version: 1,
                lsp: { desired: false, servers: [] },
                retrieval: { desired: false },
              },
              excludes: {
                files_exclude: [],
                search_exclude: [],
                watcher_exclude: [],
                code_index_extensions: [],
                git_ignore: true,
                explorer_git_ignore: false,
                defaults: {
                  files_exclude: [],
                  search_exclude: [],
                  watcher_exclude: [],
                  code_index_extensions: [],
                  git_ignore: true,
                  explorer_git_ignore: false,
                },
              },
              customTools: {
                tools: [],
                suites: {},
                diagnostics: [],
                code_rejections: [],
              },
            },
          },
        }),
      ),
    ).toBe(false);
  });
});

describe("workspaceBucketReady", () => {
  it("is false for a missing bucket and true once the page documents land", () => {
    expect(workspaceBucketReady(undefined)).toBe(false);
    expect(workspaceBucketReady(emptyWorkspaceBucket())).toBe(false);
  });
});

describe("documentIsFresh", () => {
  it("compares revisioned docs to settings revision and ignores it for excludes", () => {
    expect(documentIsFresh("llm", { revision: 2, docClock: { llm: 1 } })).toBe(
      false,
    );
    expect(documentIsFresh("llm", { revision: 2, docClock: { llm: 2 } })).toBe(
      true,
    );
    expect(
      documentIsFresh("excludes", { revision: 9, docClock: { excludes: 1 } }),
    ).toBe(true);
  });
});

describe("isWorkspaceExcludesPath", () => {
  it("matches the workspace excludes file", () => {
    expect(isWorkspaceExcludesPath(".litecode/excludes.json")).toBe(true);
    expect(isWorkspaceExcludesPath("src/.litecode/excludes.json")).toBe(true);
    expect(isWorkspaceExcludesPath(".litecode/engines.json")).toBe(false);
  });
});

describe("workspace tool def paths", () => {
  it("matches mcp.json and custom_tools.json under .litecode", () => {
    expect(isWorkspaceMcpPath(".litecode/mcp.json")).toBe(true);
    expect(isWorkspaceMcpPath("repo/.litecode/mcp.json")).toBe(true);
    expect(isWorkspaceCustomToolsPath(".litecode/custom_tools.json")).toBe(
      true,
    );
    expect(isWorkspaceMcpPath(".litecode/excludes.json")).toBe(false);
    expect(isWorkspaceCustomToolsPath(".litecode/mcp.json")).toBe(false);
  });
});

describe("splitMcpListing / mergeMcpItems", () => {
  it("splits runtime fields off one scope's definitions and merges them back", () => {
    const split = splitMcpListing([
      {
        id: "fs",
        command: "npx",
        origin: "global",
        status: "running",
        tools: [{ name: "read", description: "" }],
        error: null,
      },
    ]);
    expect(split.mcpDefs[0]).toMatchObject({ id: "fs", command: "npx" });
    expect(split.mcpDefs[0]).not.toHaveProperty("status");
    expect(split.mcpRuntime.fs.status).toBe("running");
    const merged = mergeMcpItems(split.mcpDefs, split.mcpRuntime);
    expect(merged[0].status).toBe("running");
    expect(merged[0].tools?.[0].name).toBe("read");
  });

  it("treats a missing runtime map as empty", () => {
    const merged = mergeMcpItems([{ id: "fs", command: "npx" }], null);
    expect(merged).toEqual([{ id: "fs", command: "npx" }]);
  });
});

describe("custom tool projections", () => {
  const doc = {
    tools: [
      {
        name: "zeta",
        description: "",
        command: "z",
        schema: { type: "object", properties: {} },
      },
      {
        name: "alpha",
        description: "",
        command: "a",
        schema: { type: "object", properties: {} },
      },
    ],
    suites: { deck: { label: "Deck", rules: [] } },
    diagnostics: [],
    code_rejections: [],
  };

  it("exposes suites and sorts tool rows by name", () => {
    expect(suitesOf(doc)).toEqual({ deck: { label: "Deck", rules: [] } });
    expect(suitesOf(null)).toBeNull();
    expect(customToolRows(doc).map((tool) => tool.name)).toEqual([
      "alpha",
      "zeta",
    ]);
    expect(customToolRows(null)).toEqual([]);
  });
});
