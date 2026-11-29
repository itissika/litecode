import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../api/workspace", () => ({
  fetchTree: vi.fn(),
  readFile: vi.fn(),
  createFile: vi.fn(),
  mkdir: vi.fn(),
  writeFile: vi.fn(async () => undefined),
  deletePath: vi.fn(),
  renamePath: vi.fn(),
}));

vi.mock("../api/knowledge", () => ({
  fetchKnowledgeSnapshot: vi.fn(),
}));

import {
  fetchKnowledgeSnapshot,
  type WireKnowledgeNode,
  type WireKnowledgeSnapshot,
} from "../api/knowledge";
import { fetchTree, readFile, writeFile } from "../api/workspace";
import {
  getKnowledgeBucket,
  knowledgeRefState,
  resetKnowledgeSyncForTests,
  useKnowledgeStore,
} from "./knowledgeStore";

const fetchSnapshot = vi.mocked(fetchKnowledgeSnapshot);
const tree = vi.mocked(fetchTree);
const read = vi.mocked(readFile);
const write = vi.mocked(writeFile);

const kb = (wsId?: string) => getKnowledgeBucket(useKnowledgeStore.getState(), wsId);

function wireNode(
  partial: Partial<WireKnowledgeNode> & Pick<WireKnowledgeNode, "path" | "key">,
): WireKnowledgeNode {
  return {
    id: partial.key,
    status: "enabled",
    invalid_status: null,
    summary: "",
    body: "",
    x: null,
    y: null,
    w: null,
    h: null,
    extras: [],
    folder_id: null,
    relations: [],
    severity: null,
    issues: [],
    refs: [],
    ...partial,
  };
}

function snapshot(
  version: number,
  nodes: WireKnowledgeNode[],
  extra: Partial<WireKnowledgeSnapshot> = {},
): WireKnowledgeSnapshot {
  return {
    version,
    epoch: "e1",
    ready: true,
    root: "knowledge",
    visibility: "public",
    folders: [],
    unknown: [],
    nodes,
    ...extra,
  };
}

const missingRef = {
  ref_key: "sym:src/a.rs\u0000Store.save",
  kind: "symbol" as const,
  key: null,
  path: "src/a.rs",
  symbol: "Store.save",
  lines: null,
  raw: "[Store.save](src/a.rs#Store.save)",
  status: "missing_symbol",
  severity: "error" as const,
  target_path: "src/a.rs",
  args: { path: "src/a.rs", symbol: "Store.save" },
  message: 'Symbol "Store.save" in "src/a.rs" does not exist.',
};

const seq = wireNode({
  path: "内核/seq.md",
  key: "seq",
  summary: "序号",
  body: "See [Store.save](src/a.rs#Store.save)",
  folder_id: "内核",
  severity: "error",
  issues: [
    {
      severity: "error",
      code: "missing_symbol",
      message: missingRef.message,
      ref_key: missingRef.ref_key,
      args: missingRef.args,
    },
  ],
  refs: [missingRef],
});

function sleep(ms: number) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

beforeEach(() => {
  resetKnowledgeSyncForTests();
  useKnowledgeStore.setState({ byWorkspace: {} });
  fetchSnapshot.mockReset();
  write.mockClear();
  tree.mockClear();
  read.mockClear();
});

afterEach(() => {
  resetKnowledgeSyncForTests();
});

describe("knowledgeStore backend snapshot", () => {
  it("loads the corpus and every verdict in one request, without scanning or writing", async () => {
    fetchSnapshot.mockResolvedValue(
      snapshot(
        3,
        [
          seq,
          wireNode({ path: "dup/a.md", key: "dup" }),
          wireNode({ path: "dup/b.md", key: "dup" }),
        ],
        {
          folders: [{ id: "内核", name: "内核", parent_id: null }],
          unknown: [{ path: "readme.md", name: "readme.md", folder_id: null }],
        },
      ),
    );
    await useKnowledgeStore.getState().load();
    const state = kb();
    expect(fetchSnapshot).toHaveBeenCalledTimes(1);
    expect(tree).not.toHaveBeenCalled();
    expect(read).not.toHaveBeenCalled();
    expect(write).not.toHaveBeenCalled();
    expect(state.nodes.map((node) => node.id)).toEqual([
      "seq",
      "dup/a.md",
      "dup/b.md",
    ]);
    expect(state.byId.get("seq")?.folderId).toBe("内核");
    expect(state.root).toBe("knowledge");
    expect(state.visibility).toBe("public");
    expect(state.unknown).toEqual([
      { path: "readme.md", name: "readme.md", folderId: null },
    ]);
    expect(state.issuesByNode.get("seq")?.map((issue) => issue.code)).toEqual([
      "missing_symbol",
    ]);
    expect(state.issuesByNode.get("seq")?.[0]?.refKey).toBe(missingRef.ref_key);
    expect(knowledgeRefState(state, "seq", missingRef.ref_key)?.status).toBe(
      "missing_symbol",
    );
    expect(
      knowledgeRefState(state, "seq", "sym:src/b.rs\u0000fn save"),
    ).toBeUndefined();
    expect(state.version).toBe(3);
    expect(state.ready).toBe(true);
  });

  it("refetches once per burst of newer pushes and ignores stale ones", async () => {
    fetchSnapshot.mockResolvedValue(snapshot(5, [seq]));
    await useKnowledgeStore.getState().load();
    expect(fetchSnapshot).toHaveBeenCalledTimes(1);

    useKnowledgeStore
      .getState()
      .onKnowledgeChanged({ version: 5, epoch: "e1", paths: [] });
    useKnowledgeStore
      .getState()
      .onKnowledgeChanged({ version: 4, epoch: "e1", paths: [] });
    await sleep(120);
    expect(fetchSnapshot).toHaveBeenCalledTimes(1);

    fetchSnapshot.mockResolvedValue(
      snapshot(7, [seq, wireNode({ path: "order.md", key: "order" })]),
    );
    useKnowledgeStore
      .getState()
      .onKnowledgeChanged({ version: 6, epoch: "e1", paths: ["order.md"] });
    useKnowledgeStore
      .getState()
      .onKnowledgeChanged({ version: 7, epoch: "e1", paths: ["order.md"] });
    await vi.waitFor(() => expect(fetchSnapshot).toHaveBeenCalledTimes(2));
    await vi.waitFor(() =>
      expect(kb().nodes.map((node) => node.key)).toEqual(["seq", "order"]),
    );

    fetchSnapshot.mockResolvedValue({ ...snapshot(1, [seq]), epoch: "e2" });
    useKnowledgeStore
      .getState()
      .onKnowledgeChanged({ version: 1, epoch: "e2", paths: [] });
    await vi.waitFor(() => expect(kb().epoch).toBe("e2"));
    expect(kb().nodes.map((node) => node.key)).toEqual(["seq"]);
  });

  it("does not apply an older snapshot of the same epoch", async () => {
    fetchSnapshot.mockResolvedValue(snapshot(9, [seq]));
    await useKnowledgeStore.getState().load();
    fetchSnapshot.mockResolvedValue(snapshot(8, []));
    await useKnowledgeStore.getState().refreshFromDisk();
    expect(kb().nodes.map((node) => node.key)).toEqual(["seq"]);
    expect(kb().version).toBe(9);
  });

  it("pulls a full snapshot after a reconnect and keeps the last one when a request fails", async () => {
    fetchSnapshot.mockResolvedValue(snapshot(2, [seq]));
    await useKnowledgeStore.getState().load();
    fetchSnapshot.mockRejectedValue(new Error("HTTP 502"));
    useKnowledgeStore.getState().onReconnect();
    await vi.waitFor(() => expect(fetchSnapshot).toHaveBeenCalledTimes(2));
    await vi.waitFor(() => expect(kb().error).toBe("HTTP 502"));
    expect(kb().issues.map((issue) => issue.code)).toEqual(["missing_symbol"]);
  });

  it("marks a cold-start snapshot as not ready", async () => {
    fetchSnapshot.mockResolvedValue({
      ...snapshot(1, [
        {
          ...seq,
          issues: [],
          severity: null,
          refs: [
            {
              ...missingRef,
              status: "checking",
              severity: null,
              message: "",
            },
          ],
        },
      ]),
      ready: false,
    });
    await useKnowledgeStore.getState().load();
    const state = kb();
    expect(state.ready).toBe(false);
    expect(state.issues).toEqual([]);
    expect(knowledgeRefState(state, "seq", missingRef.ref_key)?.status).toBe(
      "checking",
    );
  });

  it("keeps a saved edit on screen until a snapshot carries it", async () => {
    fetchSnapshot.mockResolvedValue(snapshot(1, [seq]));
    await useKnowledgeStore.getState().load();

    const saved = await useKnowledgeStore
      .getState()
      .saveNode("seq", { summary: "保住", value: "no citation" });
    expect(saved).toBe(true);
    expect(write).toHaveBeenCalledTimes(1);
    expect(kb().issuesByNode.get("seq")).toBeUndefined();

    fetchSnapshot.mockResolvedValue(snapshot(2, [seq]));
    await useKnowledgeStore.getState().refreshFromDisk();
    expect(kb().byId.get("seq")?.summary).toBe("保住");
    expect(kb().byId.get("seq")?.value).toBe("no citation");
    expect(kb().issuesByNode.get("seq")).toBeUndefined();

    fetchSnapshot.mockResolvedValue(
      snapshot(3, [
        {
          ...seq,
          summary: "保住",
          body: "no citation",
          issues: [],
          refs: [],
          severity: null,
        },
      ]),
    );
    await useKnowledgeStore.getState().refreshFromDisk();
    fetchSnapshot.mockResolvedValue(
      snapshot(4, [
        {
          ...seq,
          summary: "外部改了",
          body: "no citation",
          issues: [],
          refs: [],
          severity: null,
        },
      ]),
    );
    await useKnowledgeStore.getState().refreshFromDisk();
    expect(kb().byId.get("seq")?.summary).toBe("外部改了");
  });

  it("isolates corpora across workspaces without wiping on switch", async () => {
    fetchSnapshot
      .mockResolvedValueOnce(snapshot(1, [wireNode({ path: "a.md", key: "alpha" })]))
      .mockResolvedValueOnce(snapshot(1, [wireNode({ path: "b.md", key: "beta" })]));

    await useKnowledgeStore.getState().load("ws-a");
    await useKnowledgeStore.getState().load("ws-b");

    expect(kb("ws-a").nodes.map((n) => n.key)).toEqual(["alpha"]);
    expect(kb("ws-b").nodes.map((n) => n.key)).toEqual(["beta"]);

    useKnowledgeStore.getState().clearWorkspace("ws-a");
    expect(kb("ws-a").nodes).toEqual([]);
    expect(kb("ws-b").nodes.map((n) => n.key)).toEqual(["beta"]);
  });
});

describe("knowledgeStore panel history", () => {
  it("records each node the panel shows and cuts forward steps on a new jump", async () => {
    fetchSnapshot.mockResolvedValue(
      snapshot(1, [
        seq,
        wireNode({ path: "order.md", key: "order" }),
        wireNode({ path: "third.md", key: "third" }),
        wireNode({ path: "alt.md", key: "alt" }),
      ]),
    );
    await useKnowledgeStore.getState().load();
    const store = () => useKnowledgeStore.getState();

    store().focusCanvas("seq");
    store().focusCanvas("order");
    store().focusCanvas("third");
    expect(kb().history).toEqual(["seq", "order", "third"]);
    expect(kb().historyIndex).toBe(2);

    store().goBack();
    store().goBack();
    expect(kb().focusedId).toBe("seq");

    store().focusCanvas("alt");
    expect(kb().history).toEqual(["seq", "alt"]);
    expect(kb().historyIndex).toBe(1);
  });

  it("drops nodes that leave the corpus from the history", async () => {
    fetchSnapshot.mockResolvedValue(
      snapshot(1, [seq, wireNode({ path: "order.md", key: "order" })]),
    );
    await useKnowledgeStore.getState().load();
    const store = () => useKnowledgeStore.getState();
    store().focusCanvas("seq");
    store().focusCanvas("order");

    fetchSnapshot.mockResolvedValue(snapshot(2, [seq]));
    await store().refreshFromDisk();

    expect(kb().history).toEqual(["seq"]);
    expect(kb().historyIndex).toBe(0);
  });
});
