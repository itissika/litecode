import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { LITECODE_PATHS_MIME, LITECODE_SPAN_MIME } from "../../lib/dropPayload";
import { useEditorStore } from "../../stores/editorStore";
import { fakeTransfer } from "../../test/fakeTransfer";
import { MentionEditor, type MentionEditorHandle } from "./MentionEditor";
import { clearSymbolCache } from "./suggestions";

const fetchMentionPaths = vi.hoisted(() => vi.fn());
const fetchSymbols = vi.hoisted(() => vi.fn());
const fetchSymbolAt = vi.hoisted(() => vi.fn());
const fetchWorkspaceSkills = vi.hoisted(() => vi.fn());

vi.mock("../../api/workspace", () => ({
  fetchMentionPaths,
  fetchSymbols,
  fetchSymbolAt,
}));

vi.mock("../../api/settings", () => ({
  fetchWorkspaceSkills,
}));

const files = [
  { path: "src/a/manager.rs", file: true },
  { path: "src/b/manager.rs", file: true },
];

const symbols = [
  {
    chain: "Store.test_run",
    kind: "function",
    name: "test_run",
    start_line: 4,
    end_line: 9,
    summary: "fn test_run()\n    assert!(true);",
  },
];

if (typeof Range !== "undefined") {
  if (!Range.prototype.getClientRects) {
    Range.prototype.getClientRects = () =>
      ({
        length: 0,
        item: () => null,
        [Symbol.iterator]: function* () {},
      }) as DOMRectList;
  }
  if (!Range.prototype.getBoundingClientRect) {
    Range.prototype.getBoundingClientRect = () =>
      ({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
        width: 0,
        height: 0,
        toJSON: () => ({}),
      }) as DOMRect;
  }
}

beforeEach(() => {
  clearSymbolCache();
  fetchMentionPaths.mockReset();
  fetchSymbols.mockReset();
  fetchWorkspaceSkills.mockReset();
  fetchMentionPaths.mockResolvedValue(files);
  fetchSymbols.mockResolvedValue(symbols);
  fetchWorkspaceSkills.mockResolvedValue([
    {
      id: "deploy",
      name: "deploy",
      description: "Deploy workflow",
      path: "/repo/.litecode/skills/deploy/SKILL.md",
      source: "workspace",
      overridden: false,
    },
  ]);
});

afterEach(() => {
  cleanup();
});

function editorHandle() {
  return createRef<MentionEditorHandle>();
}

async function typeQuery(handle: { current: MentionEditorHandle | null }, text: string) {
  await waitFor(() => expect(handle.current).toBeTruthy());
  handle.current?.insertText(text);
}

function press(key: string) {
  const field = document.querySelector<HTMLElement>('[aria-label="正文"]');
  if (!field) throw new Error("editor missing");
  field.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
}

describe("MentionEditor popout document", () => {
  it("keeps the @ menu in the editor document after the panel moves", async () => {
    const onChange = vi.fn();
    const handle = editorHandle();
    render(
      <MentionEditor
        label="正文"
        value=""
        candidates={[
          {
            key: "alpha",
            path: "knowledge/arch/alpha.md",
            diskPath: "knowledge/arch/alpha.md",
          },
        ]}
        onChange={onChange}
        handle={handle}
      />,
    );
    await waitFor(() => expect(handle.current).toBeTruthy());
    const field = document.querySelector<HTMLElement & { litecodeEditor?: { view: { root: Node } } }>(
      '[aria-label="正文"]',
    );
    const editor = field?.litecodeEditor;
    const shell = field?.parentElement;
    const home = shell?.parentElement;
    if (!editor || !shell || !home) throw new Error("editor missing");
    expect(editor.view.root).toBe(document);

    const frame = document.createElement("iframe");
    document.body.appendChild(frame);
    const pop = frame.contentDocument;
    if (!pop) throw new Error("popout document missing");
    try {
      pop.body.appendChild(shell);
      await Promise.resolve();

      expect(editor.view.root).toBe(pop);
      handle.current?.insertText("@al");
      await waitFor(() => {
        expect(pop.body.querySelector(".knowledge-mention-menu")?.textContent).toContain("alpha");
      });
      expect(document.querySelector(".knowledge-mention-menu")).toBeNull();
      const option = pop.body.querySelector<HTMLElement>('[role="option"]');
      if (!option) throw new Error("suggestion option missing");
      fireEvent.click(option);
      await waitFor(() => {
        const written = onChange.mock.calls.map((call) => String(call[0])).join("\n");
        expect(written).toContain("[alpha](knowledge/arch/alpha.md)");
      });
    } finally {
      if (shell.ownerDocument !== document) home.appendChild(shell);
      frame.remove();
    }
  });
});

describe("MentionEditor unified @ + # mode", () => {
  it("merges knowledge nodes and files under @ and deduplicates public knowledge files", async () => {
    fetchMentionPaths.mockResolvedValue([
      { path: "knowledge/arch/alpha.md", file: true },
      { path: "src/alpha.rs", file: true },
    ]);
    const onChange = vi.fn();
    const handle = editorHandle();
    render(
      <MentionEditor
        label="正文"
        value=""
        candidates={[
          {
            key: "alpha",
            path: "knowledge/arch/alpha.md",
            diskPath: "knowledge/arch/alpha.md",
          },
        ]}
        onChange={onChange}
        handle={handle}
      />,
    );
    await typeQuery(handle, "@alpha");
    await screen.findByText("src/alpha.rs");
    const options = screen.getAllByRole("option");
    expect(options).toHaveLength(2);
    expect(options[0]?.textContent).toContain("alpha");
    expect(options[1]?.textContent).toContain("src/alpha.rs");
  });

  it("locks the highlighted file with # button and inserts a standard symbol link", async () => {
    const onChange = vi.fn();
    const handle = editorHandle();
    render(
      <MentionEditor
        label="正文"
        value=""
        candidates={[]}
        onChange={onChange}
        handle={handle}
      />,
    );
    await typeQuery(handle, "@mang");
    expect(await screen.findByText("src/a/manager.rs")).toBeTruthy();
    const hashes = screen.getAllByRole("button", { name: "Pick a symbol in manager.rs" });
    fireEvent.click(hashes[0]!);
    expect(fetchSymbols).toHaveBeenCalledWith("src/a/manager.rs");
    const row = await screen.findByRole("option", { name: /Store\.test_run/ });
    fireEvent.click(row);
    const written = onChange.mock.calls.map((call) => String(call[0])).join("\n");
    expect(written).toContain("[Store.test_run](src/a/manager.rs#Store.test_run)");
  });

  it("uses the highlighted row when two files share a name and locks with # key", async () => {
    const onChange = vi.fn();
    const handle = editorHandle();
    render(
      <MentionEditor
        label="正文"
        value=""
        candidates={[]}
        onChange={onChange}
        handle={handle}
      />,
    );
    await typeQuery(handle, "@mang");
    await screen.findByText("src/b/manager.rs");
    press("ArrowDown");
    press("#");
    expect(fetchSymbols).toHaveBeenCalledWith("src/b/manager.rs");
    const row = await screen.findByRole("option", { name: /Store\.test_run/ });
    fireEvent.click(row);
    const written = onChange.mock.calls.map((call) => String(call[0])).join("\n");
    expect(written).toContain("[Store.test_run](src/b/manager.rs#Store.test_run)");
  });

  it("renders a stored symbol markdown link as a cyan capsule", async () => {
    render(
      <MentionEditor
        label="正文"
        value="[Store.save](src/a.rs#Store.save)"
        candidates={[]}
        onChange={() => undefined}
      />,
    );
    const chip = await screen.findByRole("button", { name: "a.rs : save" });
    expect(chip.closest(".knowledge-token")?.classList.contains("is-symbol")).toBe(true);
  });
});

describe("MentionEditor drops", () => {
  function dropEvent(dt: DataTransfer): Event {
    const event = new Event("drop", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "dataTransfer", { value: dt });
    Object.defineProperty(event, "clientX", { value: 8 });
    Object.defineProperty(event, "clientY", { value: 8 });
    return event;
  }

  async function dropOnEditor(dt: DataTransfer) {
    const onChange = vi.fn();
    render(
      <MentionEditor
        label="正文"
        value=""
        candidates={[]}
        onChange={onChange}
        onMentionDrop
      />,
    );
    const el = document.querySelector<HTMLElement>(".mention-editor-body");
    if (!el) throw new Error("editor missing");
    el.getBoundingClientRect = () =>
      ({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: 200,
        bottom: 40,
        width: 200,
        height: 40,
        toJSON: () => ({}),
      }) as DOMRect;
    document.elementFromPoint = () => el;
    el.dispatchEvent(dropEvent(dt));
    return onChange;
  }

  it("inserts a file chip for a tree path and does not open an absolute path", async () => {
    const openFile = vi.fn(async () => {});
    const previous = useEditorStore.getState().openFile;
    useEditorStore.setState({ openFile });

    const tree = fakeTransfer();
    tree.setData(LITECODE_PATHS_MIME, JSON.stringify(["src/a.rs"]));
    const onChange = await dropOnEditor(tree);
    const chip = await screen.findByRole("button", { name: "a.rs" });
    fireEvent.click(chip);
    expect(openFile).toHaveBeenCalledWith("src/a.rs");
    await waitFor(() => {
      const written = onChange.mock.calls.map((call) => String(call[0])).join("\n");
      expect(written).toContain("[a.rs](src/a.rs)");
    });

    cleanup();
    const outside = fakeTransfer();
    outside.setData("text/uri-list", "file:///C:/outside/a.ts");
    await dropOnEditor(outside);
    expect(await screen.findByText("a.ts")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "a.ts" })).toBeNull();

    useEditorStore.setState({ openFile: previous });
  });

  it("inserts a symbol chip for a code span", async () => {
    fetchSymbolAt.mockResolvedValue({ chain: "Store.save" });
    const span = fakeTransfer();
    span.setData(
      LITECODE_SPAN_MIME,
      JSON.stringify({ path: "src/a.rs", start: 4, end: 9 }),
    );
    span.setData("text/plain", "fn save() {}");
    const onChange = await dropOnEditor(span);
    expect(await screen.findByRole("button", { name: "a.rs : save" })).toBeTruthy();
    await waitFor(() => {
      const written = onChange.mock.calls.map((call) => String(call[0])).join("\n");
      expect(written).toContain("[Store.save](src/a.rs#Store.save)");
    });
  });
});

describe("MentionEditor / skill picker", () => {
  it("opens skill menu on / when enableSkills is set and inserts [name](skill:id)", async () => {
    const handle = editorHandle();
    const onChange = vi.fn();
    render(
      <MentionEditor
        handle={handle}
        label="正文"
        value=""
        candidates={[]}
        onChange={onChange}
        enableSkills
      />,
    );
    await typeQuery(handle, "/dep");
    await screen.findByRole("option", { name: /\/deploy/ });
    press("Enter");
    await waitFor(() => {
      const written = onChange.mock.calls.map((call) => String(call[0])).join("\n");
      expect(written).toContain("[deploy](skill:deploy)");
    });
  });
});
