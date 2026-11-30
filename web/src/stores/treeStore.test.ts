import { beforeEach, describe, expect, it, vi } from "vitest";

import { getTreeBucket, useTreeStore } from "./treeStore";
import { useWorkspaceStore } from "./workspaceStore";
import { fetchTree, fetchTreeReveal, type TreeEntry } from "../api/workspace";

vi.mock("../api/workspace", () => ({
  fetchTree: vi.fn(),
  fetchTreeReveal: vi.fn(),
}));

const mockedFetchTree = vi.mocked(fetchTree);
const mockedFetchTreeReveal = vi.mocked(fetchTreeReveal);

const dir = (path: string, name: string): TreeEntry => ({
  path,
  name,
  kind: "dir",
});
const file = (path: string, name: string): TreeEntry => ({
  path,
  name,
  kind: "file",
});

beforeEach(() => {
  useTreeStore.setState({ byWorkspace: {} });
  useWorkspaceStore.setState({ activeWorkspaceId: null });
  mockedFetchTree.mockReset();
  mockedFetchTreeReveal.mockReset();
});

describe("revealPath", () => {
  it("expands every ancestor so the file becomes visible", async () => {
    mockedFetchTreeReveal.mockResolvedValue({
      "": [],
      src: [],
      "src/components": [],
    });
    await useTreeStore
      .getState()
      .revealPath("src/components/FileTree.tsx", "ws-a");

    const bucket = useTreeStore.getState().byWorkspace["ws-a"];
    expect(bucket.expanded.has("src")).toBe(true);
    expect(bucket.expanded.has("src/components")).toBe(true);
    expect(bucket.expanded.has("")).toBe(false);
    expect(bucket.expanded.has("src/components/FileTree.tsx")).toBe(false);
    expect(mockedFetchTreeReveal).toHaveBeenCalledWith(
      "src/components/FileTree.tsx",
      "ws-a",
    );
  });

  it("loads children of ancestors in one reveal request", async () => {
    mockedFetchTreeReveal.mockResolvedValue({
      "": [dir("src", "src")],
      src: [dir("src/components", "components")],
      "src/components": [file("src/components/a.ts", "a.ts")],
    });

    await useTreeStore.getState().revealPath("src/components/a.ts", "ws-a");

    expect(mockedFetchTreeReveal).toHaveBeenCalledTimes(1);
    expect(mockedFetchTreeReveal).toHaveBeenCalledWith(
      "src/components/a.ts",
      "ws-a",
    );
    expect(mockedFetchTree).not.toHaveBeenCalled();
    expect(
      useTreeStore.getState().byWorkspace["ws-a"].children["src"],
    ).toEqual([dir("src/components", "components")]);
  });

  it("does nothing for the workspace root or empty paths", async () => {
    await useTreeStore.getState().revealPath("", "ws-a");
    expect(useTreeStore.getState().byWorkspace["ws-a"]).toBeUndefined();
    expect(mockedFetchTreeReveal).not.toHaveBeenCalled();
    expect(mockedFetchTree).not.toHaveBeenCalled();
  });
});

describe("revealPath result", () => {
  it("reports whether the revealed path is a folder or a file", async () => {
    mockedFetchTreeReveal.mockResolvedValue({
      "": [dir("src", "src")],
      src: [dir("src/components", "components"), file("src/a.ts", "a.ts")],
    });
    const { revealPath } = useTreeStore.getState();

    expect(await revealPath("src/components", "ws-a")).toBe("dir");
    expect(await revealPath("src/a.ts", "ws-a")).toBe("file");
    expect(await revealPath("src/missing", "ws-a")).toBeNull();
  });

  it("reports a failed reveal as null and sets the tree error", async () => {
    mockedFetchTreeReveal.mockRejectedValue(new Error("boom"));

    expect(
      await useTreeStore.getState().revealPath("src/a.ts", "ws-a"),
    ).toBeNull();
    expect(useTreeStore.getState().byWorkspace["ws-a"].error).toBe("boom");
  });

  it("keeps a quiet reveal failure out of the tree error", async () => {
    mockedFetchTreeReveal.mockRejectedValue(new Error("boom"));

    expect(
      await useTreeStore
        .getState()
        .revealPath("src/a.ts", "ws-a", { quiet: true }),
    ).toBeNull();
    expect(useTreeStore.getState().byWorkspace["ws-a"]).toBeUndefined();
  });
});

describe("treeStore workspace bucketing", () => {
  it("keeps children and errors inside the requesting workspace", async () => {
    mockedFetchTree.mockImplementation(async (path?: string) => {
      if (path === "") return [dir("src", "src")];
      throw new Error("boom");
    });

    await useTreeStore.getState().loadChildren("", "ws-a");
    await useTreeStore.getState().loadChildren("src/broken", "ws-b");

    const state = useTreeStore.getState();
    expect(state.byWorkspace["ws-a"].children[""]).toEqual([dir("src", "src")]);
    expect(state.byWorkspace["ws-a"].error).toBeNull();
    expect(state.byWorkspace["ws-b"].error).toBe("boom");
    expect(state.byWorkspace["ws-b"].children[""]).toBeUndefined();
    expect(mockedFetchTree).toHaveBeenCalledWith("", 1, "ws-a");
    expect(mockedFetchTree).toHaveBeenCalledWith("src/broken", 1, "ws-b");
  });

  it("expands only the bucket being asked and isolates sibling buckets", async () => {
    mockedFetchTree.mockResolvedValue([]);

    await useTreeStore.getState().toggleExpand("src", "dir", "ws-a");
    expect(
      useTreeStore.getState().byWorkspace["ws-a"].expanded.has("src"),
    ).toBe(true);
    expect(getTreeBucket(useTreeStore.getState()).expanded.has("src")).toBe(
      false,
    );

    useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    expect(getTreeBucket(useTreeStore.getState()).expanded.has("src")).toBe(
      true,
    );

    useWorkspaceStore.setState({ activeWorkspaceId: "ws-b" });
    expect(getTreeBucket(useTreeStore.getState()).expanded.size).toBe(0);
    expect(
      useTreeStore.getState().byWorkspace["ws-a"].expanded.has("src"),
    ).toBe(true);
  });
});
