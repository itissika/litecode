import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DockviewApi } from "dockview-react";

import { bindDockview } from "../dockview/workbench/host";
import { emitPanelRemoved } from "../dockview/workbench/events";

import { WorkspaceRequestError } from "../lib/workspaceError";
import {
  EMPTY_EDITOR_BUCKET,
  getEditorBucket,
  useEditorStore,
  type EditorWorkspaceBucket,
} from "./editorStore";
import { FALLBACK_WORKSPACE_BUCKET } from "./workspaceScope";
import { readFile, writeFile } from "../api/workspace";

vi.mock("../api/workspace", () => ({
  readFile: vi.fn(),
  writeFile: vi.fn(),
}));

const mockedReadFile = vi.mocked(readFile);
const mockedWriteFile = vi.mocked(writeFile);

function setBucket(
  patch: Partial<EditorWorkspaceBucket>,
  wsId: string = FALLBACK_WORKSPACE_BUCKET,
) {
  useEditorStore.setState((s) => ({
    byWorkspace: {
      ...s.byWorkspace,
      [wsId]: {
        ...(s.byWorkspace[wsId] ?? EMPTY_EDITOR_BUCKET),
        ...patch,
      },
    },
  }));
}

function bucket(wsId?: string) {
  return getEditorBucket(useEditorStore.getState(), wsId);
}

function tabState(path: string, dirty: boolean, wsId?: string) {
  setBucket(
    {
      tabs: [
        {
          path,
          content: dirty ? "unsaved-edit" : "clean",
          savedContent: "clean",
          dirty,
          language: "typescript",
          loading: false,
          error: null,
          errorRetryable: false,
          kind: "text" as const,
          diskRevision: 0,
        },
      ],
      conflicts: {},
      activePath: path,
    },
    wsId,
  );
}

beforeEach(() => {
  useEditorStore.setState({ byWorkspace: {} });
  mockedReadFile.mockReset();
  mockedWriteFile.mockReset();
});

describe("handleWorkspaceChange agent-first disk authority", () => {
  it("reloads a dirty tab from disk instead of recording a conflict", async () => {
    const path = "src/a.ts";
    tabState(path, true);
    mockedReadFile.mockResolvedValue("agent-wrote");

    await useEditorStore.getState().handleWorkspaceChange([path], "modified");

    expect(bucket().conflicts[path]).toBeUndefined();
    expect(mockedReadFile).toHaveBeenCalledWith(path, undefined);
    const tab = bucket().tabs.find((t) => t.path === path)!;
    expect(tab.content).toBe("agent-wrote");
    expect(tab.dirty).toBe(false);
  });

  it("reloads a clean tab from disk and records no conflict", async () => {
    const path = "src/clean.ts";
    tabState(path, false);
    mockedReadFile.mockResolvedValue("clean");

    await useEditorStore.getState().handleWorkspaceChange([path], "modified");

    expect(bucket().conflicts[path]).toBeUndefined();
    expect(mockedReadFile).toHaveBeenCalledWith(path, undefined);
  });

  it("clears a conflict via clearConflict", () => {
    const path = "src/a.ts";
    setBucket({
      tabs: [],
      conflicts: { [path]: { path, source: "agent" } },
    });
    useEditorStore.getState().clearConflict(path);
    expect(bucket().conflicts[path]).toBeUndefined();
  });
});

describe("save content snapshot", () => {
  it("keeps dirty true when content changes during an in-flight save", async () => {
    const path = "src/a.ts";
    let resolveWrite!: () => void;
    mockedWriteFile.mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          resolveWrite = resolve;
        }),
    );
    setBucket({
      tabs: [
        {
          path,
          content: "A",
          savedContent: "A",
          dirty: false,
          language: "typescript",
          loading: false,
          error: null,
          errorRetryable: false,
          kind: "text" as const,
          diskRevision: 0,
        },
      ],
      activePath: path,
      conflicts: {},
      saving: false,
    });

    const savePromise = useEditorStore.getState().save(path);
    useEditorStore.getState().setContent(path, "B");
    resolveWrite();
    await savePromise;

    expect(mockedWriteFile).toHaveBeenCalledWith(path, "A", undefined);
    const tab = bucket().tabs.find((t) => t.path === path)!;
    expect(tab.savedContent).toBe("A");
    expect(tab.content).toBe("B");
    expect(tab.dirty).toBe(true);
  });
});

describe("remapTabs on rename", () => {
  it("rewrites open tab paths including descendants and keeps dirty buffers", () => {
    setBucket({
      tabs: [
        {
          path: "src/a.ts",
          content: "unsaved",
          savedContent: "clean",
          dirty: true,
          language: "typescript",
          loading: false,
          error: null,
          errorRetryable: false,
          kind: "text" as const,
          diskRevision: 0,
        },
        {
          path: "src/a/inner.ts",
          content: "x",
          savedContent: "x",
          dirty: false,
          language: "typescript",
          loading: false,
          error: null,
          errorRetryable: false,
          kind: "text" as const,
          diskRevision: 0,
        },
        {
          path: "other.ts",
          content: "y",
          savedContent: "y",
          dirty: false,
          language: "typescript",
          loading: false,
          error: null,
          errorRetryable: false,
          kind: "text" as const,
          diskRevision: 0,
        },
      ],
      activePath: "src/a.ts",
      conflicts: {},
    });

    useEditorStore.getState().remapTabs("src/a", "src/b");

    const tabs = bucket().tabs;
    expect(tabs.map((t) => t.path).sort()).toEqual([
      "other.ts",
      "src/a.ts",
      "src/b/inner.ts",
    ]);
    expect(bucket().activePath).toBe("src/a.ts");

    useEditorStore.getState().remapTabs("src/a.ts", "src/c.ts");
    const moved = bucket().tabs.find((t) => t.path === "src/c.ts")!;
    expect(moved.content).toBe("unsaved");
    expect(moved.dirty).toBe(true);
    expect(bucket().activePath).toBe("src/c.ts");
  });

  it("ignores stale delete after remap", async () => {
    setBucket({
      tabs: [
        {
          path: "src/b.ts",
          content: "ok",
          savedContent: "ok",
          dirty: false,
          language: "typescript",
          loading: false,
          error: null,
          errorRetryable: false,
          kind: "text" as const,
          diskRevision: 0,
        },
      ],
      activePath: "src/b.ts",
      conflicts: {},
    });
    await useEditorStore
      .getState()
      .handleWorkspaceChange(["src/a.ts"], "deleted");
    expect(bucket().tabs).toHaveLength(1);
    expect(bucket().tabs[0]?.path).toBe("src/b.ts");
  });
});

describe("ensureReadable", () => {
  it("does not reload a dirty tab", async () => {
    const path = "src/a.ts";
    tabState(path, true);
    mockedReadFile.mockResolvedValue("from-disk");

    await useEditorStore.getState().ensureReadable(path);

    expect(mockedReadFile).not.toHaveBeenCalled();
    expect(bucket().tabs[0]?.content).toBe("unsaved-edit");
  });

  it("reloads a clean text tab when disk content changed", async () => {
    const path = "src/clean.ts";
    tabState(path, false);
    mockedReadFile.mockResolvedValue("newer");

    await useEditorStore.getState().ensureReadable(path);

    const tab = bucket().tabs[0]!;
    expect(tab.content).toBe("newer");
    expect(tab.dirty).toBe(false);
    expect(tab.error).toBeNull();
  });

  it("retries a retryable failure and keeps a permanent one", async () => {
    const path = "src/a.ts";
    tabState(path, false);
    setBucket({
      tabs: [
        {
          ...bucket().tabs[0]!,
          content: "",
          savedContent: "",
          error: "offline",
          errorRetryable: true,
        },
      ],
    });
    mockedReadFile.mockResolvedValue("back");
    await useEditorStore.getState().ensureReadable(path);
    expect(bucket().tabs[0]?.content).toBe("back");

    setBucket({
      tabs: [
        {
          ...bucket().tabs[0]!,
          content: "",
          savedContent: "",
          error: "missing",
          errorRetryable: false,
        },
      ],
    });
    mockedReadFile.mockClear();
    await useEditorStore.getState().ensureReadable(path);
    expect(mockedReadFile).not.toHaveBeenCalled();
    expect(bucket().tabs[0]?.error).toBe("missing");
  });

  it("turns an undisplayable text read into a binary fallback", async () => {
    mockedReadFile.mockRejectedValue(
      new WorkspaceRequestError("Binary file. Can't display it here.", 415),
    );
    await useEditorStore.getState().ensureReadable("weird.txt");
    const tab = bucket().tabs[0]!;
    expect(tab.kind).toBe("binary");
    expect(tab.error).toBe("Binary file. Can't display it here.");
    expect(tab.errorRetryable).toBe(false);

    mockedReadFile.mockClear();
    await useEditorStore.getState().ensureReadable("weird.txt");
    expect(mockedReadFile).not.toHaveBeenCalled();
  });

  it("does not read preview files as text", async () => {
    await useEditorStore.getState().ensureReadable("shot.png");
    expect(mockedReadFile).not.toHaveBeenCalled();
    expect(bucket().tabs[0]?.kind).toBe("image");
  });

  it("does not write a preview tab on save", async () => {
    setBucket({
      tabs: [
        {
          path: "shot.png",
          content: "",
          savedContent: "",
          dirty: false,
          language: "plaintext",
          loading: false,
          error: null,
          errorRetryable: false,
          kind: "image",
          diskRevision: 0,
        },
      ],
      activePath: "shot.png",
    });
    await useEditorStore.getState().save("shot.png");
    expect(mockedWriteFile).not.toHaveBeenCalled();
  });

  it("bumps a preview revision when the file changes on disk", async () => {
    setBucket({
      tabs: [
        {
          path: "shot.png",
          content: "",
          savedContent: "",
          dirty: false,
          language: "plaintext",
          loading: false,
          error: null,
          errorRetryable: false,
          kind: "image",
          diskRevision: 0,
        },
      ],
    });
    await useEditorStore.getState().handleWorkspaceChange(["shot.png"], "modified");
    expect(mockedReadFile).not.toHaveBeenCalled();
    expect(bucket().tabs[0]?.diskRevision).toBe(1);
  });
});

describe("markdown editor view", () => {
  it("forces source when opening a markdown file at a line", async () => {
    mockedReadFile.mockResolvedValue("# hi\n");
    await useEditorStore.getState().openFileAt("docs/readme.md", 2);
    expect(bucket().mdViewByPath["docs/readme.md"]).toBe("source");
    expect(bucket().pendingReveal).toEqual({
      path: "docs/readme.md",
      line: 2,
    });
  });
});

function gridGroup(id: string, components: string[]) {
  return {
    api: { id, location: { type: "grid" as const } },
    panels: components.map((component, index) => ({
      id: `${component}-${index}`,
      api: { component, setActive: vi.fn() },
    })),
  };
}

function fakeDockview(
  groups: ReturnType<typeof gridGroup>[],
  activeGroupId: string,
): DockviewApi & { addPanel: ReturnType<typeof vi.fn> } {
  const addPanel = vi.fn();
  return {
    groups,
    activeGroup: groups.find((group) => group.api.id === activeGroupId),
    getPanel: () => undefined,
    addPanel,
    addGroup: vi.fn(() => ({ id: "new" })),
  } as unknown as DockviewApi & { addPanel: ReturnType<typeof vi.fn> };
}

describe("editor panel placement", () => {
  beforeEach(() => {
    mockedReadFile.mockResolvedValue("body");
  });

  it("opens a file beside the agent group instead of inside it", async () => {
    const api = fakeDockview([gridGroup("agent", ["agent"])], "agent");
    bindDockview(api);
    await useEditorStore.getState().openFile("src/a.ts");
    expect(api.addPanel).toHaveBeenCalledWith(
      expect.objectContaining({
        component: "editor",
        position: { referenceGroup: "agent", direction: "right" },
      }),
    );
    bindDockview(null);
  });

  it("reuses an editor group that is not the agent group", async () => {
    const api = fakeDockview(
      [gridGroup("agent", ["agent"]), gridGroup("editors", ["editor"])],
      "agent",
    );
    bindDockview(api);
    await useEditorStore.getState().openFile("src/b.ts");
    expect(api.addPanel).toHaveBeenCalledWith(
      expect.objectContaining({
        position: { referenceGroup: "editors" },
      }),
    );
    bindDockview(null);
  });
});

describe("layout SSOT close", () => {
  it("drops orphan tab content without a dock panel", () => {
    const path = "src/orphan.ts";
    setBucket({
      tabs: [
        {
          path,
          content: "x",
          savedContent: "x",
          dirty: false,
          language: "typescript",
          loading: false,
          error: null,
          errorRetryable: false,
          kind: "text" as const,
          diskRevision: 0,
        },
      ],
      activePath: path,
      mdViewByPath: { [path]: "source" },
    });
    bindDockview(null);
    useEditorStore.getState().closeTab(path);
    expect(bucket().tabs).toEqual([]);
    expect(bucket().activePath).toBeNull();
    expect(bucket().mdViewByPath[path]).toBeUndefined();
  });

  it("closeTab only closes Dockview; onPanelRemoved drops content", () => {
    const path = "src/a.ts";
    let panelAlive = true;
    const close = vi.fn(() => {
      panelAlive = false;
      emitPanelRemoved({ id: path, component: "editor" });
    });
    const api = {
      groups: [],
      getPanel: (id: string) =>
        panelAlive && id === path
          ? { id: path, api: { component: "editor", close, setActive: vi.fn() } }
          : undefined,
      addPanel: vi.fn(),
      addGroup: vi.fn(() => ({ id: "new" })),
    } as unknown as DockviewApi;
    bindDockview(api);
    try {
      setBucket({
        tabs: [
          {
            path,
            content: "body",
            savedContent: "body",
            dirty: false,
            language: "typescript",
            loading: false,
            error: null,
            errorRetryable: false,
            kind: "text" as const,
            diskRevision: 0,
          },
        ],
        activePath: path,
      });
      useEditorStore.getState().closeTab(path);
      expect(close).toHaveBeenCalledTimes(1);
      expect(bucket().tabs).toEqual([]);
      // Second close must not loop: panel already gone, content already dropped.
      useEditorStore.getState().closeTab(path);
      expect(close).toHaveBeenCalledTimes(1);
    } finally {
      bindDockview(null);
    }
  });
});

describe("external preview", () => {
  it("keeps dropped text out of the workspace read and save paths", async () => {
    const file = new File(["hello"], "notes.ts", { type: "text/plain" });
    await useEditorStore.getState().openExternalPreview(file, "C:/outside/notes.ts");
    const tab = bucket().tabs[0];
    expect(tab?.external).toBe(true);
    expect(tab?.content).toBe("hello");
    expect(tab?.path).toBe("external:C:/outside/notes.ts");
    expect(mockedReadFile).not.toHaveBeenCalled();

    await useEditorStore.getState().save(tab?.path);
    expect(mockedWriteFile).not.toHaveBeenCalled();
    await useEditorStore.getState().ensureReadable(tab!.path);
    expect(mockedReadFile).not.toHaveBeenCalled();

    await useEditorStore.getState().handleWorkspaceChange([tab!.path], "modified");
    expect(mockedReadFile).not.toHaveBeenCalled();
  });

  it("previews an image from an object URL and refuses a binary as text", async () => {
    const previousCreate = URL.createObjectURL;
    const previousRevoke = URL.revokeObjectURL;
    URL.createObjectURL = vi.fn(() => "blob:shot");
    URL.revokeObjectURL = vi.fn();
    try {
      const image = new File([new Uint8Array([1, 2, 3])], "shot.png", {
        type: "image/png",
      });
      await useEditorStore.getState().openExternalPreview(image, "C:/shot.png");
      const tab = bucket().tabs[0];
      expect(tab?.kind).toBe("image");
      expect(tab?.previewUrl?.startsWith("blob:")).toBe(true);
      expect(mockedReadFile).not.toHaveBeenCalled();

      const zip = new File([new Uint8Array([1])], "pack.zip", {
        type: "application/zip",
      });
      await useEditorStore.getState().openExternalPreview(zip, "C:/pack.zip");
      const binary = bucket().tabs.find((entry) =>
        entry.path.endsWith("pack.zip"),
      );
      expect(binary?.kind).toBe("binary");
      expect(binary?.previewUrl).toBeUndefined();
    } finally {
      URL.createObjectURL = previousCreate;
      URL.revokeObjectURL = previousRevoke;
    }
  });
});

describe("multi-workspace isolation", () => {
  it("isolates identical relative paths across different workspaces", async () => {
    mockedReadFile
      .mockResolvedValueOnce("# Workspace A")
      .mockResolvedValueOnce("# Workspace B");

    await useEditorStore.getState().openFile("README.md", "ws-a");
    await useEditorStore.getState().openFile("README.md", "ws-b");

    expect(mockedReadFile).toHaveBeenNthCalledWith(1, "README.md", "ws-a");
    expect(mockedReadFile).toHaveBeenNthCalledWith(2, "README.md", "ws-b");

    useEditorStore.getState().setContent("README.md", "# Edited A", "ws-a");

    expect(bucket("ws-a").tabs[0]?.content).toBe("# Edited A");
    expect(bucket("ws-a").tabs[0]?.dirty).toBe(true);
    expect(bucket("ws-b").tabs[0]?.content).toBe("# Workspace B");
    expect(bucket("ws-b").tabs[0]?.dirty).toBe(false);

    useEditorStore.getState().clearWorkspace("ws-a");
    expect(bucket("ws-a").tabs).toEqual([]);
    expect(bucket("ws-b").tabs[0]?.content).toBe("# Workspace B");
  });
});


describe("transient editor tab", () => {
  beforeEach(() => {
    mockedReadFile.mockResolvedValue("body");
  });

  afterEach(() => {
    bindDockview(null);
  });

  /** One editor tab in a dock; returns the spies the store drives. */
  function dockWithTab(path: string, transient: boolean) {
    const close = vi.fn();
    const state = { params: { filePath: path, transient } as Record<string, unknown> };
    const updateParameters = vi.fn((next: Record<string, unknown>) => {
      state.params = { ...state.params, ...next };
    });
    const group = {
      api: { id: "editors", location: { type: "grid" as const } },
      panels: [] as unknown[],
    };
    const panel = {
      id: path,
      get params() {
        return state.params;
      },
      api: {
        component: "editor",
        group,
        close,
        setActive: vi.fn(),
        updateParameters,
      },
    };
    group.panels.push(panel);
    const addPanel = vi.fn();
    bindDockview({
      groups: [group],
      panels: [panel],
      activeGroup: group,
      getPanel: (id: string) => (id === path ? panel : undefined),
      addPanel,
      addGroup: vi.fn(() => ({ id: "new" })),
    } as unknown as DockviewApi);
    return { addPanel, close, updateParameters };
  }

  it("opens a file as a transient tab by default", async () => {
    const dock = dockWithTab("src/old.ts", true);
    await useEditorStore.getState().openFile("src/new.ts");
    expect(dock.addPanel).toHaveBeenCalledWith(
      expect.objectContaining({
        id: "src/new.ts",
        params: { filePath: "src/new.ts", transient: true },
      }),
    );
  });

  it("replaces the transient tab in its group", async () => {
    const dock = dockWithTab("src/old.ts", true);
    await useEditorStore.getState().openFile("src/new.ts");
    expect(dock.addPanel).toHaveBeenCalledWith(
      expect.objectContaining({ position: { referenceGroup: "editors" } }),
    );
    expect(dock.close).toHaveBeenCalledTimes(1);
  });

  it("never replaces a pinned tab", async () => {
    const dock = dockWithTab("src/old.ts", false);
    await useEditorStore.getState().openFile("src/new.ts");
    expect(dock.close).not.toHaveBeenCalled();
  });

  it("opens an explicit file pinned and leaves the transient tab alone", async () => {
    const dock = dockWithTab("src/old.ts", true);
    await useEditorStore
      .getState()
      .openFile("src/new.ts", undefined, { pin: true });
    expect(dock.addPanel).toHaveBeenCalledWith(
      expect.objectContaining({
        params: { filePath: "src/new.ts", transient: false },
      }),
    );
    expect(dock.close).not.toHaveBeenCalled();
  });

  it("pins an existing transient tab on an explicit open", async () => {
    const dock = dockWithTab("src/old.ts", true);
    await useEditorStore
      .getState()
      .openFile("src/old.ts", undefined, { pin: true });
    expect(dock.updateParameters).toHaveBeenCalledWith(
      expect.objectContaining({ transient: false }),
    );
  });

  it("pins a transient tab on its first edit, not on a clean write", () => {
    const dock = dockWithTab("src/old.ts", true);
    tabState("src/old.ts", false);
    useEditorStore.getState().setContent("src/old.ts", "clean");
    expect(dock.updateParameters).not.toHaveBeenCalled();
    useEditorStore.getState().setContent("src/old.ts", "clean, edited");
    expect(dock.updateParameters).toHaveBeenCalledWith({ transient: false });
  });

  it("pinEditor pins a transient tab", () => {
    const dock = dockWithTab("src/old.ts", true);
    useEditorStore.getState().pinEditor("src/old.ts");
    expect(dock.updateParameters).toHaveBeenCalledWith({ transient: false });
  });

  it("keeps the transient state when the file is renamed", () => {
    const dock = dockWithTab("src/old.ts", true);
    tabState("src/old.ts", false);
    useEditorStore.getState().remapTabs("src/old.ts", "src/new.ts");
    expect(dock.addPanel).toHaveBeenCalledWith(
      expect.objectContaining({
        id: "src/new.ts",
        params: { filePath: "src/new.ts", transient: true },
      }),
    );
  });

  it("reads a replaced file again when it is reopened mid-load", async () => {
    let finishFirst: (content: string) => void = () => {};
    mockedReadFile
      .mockReturnValueOnce(
        new Promise<string>((resolve) => {
          finishFirst = resolve;
        }),
      )
      .mockResolvedValueOnce("second");
    bindDockview(fakeDockview([gridGroup("editors", ["editor"])], "editors"));
    const first = useEditorStore.getState().openFile("src/a.ts");
    emitPanelRemoved({ id: "src/a.ts", component: "editor" });
    await useEditorStore.getState().openFile("src/a.ts");
    expect(mockedReadFile).toHaveBeenCalledTimes(2);
    expect(bucket().tabs.find((t) => t.path === "src/a.ts")?.content).toBe(
      "second",
    );
    finishFirst("first");
    await first;
  });

  it("keeps an edited transient tab when another file opens", async () => {
    const dock = dockWithTab("src/old.ts", true);
    tabState("src/old.ts", false);
    useEditorStore.getState().setContent("src/old.ts", "edited");
    await useEditorStore.getState().openFile("src/new.ts");
    expect(dock.close).not.toHaveBeenCalled();
    expect(bucket().tabs.find((t) => t.path === "src/old.ts")?.content).toBe(
      "edited",
    );
  });
});

