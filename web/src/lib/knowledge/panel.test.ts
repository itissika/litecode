import { afterEach, describe, expect, it, vi } from "vitest";

import { bindDockview } from "../../dockview/workbench/host";
import { createEmptyKnowledgeBucket, getKnowledgeBucket, useKnowledgeStore } from "../../stores/knowledgeStore";
import { followCitation, openKnowledgeGraphPanel, revealKnowledgeNode } from "./panel";
import { EMPTY_EDITOR_BUCKET, useEditorStore } from "../../stores/editorStore";
import { FALLBACK_WORKSPACE_BUCKET } from "../../stores/workspaceScope";
import { getExplorerBucket, useExplorerStore } from "../../stores/explorerStore";
import { useTreeStore } from "../../stores/treeStore";

afterEach(() => {
  bindDockview(null);
});

function gridGroup(id: string) {
  return { api: { id, location: { type: "grid" as const }, isVisible: true } };
}

describe("openKnowledgeGraphPanel", () => {
  it("activates a hidden graph panel instead of adding another", () => {
    const setActive = vi.fn();
    const addPanel = vi.fn();
    bindDockview({
      getPanel: vi.fn(() => ({ api: { setActive, isVisible: false, component: "knowledgeGraph" } })),
      addPanel,
      groups: [],
      addGroup: vi.fn(),
    } as never);
    openKnowledgeGraphPanel();
    expect(setActive).toHaveBeenCalled();
    expect(addPanel).not.toHaveBeenCalled();
  });

  it("activates an already visible graph panel", () => {
    const setActive = vi.fn();
    const addPanel = vi.fn();
    bindDockview({
      getPanel: vi.fn(() => ({ api: { setActive, isVisible: true, component: "knowledgeGraph" } })),
      addPanel,
      groups: [],
      addGroup: vi.fn(),
    } as never);
    openKnowledgeGraphPanel();
    expect(setActive).toHaveBeenCalled();
    expect(addPanel).not.toHaveBeenCalled();
  });

  it("joins the only main group when the active group is an edge rail", () => {
    const addPanel = vi.fn();
    const addGroup = vi.fn();
    bindDockview({
      getPanel: vi.fn(() => undefined),
      addPanel,
      addGroup,
      activeGroup: { api: { id: "edge", location: { type: "edge" } } },
      groups: [
        { api: { location: { type: "edge" }, id: "edge" } },
        { api: { location: { type: "grid" }, id: "g1", isVisible: true } },
      ],
    } as never);
    openKnowledgeGraphPanel();
    expect(addGroup).not.toHaveBeenCalled();
    expect(addPanel).toHaveBeenCalledWith(
      expect.objectContaining({
        id: "knowledge-graph",
        component: "knowledgeGraph",
        title: "Knowledge",
        tabComponent: "default",
        position: { referenceGroup: "g1" },
      }),
    );
  });

  it("starts a grid group when the center is empty", () => {
    const addPanel = vi.fn();
    const addGroup = vi.fn(() => ({ id: "fresh" }));
    bindDockview({
      getPanel: vi.fn(() => undefined),
      addPanel,
      addGroup,
      groups: [],
    } as never);
    openKnowledgeGraphPanel();
    expect(addGroup).toHaveBeenCalled();
    expect(addPanel).toHaveBeenCalledWith(
      expect.objectContaining({
        position: { referenceGroup: "fresh" },
      }),
    );
  });
});

describe("revealKnowledgeNode", () => {
  it("focuses the node and opens the graph", () => {
    useKnowledgeStore.setState({
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...createEmptyKnowledgeBucket(),
          byId: new Map([["seq", { id: "seq" } as never]]),
        },
      },
    });
    const addPanel = vi.fn();
    bindDockview({
      getPanel: vi.fn(() => undefined),
      addPanel,
      addGroup: vi.fn(() => ({ id: "fresh" })),
      groups: [],
    } as never);
    revealKnowledgeNode("seq");
    expect(getKnowledgeBucket(useKnowledgeStore.getState()).focusedId).toBe("seq");
    expect(addPanel).toHaveBeenCalled();
  });
});

describe("followCitation", () => {
  const originalOpenFile = useEditorStore.getState().openFile;
  const originalOpenFileAt = useEditorStore.getState().openFileAt;
  const originalByWorkspace = useEditorStore.getState().byWorkspace;

  afterEach(() => {
    useEditorStore.setState({
      openFile: originalOpenFile,
      openFileAt: originalOpenFileAt,
      byWorkspace: originalByWorkspace,
    });
  });

  it("focuses the card and does not add a panel while the graph is showing", () => {
    const seqNode = { id: "seq", key: "seq", path: "arch/seq.md" };
    useKnowledgeStore.setState({
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...createEmptyKnowledgeBucket(),
          byId: new Map([["seq", seqNode as never]]),
          byKey: new Map([["seq", seqNode as never]]),
          byLogicalPath: new Map([["knowledge/arch/seq.md", seqNode as never]]),
          visibility: "public",
        },
      },
    });
    const addPanel = vi.fn();
    bindDockview({
      activePanel: { id: "knowledge-graph", api: { component: "knowledgeGraph" } },
      addPanel,
      getPanel: vi.fn(),
      groups: [gridGroup("graph")],
      activeGroup: gridGroup("graph"),
    } as never);
    followCitation({ path: "knowledge/arch/seq.md" });
    expect(addPanel).not.toHaveBeenCalled();
    expect(getKnowledgeBucket(useKnowledgeStore.getState()).focusedId).toBe("seq");
  });

  it("asks the editor to open a workspace file", () => {
    const openFile = vi.fn(async () => {});
    const openFileAt = vi.fn(async () => {});
    useEditorStore.setState({ openFile, openFileAt, byWorkspace: {} });
    const addPanel = vi.fn();
    bindDockview({
      activePanel: { id: "agent-1", api: { component: "agent" } },
      activeGroup: gridGroup("src"),
      groups: [gridGroup("src"), gridGroup("editors")],
      getPanel: () => undefined,
      addPanel,
    } as never);
    followCitation({ path: "src/a.rs", line: 4 });
    expect(openFileAt).toHaveBeenCalledWith("src/a.rs", 4);
    expect(openFile).not.toHaveBeenCalled();
    expect(addPanel).not.toHaveBeenCalled();
  });

  it("activates an external preview instead of reading the path from the workspace", () => {
    const openFile = vi.fn(async () => {});
    useEditorStore.setState({
      openFile,
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...EMPTY_EDITOR_BUCKET,
          tabs: [{ path: "external:C:/outside/a.ts", external: true } as never],
        },
      },
    });
    const setActive = vi.fn();
    const addPanel = vi.fn();
    bindDockview({
      getPanel: (id: string) =>
        id === "external:C:/outside/a.ts"
          ? { api: { setActive, component: "editor", isVisible: true } }
          : undefined,
      addPanel,
      groups: [gridGroup("src")],
      activeGroup: gridGroup("src"),
    } as never);
    followCitation({ path: "C:/outside/a.ts" });
    expect(setActive).toHaveBeenCalled();
    expect(addPanel).not.toHaveBeenCalled();
    expect(openFile).not.toHaveBeenCalled();
  });

  it("does not open an external path that has no preview", () => {
    const openFile = vi.fn(async () => {});
    useEditorStore.setState({ openFile, byWorkspace: {} });
    const addPanel = vi.fn();
    bindDockview({
      getPanel: () => undefined,
      addPanel,
      groups: [gridGroup("src")],
      activeGroup: gridGroup("src"),
    } as never);
    followCitation({ path: "C:/outside/a.ts" });
    expect(addPanel).not.toHaveBeenCalled();
    expect(openFile).not.toHaveBeenCalled();
  });
});

describe("followCitation on a bare path", () => {
  const originalOpenFile = useEditorStore.getState().openFile;
  const { revealPath, expandDir } = useTreeStore.getState();

  afterEach(() => {
    useEditorStore.setState({ openFile: originalOpenFile, byWorkspace: {} });
    useTreeStore.setState({ revealPath, expandDir });
    useExplorerStore.setState({ byWorkspace: {} });
  });

  it("reveals a folder in the Explorer instead of opening it", async () => {
    const openFile = vi.fn(async () => {});
    const treeRevealPath = vi.fn(async () => "dir" as const);
    const treeExpandDir = vi.fn(async () => {});
    useEditorStore.setState({ openFile, byWorkspace: {} });
    useTreeStore.setState({
      revealPath: treeRevealPath,
      expandDir: treeExpandDir,
    } as never);
    const setActive = vi.fn();
    bindDockview({
      getPanel: (id: string) =>
        id === "filetree" ? { api: { setActive, component: "filetree" } } : undefined,
      groups: [],
    } as never);

    followCitation({ path: "src/components" });

    await vi.waitFor(() =>
      expect(treeExpandDir).toHaveBeenCalledWith("src/components", undefined),
    );
    expect(treeRevealPath).toHaveBeenCalledWith("src/components", undefined, {
      quiet: true,
    });
    expect(setActive).toHaveBeenCalled();
    expect(openFile).not.toHaveBeenCalled();
    const bucket = getExplorerBucket(useExplorerStore.getState());
    expect(bucket.focusPath).toBe("src/components");
    expect(bucket.pendingReveal).toBe("src/components");
  });

  it("opens a name that reads as a file without asking the tree", () => {
    const openFile = vi.fn(async () => {});
    const treeRevealPath = vi.fn(async () => null);
    useEditorStore.setState({ openFile, byWorkspace: {} });
    useTreeStore.setState({ revealPath: treeRevealPath } as never);

    followCitation({ path: "src/a.ts" });

    expect(openFile).toHaveBeenCalledWith("src/a.ts");
    expect(treeRevealPath).not.toHaveBeenCalled();
  });

  it("opens an uncertain name the tree reports as a file", async () => {
    const openFile = vi.fn(async () => {});
    useEditorStore.setState({ openFile, byWorkspace: {} });
    useTreeStore.setState({
      revealPath: vi.fn(async () => "file" as const),
    } as never);

    followCitation({ path: "scripts/Makefile" });

    await vi.waitFor(() =>
      expect(openFile).toHaveBeenCalledWith("scripts/Makefile"),
    );
  });
});
