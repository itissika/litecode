import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { resolveCitations } from "../api/workspace";
import { resetCitationCacheForTests } from "../lib/citationResolve";
import { useEditorStore } from "../stores/editorStore";
import { useKnowledgeStore } from "../stores/knowledgeStore";
import {
  createEmptyKnowledgeBucket,
  getKnowledgeBucket,
  type KnowledgeBucket,
} from "../stores/knowledgeStore";
import { FALLBACK_WORKSPACE_BUCKET } from "../stores/workspaceScope";

function setKnowledgeBucket(patch: Partial<KnowledgeBucket>, actions?: Partial<ReturnType<typeof useKnowledgeStore.getState>>) {
  const cur = getKnowledgeBucket(useKnowledgeStore.getState());
  useKnowledgeStore.setState({
    ...(actions ?? {}),
    byWorkspace: {
      ...useKnowledgeStore.getState().byWorkspace,
      [FALLBACK_WORKSPACE_BUCKET]: { ...cur, ...patch },
    },
  });
}
function resetKnowledgeBucket(patch: Partial<KnowledgeBucket>, actions?: Partial<ReturnType<typeof useKnowledgeStore.getState>>) {
  useKnowledgeStore.setState({
    ...(actions ?? {}),
    byWorkspace: {
      [FALLBACK_WORKSPACE_BUCKET]: { ...createEmptyKnowledgeBucket(), ...patch },
    },
  });
}

import { useSessionStore } from "../stores/sessionStore";
import { AgentMarkdown } from "./AgentMarkdown";

const originalOpenFile = useEditorStore.getState().openFile;
const originalOpenFileAt = useEditorStore.getState().openFileAt;

vi.mock("../api/workspace", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../api/workspace")>();
  return {
    ...actual,
    resolveCitations: vi.fn(),
  };
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  resetCitationCacheForTests();
  useSessionStore.setState({ project: "" });
  useEditorStore.setState({
    openFile: originalOpenFile,
    openFileAt: originalOpenFileAt,
  } as never);
  resetKnowledgeBucket({});
  vi.mocked(resolveCitations).mockReset();
});

describe("AgentMarkdown raw HTML boundary", () => {
  it("reveals a small stream one character at a time", () => {
    vi.useFakeTimers();
    const { container, rerender } = render(<AgentMarkdown text="" streaming />);

    rerender(<AgentMarkdown text="abc" streaming />);
    act(() => vi.advanceTimersByTime(28));

    expect(container.textContent).toBe("a");
  });

  it("accelerates when the visual stream falls behind", () => {
    vi.useFakeTimers();
    const { container, rerender } = render(<AgentMarkdown text="" streaming />);

    rerender(<AgentMarkdown text={"a".repeat(300)} streaming />);
    act(() => vi.advanceTimersByTime(28));

    expect(container.textContent).toHaveLength(5);
  });

  it("renders the complete text when a stream finishes between renders", () => {
    const { container, rerender } = render(<AgentMarkdown text="" streaming />);

    rerender(
      <AgentMarkdown text="complete assistant response" streaming={false} />,
    );

    expect(container.textContent).toContain("complete assistant response");
  });

  it("renders raw HTML as inert text instead of executable DOM", () => {
    const raw = [
      '<iframe srcdoc="<script>globalThis.pwned = true</script>"></iframe>',
      "<script>globalThis.pwned = true</script>",
      '<img src="x" onerror="globalThis.pwned = true">',
      '<div style="background:url(javascript:alert(1))">styled</div>',
      '<meta http-equiv="refresh" content="0;url=https://attacker.example">',
    ].join("\n\n");

    const { container } = render(<AgentMarkdown text={raw} />);

    expect(container.querySelector("iframe")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("[style]")).toBeNull();
    expect(container.querySelector("meta")).toBeNull();
    expect(container.textContent).toContain("<iframe");
    expect(container.textContent).toContain("<script>");
    expect(container.textContent).toContain("onerror=");
    expect(container.textContent).toContain("<meta");
  });

  it("keeps safe Markdown and GFM rendering", () => {
    const { container } = render(
      <AgentMarkdown
        text={[
          "## Safe heading",
          "",
          "**bold** and [docs](https://example.com)",
          "",
          "- [x] shipped",
          "",
          "| Name | Value |",
          "| --- | --- |",
          "| safe | yes |",
        ].join("\n")}
      />,
    );

    expect(screen.getByRole("heading", { name: "Safe heading" })).toBeTruthy();
    expect(screen.getByText("bold").tagName).toBe("STRONG");
    expect(
      screen.getByRole("link", { name: "docs" }).getAttribute("href"),
    ).toBe("https://example.com");
    expect(
      container.querySelector('input[type="checkbox"][checked]'),
    ).not.toBeNull();
    expect(screen.getByRole("table")).toBeTruthy();
  });

  it("renders a long paragraph and a tall fence instead of an empty slot", () => {
    const paragraph = `alpha ${"word ".repeat(600)}omega`;
    const fence = `\`\`\`\n${"line\n".repeat(80)}\`\`\``;
    const { container } = render(
      <AgentMarkdown text={`${paragraph}\n\n${fence}\n\nafter`} />,
    );

    expect(container.textContent).toContain("alpha");
    expect(container.textContent).toContain("omega");
    expect(container.textContent).toContain("line");
    expect(container.textContent).toContain("after");
    expect(container.querySelector("[style*='height']")).toBeNull();
  });
});

describe("AgentMarkdown citations", () => {
  it("leaves file links as text when citations are off", async () => {
    useSessionStore.setState({ project: "E:/ws" });
    const { container } = render(
      <AgentMarkdown text="See [validate.ts](file:src/a.ts) here" />,
    );
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByRole("link")).toBeNull();
    expect(container.textContent).toContain("validate.ts");
    await act(async () => {
      await Promise.resolve();
    });
    expect(resolveCitations).not.toHaveBeenCalled();
  });

  it("does not query an illegal path or a path inside a code block", async () => {
    useSessionStore.setState({ project: "E:/ws" });
    render(
      <AgentMarkdown
        citations
        text={"[secret](file:../secret)\n\n```\n[a](file:src/a.ts)\n```"}
      />,
    );
    expect(screen.getByText("secret")).toBeTruthy();
    expect(screen.queryByRole("button")).toBeNull();
    await act(async () => {
      await Promise.resolve();
    });
    expect(resolveCitations).not.toHaveBeenCalled();
  });

  it("renders standard markdown file and range links as interactive chips", () => {
    const openFile = vi.fn(async () => {});
    const openFileAt = vi.fn(async () => {});
    useEditorStore.setState({ openFile, openFileAt } as never);
    const { container } = render(
      <AgentMarkdown
        citations
        text="See [a.rs](src/a.rs) and [a.rs:4-9](src/a.rs#L4-L9) and [validate.ts](file:src/auth/validate.ts)"
      />,
    );

    expect(container.textContent).toContain("a.rs : 4-9");
    expect(container.textContent).toContain("validate.ts");
    expect(container.textContent).not.toContain("src/a.rs");
    expect(resolveCitations).not.toHaveBeenCalled();

    const file = screen.getByRole("button", { name: "a.rs" });
    expect(file.parentElement?.className).toContain("knowledge-token");
    expect(file.parentElement?.className).toContain("is-file");
    expect(file.parentElement?.className).not.toContain("is-symbol");
    expect(file.parentElement?.getAttribute("title")).toBeNull();
    expect(file.parentElement?.getAttribute("data-citation")).toBe("[a.rs](src/a.rs)");
    fireEvent.mouseEnter(file.parentElement!);
    expect(screen.getByRole("tooltip").textContent).toBe("src/a.rs");
    fireEvent.mouseLeave(file.parentElement!);
    fireEvent.click(file);
    expect(openFile).toHaveBeenCalledWith("src/a.rs");

    const rangeChip = screen.getByRole("button", { name: "a.rs : 4-9" });
    expect(rangeChip.parentElement?.className).not.toContain("is-symbol");
    expect(rangeChip.parentElement?.getAttribute("data-citation")).toBe(
      "[a.rs:4-9](src/a.rs#L4-L9)",
    );
    fireEvent.mouseEnter(rangeChip.parentElement!);
    expect(screen.getByRole("tooltip").textContent).toBe("src/a.rs : 4-9");
    fireEvent.mouseLeave(rangeChip.parentElement!);
    fireEvent.click(rangeChip);
    expect(openFileAt).toHaveBeenCalledWith("src/a.rs", 4);

    fireEvent.click(screen.getByRole("button", { name: "validate.ts" }));
    expect(openFile).toHaveBeenCalledWith("src/auth/validate.ts");
  });

  it("opens a relative file link at its line or dot-anchored symbol", () => {
    const openFile = vi.fn(async () => {});
    const openFileAt = vi.fn(async () => {});
    useEditorStore.setState({ openFile, openFileAt } as never);
    render(
      <AgentMarkdown
        citations
        text="See [validate](src/auth/validate.ts#L42) and [Session.user](src/session.rs#Session.user)"
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "validate.ts : 42" }));
    expect(openFileAt).toHaveBeenCalledWith("src/auth/validate.ts", 42);
    const symBtn = screen.getByRole("button", { name: "session.rs : user" });
    expect(symBtn.parentElement?.className).toContain("is-symbol");
    fireEvent.mouseEnter(symBtn.parentElement!);
    expect(screen.getByRole("tooltip").textContent).toBe("src/session.rs : Session.user");
    fireEvent.mouseLeave(symBtn.parentElement!);
    fireEvent.click(symBtn);
    expect(openFile).toHaveBeenCalledWith("src/session.rs");
  });

  it("renders a file-ish link we cannot open as plain text", () => {
    const { container } = render(
      <AgentMarkdown citations text="[secret](../secret) and [hosts](/etc/hosts)" />,
    );

    expect(container.textContent).toContain("secret");
    expect(container.textContent).toContain("hosts");
    expect(screen.queryByRole("link")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("does not turn a markdown file link inside inline code into a chip", () => {
    render(<AgentMarkdown citations text="`[a](src/a.ts)`" />);
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("automatically folds a valid knowledge .md link into a knowledge node chip", () => {
    const seqNode = { id: "seq", key: "seq", path: "arch/seq.md", status: "enabled" };
    setKnowledgeBucket({
      byKey: new Map([["seq", seqNode]]),
      byId: new Map([["seq", seqNode]]),
      byLogicalPath: new Map([["knowledge/arch/seq.md", seqNode]]),
      visibility: "public",
    } as never);
    const { container } = render(
      <AgentMarkdown
        citations
        text="See [序号](knowledge/arch/seq.md) and [a.ts](file:src/a.ts) plus [a.rs](src/a.rs)"
      />,
    );
    const nodeBtn = screen.getByRole("button", { name: "序号" });
    expect(nodeBtn.parentElement?.className).not.toContain("is-file");
    fireEvent.click(nodeBtn);
    expect(getKnowledgeBucket(useKnowledgeStore.getState()).focusedId).toBe("seq");
    expect(screen.getByRole("button", { name: "a.rs" }).parentElement?.className).toContain(
      "is-file",
    );
    expect(screen.getAllByRole("button")).toHaveLength(3);
    expect(container.textContent).toContain("a.ts");
  });

  it("takes a chip's state from the source node's snapshot by syntax ref_key", async () => {
    setKnowledgeBucket({
      ready: true,
      refsByNode: new Map([
        [
          "session",
          new Map([
            [
              "path:src/a.rs",
              {
                refKey: "path:src/a.rs",
                kind: "file" as const,
                key: null,
                path: "src/a.rs",
                symbol: null,
                lines: null,
                raw: "[a.rs](src/a.rs)",
                status: "missing_file" as const,
                severity: "error" as const,
                targetPath: "src/a.rs",
                args: { path: "src/a.rs" },
                message: 'File "src/a.rs" does not exist.',
              },
            ],
            [
              "sym:src/a.rs\u0000Store.save",
              {
                refKey: "sym:src/a.rs\u0000Store.save",
                kind: "symbol" as const,
                key: null,
                path: "src/a.rs",
                symbol: "Store.save",
                lines: null,
                raw: "[Store.save](src/a.rs#Store.save)",
                status: "missing_symbol" as const,
                severity: "error" as const,
                targetPath: "src/a.rs",
                args: { path: "src/a.rs", symbol: "Store.save" },
                message: "",
              },
            ],
          ]),
        ],
      ]),
    } as never);
    render(
      <AgentMarkdown
        citations
        sourceId="session"
        text="see [a.rs](src/a.rs) and [Store.save](src/a.rs#Store.save)"
      />,
    );

    const missing = await screen.findByText("a.rs");
    const missingChip = missing.closest(".knowledge-token");
    expect(missingChip?.classList.contains("is-missing")).toBe(true);
    fireEvent.mouseEnter(missingChip!);
    expect(screen.getByRole("tooltip").textContent).toContain("does not exist");
    fireEvent.mouseLeave(missingChip!);
    expect(screen.queryByRole("button", { name: "a.rs" })).toBeNull();

    const badSym = screen.getByText("a.rs : save").closest(".knowledge-token");
    expect(badSym?.classList.contains("is-missing")).toBe(true);
    fireEvent.mouseEnter(badSym!);
    expect(screen.getByRole("tooltip").textContent).toContain('Symbol "Store.save"');
  });

  it("does not turn a citation inside a code block into a capsule", () => {
    const seqNode = { id: "seq", key: "seq", path: "arch/seq.md", status: "enabled" };
    setKnowledgeBucket({
      byKey: new Map([["seq", seqNode]]),
      byId: new Map([["seq", seqNode]]),
      byLogicalPath: new Map([["knowledge/arch/seq.md", seqNode]]),
      visibility: "public",
    } as never);
    render(
      <AgentMarkdown
        citations
        text={"```\n[seq](knowledge/arch/seq.md)\n[a.rs](src/a.rs)\n```"}
      />,
    );
    expect(screen.queryByRole("button", { name: "seq" })).toBeNull();
    expect(screen.queryByRole("button", { name: "a.rs" })).toBeNull();
  });

  it("renders a web link as an ordinary link", () => {
    render(<AgentMarkdown citations text="[Docs](https://example.com/docs)" />);
    const link = screen.getByRole("link", { name: "Docs" });
    expect(link.getAttribute("href")).toBe("https://example.com/docs");
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.className).not.toContain("agent-citation");
    expect(resolveCitations).not.toHaveBeenCalled();
  });
});
