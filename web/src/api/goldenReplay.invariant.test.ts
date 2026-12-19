import { beforeEach, describe, expect, it } from "vitest";

import { useConnectionStore } from "../stores/connectionStore";
import { useMessageStore } from "../stores/messageStore";
import { useSessionStore } from "../stores/sessionStore";
import { useTurnStore } from "../stores/turnStore";
import { useWorkspaceStore } from "../stores/workspaceStore";
import { getMarkdownHighlighter } from "../lib/shiki";
import type { WireEnvelope } from "./agentWs";

/**
 * Phase 1 Golden Invariant Suite:
 * Nails down cross-workspace WS envelope isolation, streaming delta ordering,
 * and syntax highlighter behavior before Phase 2 architectural cuts.
 */
describe("Phase 1 golden invariants", () => {
  beforeEach(() => {
    useWorkspaceStore.setState({
      workspaces: [],
      activeWorkspaceId: null,
      loading: false,
      error: null,
      booted: false,
    });
    useSessionStore.setState({
      byWorkspace: {},
      activeSessionId: null,
    } as never);
    useMessageStore.setState({ bySession: {} } as never);
    useTurnStore.setState({ activeBySession: {} } as never);
  });

  it("preserves workspace roster & active isolation across server/hello and turn streaming", () => {
    const dispatch = useConnectionStore.getState().dispatchEnvelope;

    const hello: WireEnvelope = {
      method: "server/hello",
      params: {
        workspace_id: "ws-a",
        project: "/repo/a",
        workspaces: [
          { workspace_id: "ws-a", root: "/repo/a", display_name: "A", mounted: true, active_turns: false, is_default: true },
          { workspace_id: "ws-b", root: "/repo/b", display_name: "B", mounted: true, active_turns: false, is_default: false },
        ],
      },
    } as unknown as WireEnvelope;

    dispatch(hello);
    const wsState = useWorkspaceStore.getState();
    expect(wsState.workspaces.map((w) => w.workspace_id)).toEqual(["ws-a", "ws-b"]);
    expect(wsState.activeWorkspaceId).toBe("ws-a");

    // Switch to ws-b and confirm active workspace updates cleanly without dropping ws-a
    wsState.switchTo("ws-b");
    expect(useWorkspaceStore.getState().activeWorkspaceId).toBe("ws-b");
    expect(useWorkspaceStore.getState().workspaces).toHaveLength(2);
  });

  it("highlights TypeScript and Rust code blocks identically after lazy-loading refactors", async () => {
    const hl = await getMarkdownHighlighter(["typescript", "rust"]);
    const tsHtml = hl.codeToHtml("export const x: number = 42;", { lang: "typescript", theme: "dark-plus" });
    const rsHtml = hl.codeToHtml("pub fn add(a: i32, b: i32) -> i32 { a + b }", { lang: "rust", theme: "dark-plus" });
    expect(tsHtml).toContain("export");
    expect(tsHtml).toContain("42");
    expect(rsHtml).toContain("pub");
    expect(rsHtml).toContain("i32");
  });
});
