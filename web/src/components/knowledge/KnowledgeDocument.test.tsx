import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  knowledgeFixture,
  knowledgeFolderFixture,
} from "../../test/fixtures/knowledge";
import {
  knowledgeSnapshot,
  useKnowledgeStore,
} from "../../stores/knowledgeStore";
import {
  createEmptyKnowledgeBucket,
  getKnowledgeBucket,
  type KnowledgeBucket,
} from "../../stores/knowledgeStore";
import { FALLBACK_WORKSPACE_BUCKET } from "../../stores/workspaceScope";

function resetKnowledgeBucket(patch: Partial<KnowledgeBucket>, actions?: Partial<ReturnType<typeof useKnowledgeStore.getState>>) {
  useKnowledgeStore.setState({
    ...(actions ?? {}),
    byWorkspace: {
      [FALLBACK_WORKSPACE_BUCKET]: { ...createEmptyKnowledgeBucket(), ...patch },
    },
  });
}

import { KnowledgeDocument } from "./KnowledgeDocument";

const saveNode = vi.fn(async () => true);

function seed(overrides: Record<string, unknown> = {}) {
  resetKnowledgeBucket(
    {
      ...knowledgeSnapshot(knowledgeFixture, knowledgeFolderFixture),
      expanded: new Set(),
      graphExpanded: new Set(),
      focusedId: "session",
      focusNonce: 0,
      history: ["session"],
      historyIndex: 0,
      flashId: null,
      flashNonce: 0,
      loading: false,
      error: null,
      ...(overrides as Partial<KnowledgeBucket>),
    },
    { saveNode },
  );
}

beforeEach(() => {
  saveNode.mockClear();
  seed();
});

afterEach(() => {
  cleanup();
});

/** The panel keys the document by node, so a chip jump remounts it. */
function KeyedDocument() {
  const focusedId = useKnowledgeStore((s) => getKnowledgeBucket(s).focusedId);
  return <KnowledgeDocument key={focusedId ?? "empty"} />;
}

// UI copy is asserted in the default locale: jsdom reports navigator.languages
// as en-US, so i18n resolves to "en" — the same default the other suites use.
describe("KnowledgeDocument", () => {
  it("reads the focused node and follows a body chip in place", () => {
    render(<KeyedDocument />);
    expect(screen.getByRole("heading", { name: "session" })).toBeTruthy();
    // The document header is only the title and its switch: no path or filename.
    expect(screen.queryByText("内核/session.md")).toBeNull();
    const body = document.querySelector(".knowledge-document-body");
    expect(body).not.toBeNull();
    expect(within(body as HTMLElement).getByText(/单调递增/)).toBeTruthy();

    fireEvent.click(within(body as HTMLElement).getByRole("button", { name: "seq" }));

    expect(getKnowledgeBucket(useKnowledgeStore.getState()).focusedId).toBe("seq");
    expect(screen.getByRole("heading", { name: "seq" })).toBeTruthy();
    const nextBody = document.querySelector(".knowledge-document-body");
    expect(within(nextBody as HTMLElement).getByText(/会话日志的序号/)).toBeTruthy();
  });

  it("walks the panel history back and forward", () => {
    render(<KeyedDocument />);
    const body = document.querySelector(".knowledge-document-body");
    fireEvent.click(within(body as HTMLElement).getByRole("button", { name: "seq" }));
    expect(screen.getByRole("heading", { name: "seq" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(screen.getByRole("heading", { name: "session" })).toBeTruthy();
    expect(
      (screen.getByRole("button", { name: "Back" }) as HTMLButtonElement).disabled,
    ).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "Forward" }));
    expect(screen.getByRole("heading", { name: "seq" })).toBeTruthy();
    expect(
      (screen.getByRole("button", { name: "Forward" }) as HTMLButtonElement).disabled,
    ).toBe(true);
  });

  it("locates the node in the side list, expanding its ancestors", () => {
    seed({ focusedId: "compact", expandedFolders: new Set() });
    render(<KeyedDocument />);

    const state = getKnowledgeBucket(useKnowledgeStore.getState());
    expect(state.expandedFolders.has("内核")).toBe(true);
    expect(state.expandedFolders.has("内核/上下文")).toBe(true);
    expect(state.flashId).toBe("compact");
  });

  it("edits the summary directly and toggles the enabled state", async () => {
    render(<KeyedDocument />);
    const summary = screen.getByRole("textbox", { name: "Summary" });
    fireEvent.change(summary, { target: { value: "新的摘要" } });
    fireEvent.blur(summary);
    await waitFor(() => {
      expect(saveNode).toHaveBeenCalledWith("session", { summary: "新的摘要" });
    });

    fireEvent.click(screen.getByRole("switch", { name: "Disable" }));
    await waitFor(() => {
      expect(saveNode).toHaveBeenCalledWith("session", { status: "disabled" });
    });
  });

  it("reads the body and edits it on click until blur saves and restores the rendered view", async () => {
    render(<KeyedDocument />);
    expect(screen.getByText("Related nodes")).toBeTruthy();
    expect(screen.getByText("References", { exact: true })).toBeTruthy();
    expect(screen.getByText("Referenced by", { exact: true })).toBeTruthy();

    const body = document.querySelector(".knowledge-document-body") as HTMLElement;
    fireEvent.click(within(body).getByText(/单调递增/));
    expect(document.querySelector(".ProseMirror")).not.toBeNull();
    expect(document.querySelector(".agent-markdown")).toBeNull();
    await waitFor(() => {
      expect(document.activeElement).toBe(document.querySelector(".ProseMirror"));
    });

    const editor = document.querySelector<HTMLElement & {
      litecodeEditor?: { commands: { insertContent: (value: string) => void } };
    }>(".ProseMirror");
    editor?.litecodeEditor?.commands.insertContent(" 追加");
    fireEvent.blur(editor as HTMLElement);
    await waitFor(() => {
      expect(document.querySelector(".agent-markdown")).not.toBeNull();
    });
    expect(document.querySelector(".ProseMirror")).toBeNull();
    expect(saveNode).toHaveBeenCalledWith(
      "session",
      expect.objectContaining({ value: expect.stringContaining("追加") }),
    );
  });
});
